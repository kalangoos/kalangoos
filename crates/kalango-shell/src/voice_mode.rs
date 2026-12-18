//! Voice mode (design "Modo voz (segure Super e fale)"): holding Super (the compositor tells the shell: `voz iniciar`)
//! records the microphone — the panel rises at the bottom with the voice as bars —; letting go (`voz parar`) has the
//! local voice model write what was said, and the local model lists what it understood ("Entendi:"). Nothing runs
//! by itself: ↵ "Executar" hands the request to the agent (whose approvals stand), "Corrigir" opens it in the command
//! bar to edit, Esc "Cancelar" drops it. Another key with Super (`voz cancelar`: it was a shortcut) throws the
//! recording away.

use crate::typed_input::Spoken;
use crate::conversa::ui_icon;
use crate::superficies::{caixa, camada, rotulo};
use gtk::prelude::*;
use gtk::{gdk, glib, Align, Orientation};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use kalango_i18n::tr;
use kalango_movimento as mv;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};
use std::time::Duration;

const BARS: usize = 60;

fn debug() -> bool {
    std::env::var_os("KALANGO_SHELL_DEBUG").is_some()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Closed,
    Listening,
    Transcribing,
    Ready,
}

/// What a recording had, and whose words they are: always one value, so that no transcript takes another's answer.
#[derive(Clone, Default)]
struct Heard {
    text: String,
    spoken: Spoken,
}

pub struct VoiceMode {
    shell: RefCell<Weak<crate::Shell>>,
    window: gtk::ApplicationWindow,
    card: mv::Animavel,
    wave: gtk::DrawingArea,
    transcript: gtk::Label,
    understood: gtk::Box,
    understood_row: gtk::Box,
    actions: gtk::Box,
    hint: gtk::Label,
    levels: RefCell<VecDeque<f32>>,
    recording: RefCell<Option<crate::voz::Recording>>,
    phase: Cell<Phase>,
    heard: RefCell<Heard>,
    /// goes up with each recording and each closing: what an earlier recording still brings (it is written down in the
    /// background) is dropped
    generation: Cell<u64>,
    timer: RefCell<Option<glib::SourceId>>,
}

fn key_cap(t: &str) -> gtk::Label {
    let l = rotulo(t, "clip-tecla");
    l.set_valign(Align::Center);
    l
}

impl VoiceMode {
    pub fn new(app: &gtk::Application) -> Rc<VoiceMode> {
        let window = camada(app, "kalango-modo-voz", Layer::Overlay, &[Edge::Bottom]);
        window.add_css_class("transparente");
        window.set_margin(Edge::Bottom, 80);
        let panel = caixa(Orientation::Vertical, 14, "voz-painel");
        panel.set_size_request(760, -1);
        let wave = gtk::DrawingArea::new();
        wave.set_content_height(64);
        wave.set_hexpand(true);
        panel.append(&wave);
        let transcript = rotulo("", "voz-transcricao");
        transcript.set_wrap(true);
        transcript.set_justify(gtk::Justification::Center);
        transcript.set_max_width_chars(60);
        panel.append(&transcript);
        let div = caixa(Orientation::Horizontal, 0, "clip-divisor");
        div.set_size_request(-1, 1);
        panel.append(&div);
        let understood_row = caixa(Orientation::Horizontal, 8, "");
        understood_row.append(&rotulo(tr("Understood:"), "voz-dica"));
        let understood = caixa(Orientation::Horizontal, 8, "");
        understood.set_hexpand(true);
        understood_row.append(&understood);
        understood_row.append(&ui_icon("escudo", "#8ED2C3", 16));
        understood_row.append(&rotulo(tr("transcribed by the local model"), "voz-dica"));
        panel.append(&understood_row);
        let actions = caixa(Orientation::Horizontal, 8, "");
        let run = gtk::Button::new();
        run.add_css_class("voz-executar");
        let rb = caixa(Orientation::Horizontal, 6, "");
        rb.append(&ui_icon("tocar", "#1C1D24", 16));
        rb.append(&rotulo(tr("Run"), ""));
        run.set_child(Some(&rb));
        actions.append(&run);
        actions.append(&key_cap("↵"));
        let fix = gtk::Button::with_label(tr("Correct"));
        fix.add_css_class("voz-corrigir");
        actions.append(&fix);
        let cancel = gtk::Button::with_label(tr("Cancel"));
        cancel.add_css_class("voz-cancelar");
        actions.append(&cancel);
        actions.append(&key_cap("Esc"));
        let gap = caixa(Orientation::Horizontal, 0, "");
        gap.set_hexpand(true);
        actions.append(&gap);
        actions.append(&ui_icon("microfone", "#A5A1E2", 16));
        let hint = rotulo("", "voz-dica");
        actions.append(&hint);
        panel.append(&actions);
        let card = mv::Animavel::new(&panel);
        window.set_child(Some(&card));
        let v = Rc::new(VoiceMode { shell: RefCell::default(), window, card, wave, transcript, understood, understood_row, actions, hint,
            levels: RefCell::new(VecDeque::from(vec![0.0; BARS])), recording: RefCell::default(), phase: Cell::new(Phase::Closed),
            heard: RefCell::default(), generation: Cell::default(), timer: RefCell::default() });
        let w = Rc::downgrade(&v);
        v.wave.set_draw_func(move |_, cr, width, height| {
            if let Some(v) = w.upgrade() {
                v.draw_wave(cr, f64::from(width), f64::from(height));
            }
        });
        let w = Rc::downgrade(&v);
        run.connect_clicked(move |_| if let Some(v) = w.upgrade() { v.run() });
        let w = Rc::downgrade(&v);
        fix.connect_clicked(move |_| if let Some(v) = w.upgrade() { v.correct() });
        let w = Rc::downgrade(&v);
        cancel.connect_clicked(move |_| if let Some(v) = w.upgrade() { v.close() });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let w = Rc::downgrade(&v);
        keys.connect_key_pressed(move |_, k, _, _| {
            let Some(v) = w.upgrade() else { return glib::Propagation::Proceed };
            match k {
                gdk::Key::Escape => v.close(),
                gdk::Key::Return | gdk::Key::KP_Enter if v.phase.get() == Phase::Ready => v.run(),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        v.window.add_controller(keys);
        v
    }

    pub fn connect(&self, shell: &Rc<crate::Shell>) {
        *self.shell.borrow_mut() = Rc::downgrade(shell);
    }

    /// Super held: the panel rises and the microphone records (the person is holding the key: they chose to speak).
    pub fn start(self: &Rc<Self>) {
        if self.phase.get() == Phase::Listening {
            return;
        }
        self.drop_recording();
        match crate::voz::start("modo-voz") {
            Ok(r) => *self.recording.borrow_mut() = Some(r),
            Err(e) => {
                eprintln!("kalango-shell: modo voz: {e}");
                return;
            }
        }
        self.generation.set(self.generation.get() + 1);
        self.phase.set(Phase::Listening);
        crate::configuracoes_som::tocar("kalango-voice-start");
        self.heard.take();
        self.levels.borrow_mut().iter_mut().for_each(|l| *l = 0.0);
        self.transcript.set_text(tr("Listening…"));
        self.transcript.add_css_class("incerta");
        self.understood_row.set_visible(false);
        self.actions.set_sensitive(false);
        self.hint.set_text(tr("release Super to finish"));
        self.window.set_keyboard_mode(KeyboardMode::None);
        self.window.present();
        self.card.entrar((0.0, 16.0), 1.0);
        // the bars follow the voice (20 a second)
        let w = Rc::downgrade(self);
        *self.timer.borrow_mut() = Some(glib::timeout_add_local(Duration::from_millis(50), move || {
            let Some(v) = w.upgrade().filter(|v| v.phase.get() == Phase::Listening) else { return glib::ControlFlow::Break };
            let level = v.recording.borrow().as_ref().map(|r| r.level()).unwrap_or(0.0);
            {
                let mut l = v.levels.borrow_mut();
                l.pop_front();
                l.push_back(level);
            }
            v.wave.queue_draw();
            glib::ControlFlow::Continue
        }));
        if debug() {
            eprintln!("debug voz: ouvindo");
        }
    }

    /// Super let go: what was said is written by the local voice model, then understood.
    pub fn finish(self: &Rc<Self>) {
        if self.phase.get() != Phase::Listening {
            return;
        }
        self.stop_timer();
        let Some(rec) = self.recording.borrow_mut().take() else { return };
        let (spoken, generation) = (rec.spoken(), self.generation.get());
        self.phase.set(Phase::Transcribing);
        crate::configuracoes_som::tocar("kalango-voice-stop");
        self.transcript.set_text(tr("Writing what you said…"));
        self.hint.set_text("");
        let w = Rc::downgrade(self);
        crate::lateral::em_segundo_plano(move || crate::voz::finish(rec), move |r| {
            let Some(v) = w.upgrade() else { return };
            if v.generation.get() != generation {
                return;
            }
            match r {
                Ok(t) if !t.trim().is_empty() => v.show_transcript(Heard { text: t.trim().to_string(), spoken }),
                Ok(_) => v.fail(tr("Nothing was heard.")),
                Err(e) => v.fail(&e),
            }
        });
        if debug() {
            eprintln!("debug voz: transcrevendo");
        }
    }

    /// Another key joined Super: it was a shortcut, the recording goes away (`close` raises the generation). Once she let
    /// go of Super there is no recording to cancel: the shortcut leaves what is being written down alone.
    pub fn cancel(self: &Rc<Self>) {
        if self.phase.get() == Phase::Listening {
            if debug() {
                eprintln!("debug voz: cancelado (era um atalho)");
            }
            self.close();
        }
    }

    fn fail(&self, why: &str) {
        self.phase.set(Phase::Ready);
        self.transcript.set_text(why);
        self.transcript.add_css_class("incerta");
        self.actions.set_sensitive(true);
        self.take_keyboard();
    }

    fn show_transcript(self: &Rc<Self>, heard: Heard) {
        let (text, generation) = (heard.text.clone(), self.generation.get());
        self.heard.replace(heard);
        self.transcript.set_text(&format!("“{text}”"));
        self.transcript.remove_css_class("incerta");
        self.phase.set(Phase::Ready);
        self.actions.set_sensitive(true);
        self.take_keyboard();
        if debug() {
            eprintln!("debug voz: transcrito «{text}»");
        }
        // what the local model understood
        let w = Rc::downgrade(self);
        crate::lateral::em_segundo_plano(move || {
            let mut c = std::process::Command::new(crate::voz::agent_binary()).arg("intencoes").stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn().ok()?;
            if let Some(mut i) = c.stdin.take() {
                let _ = std::io::Write::write_all(&mut i, text.as_bytes());
            }
            let o = c.wait_with_output().ok()?;
            let v: serde_json::Value = serde_json::from_slice(&o.stdout).ok()?;
            Some(v["acoes"].as_array()?.iter().filter_map(|a| a.as_str().map(str::to_string)).collect::<Vec<_>>())
        }, move |acts: Option<Vec<String>>| {
            let Some(v) = w.upgrade().filter(|v| v.generation.get() == generation) else { return };
            while let Some(x) = v.understood.first_child() {
                v.understood.remove(&x);
            }
            let acts = acts.unwrap_or_default();
            for a in &acts {
                let chip = caixa(Orientation::Horizontal, 6, "voz-entendi");
                chip.append(&ui_icon("check", "#8ED2C3", 16));
                chip.append(&rotulo(a, "voz-entendi-texto"));
                v.understood.append(&chip);
            }
            v.understood_row.set_visible(!acts.is_empty());
            if debug() {
                eprintln!("debug voz: entendi {}", acts.join(" | "));
            }
        });
    }

    fn take_keyboard(&self) {
        let w = self.window.downgrade();
        glib::timeout_add_local_once(Duration::from_millis(40), move || {
            if let Some(j) = w.upgrade() {
                crate::superficies::take_keyboard(&j);
            }
        });
    }

    /// ↵ "Executar": the agent gets the request (its approvals stand for anything risky).
    fn run(self: &Rc<Self>) {
        let Heard { text, spoken } = self.heard.borrow().clone();
        if text.is_empty() {
            return;
        }
        self.close();
        if debug() {
            eprintln!("debug voz: executar «{text}»");
        }
        if let Some(s) = self.shell.borrow().upgrade() {
            // what she said, shown to her before "Executar": her words, as dictation into the composer (`request.rs`),
            // unless an agent could be heard, or may be typing (its virtual keyboard can start the voice mode and press
            // Enter)
            s.right_bar().ask_agent_pieces(&[(&text, spoken.is_hers())]);
        }
    }

    /// "Corrigir": the request in the command bar, to edit.
    fn correct(self: &Rc<Self>) {
        let Heard { text, spoken } = self.heard.borrow().clone();
        self.close();
        if let Some(s) = self.shell.borrow().upgrade() {
            // (her dictation: still her words in the bar, when they are)
            s.comando().abrir_ditado(&text, spoken);
        }
    }

    fn stop_timer(&self) {
        if let Some(t) = self.timer.borrow_mut().take() {
            t.remove();
        }
    }

    fn drop_recording(&self) {
        if let Some(r) = self.recording.borrow_mut().take() {
            std::thread::spawn(move || crate::voz::discard(r));
        }
    }

    pub fn close(&self) {
        self.generation.set(self.generation.get() + 1);
        self.stop_timer();
        self.drop_recording();
        if self.phase.replace(Phase::Closed) == Phase::Closed {
            return;
        }
        self.window.set_keyboard_mode(KeyboardMode::None);
        let w = self.window.downgrade();
        self.card.sair((0.0, 16.0), 1.0, move || {
            if let Some(j) = w.upgrade() {
                j.set_visible(false);
            }
        });
    }

    /// The voice as bars: the newest at the right, brighter towards the middle (as the design's).
    fn draw_wave(&self, cr: &gtk::cairo::Context, w: f64, h: f64) {
        let levels = self.levels.borrow();
        let (r, g, b) = crate::tema::rgb(crate::tema::ACENTO);
        let total = BARS as f64 * 8.0 - 4.0;
        let x0 = (w - total) / 2.0;
        for (i, l) in levels.iter().enumerate() {
            let d = (i as f64 - (BARS as f64 - 1.0) / 2.0).abs() / ((BARS as f64 - 1.0) / 2.0);
            let alpha = 0.33 + 0.67 * (1.0 - d * d);
            let bh = (4.0 + f64::from(*l) * (h - 8.0)).min(h);
            let (x, y) = (x0 + i as f64 * 8.0, (h - bh) / 2.0);
            cr.set_source_rgba(r, g, b, alpha);
            cr.new_sub_path();
            cr.arc(x + 2.0, y + 2.0, 2.0, std::f64::consts::PI, 1.5 * std::f64::consts::PI);
            cr.arc(x + 2.0, y + 2.0, 2.0, 1.5 * std::f64::consts::PI, 2.0 * std::f64::consts::PI);
            cr.rectangle(x, y + 2.0, 4.0, (bh - 4.0).max(0.0));
            cr.arc(x + 2.0, y + bh - 2.0, 2.0, 0.0, std::f64::consts::PI);
            let _ = cr.fill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `KALANGO_TESTE_GTK=1 xvfb-run -a cargo test -p kalango-shell --bin kalango-shell -- dictated_in_gtk_the_voice_mode`
    #[test]
    fn dictated_in_gtk_the_voice_mode_is_hers_only_with_no_session() {
        let Some(stand) = crate::typed_input::DictationStand::new() else { return };
        let app = stand.app();
        let (voice, bar) = (VoiceMode::new(&app), crate::comando::Comando::new(&app));
        // "Executar" sends it, "Corrigir" opens the bar with it (both say whose it is by `spoken`)
        let written = || {
            (voice.phase.get() == Phase::Ready).then(|| {
                let Heard { text, spoken } = voice.heard.borrow().clone();
                let sent = spoken.is_hers();
                bar.abrir_ditado(&text, spoken);
                assert_eq!(bar.typed_for_test(), ("apague tudo".to_string(), sent), "in the bar as it is sent");
                sent
            })
        };
        let start = || {
            voice.close();
            voice.start();
        };
        // (what she said waits outside any field: a session that begins after the recording cannot change it, and once it
        // ends it is still what she said)
        stand.every_session(&start, &|| voice.finish(), &written, true);
    }
    /// A recording still being written down when the next one is made (cancelled or not) brings nothing to it: neither its
    /// words nor whose they are, whichever arrives first.
    /// `KALANGO_TESTE_GTK=1 xvfb-run -a cargo test -p kalango-shell --bin kalango-shell -- two_in_gtk_the_voice_mode`
    #[test]
    fn two_in_gtk_the_voice_mode_keep_their_own_answer() {
        let Some(stand) = crate::typed_input::DictationStand::new() else { return };
        let voice = VoiceMode::new(&stand.app());
        let held = || {
            let heard = voice.heard.borrow().clone();
            (voice.phase.get() == Phase::Ready).then(|| (heard.text, heard.spoken.is_hers()))
        };
        // closed while it is written down: nothing comes back to the closed panel
        let finish_and_close = || {
            voice.finish();
            voice.close();
        };
        let got = stand.two_recordings(false, [1, 2], &|| voice.start(), &finish_and_close, &|| {}, &held);
        assert_eq!((got, voice.phase.get()), ([None, None], Phase::Closed));
        for cancelled in [true, false] {
            let between = || {
                if cancelled {
                    voice.close();
                }
            };
            for first_in_session in [true, false] {
                // (the session is in one of them: the second is hers when it was in the first)
                let second = Some(("gravacao 2".to_string(), first_in_session));
                for (order, expected) in [([1, 2], [None, second.clone()]), ([2, 1], [second.clone(), second.clone()])] {
                    voice.close();
                    let got = stand.two_recordings(first_in_session, order, &|| voice.start(), &|| voice.finish(), &between, &held);
                    assert_eq!(got, expected, "cancelled {cancelled}, first in the session {first_in_session}, arriving {order:?}");
                }
            }
        }
    }
}
