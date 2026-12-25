//! Settings › System › About: the NVIDIA card's section (design: page 15, "Sobre · driver da NVIDIA"). kalangod says what
//! the card has and installs the driver, with its own approval; here is only what the person reads and presses.

use crate::configuracoes::rotulo_cartao;
use crate::configuracoes_moldura::linha_valor;
use crate::superficies::{caixa, rotulo};
use gtk::prelude::*;
use gtk::{Align, Orientation};
use kalango_i18n::{tr, trf};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

#[derive(Clone, Debug, Default, PartialEq)]
enum Work {
    #[default]
    Idle,
    /// The series on its way.
    Installing(String),
    Looking,
    /// Why the last request came to nothing.
    Failed(String),
}

thread_local! {
    // (the installation outlives the page: closing Settings and opening it again shows it still running)
    static WORK: RefCell<Work> = RefCell::default();
}

#[derive(Clone, Debug, PartialEq)]
enum Press {
    Install(String),
    Look,
    Restart,
}

#[derive(Debug, PartialEq)]
struct View {
    in_use: String,
    offer: String,
    text: String,
    button: Option<(&'static str, Option<Press>)>,
}

/// "nvidia-driver-620-open 620.73.04-0ubuntu1" → "620"
fn installed_series(state: &Value) -> Option<String> {
    state["instalado"].as_array()?.iter().filter_map(Value::as_str).find_map(|p| p.strip_prefix("nvidia-driver-")?.split('-').next().map(str::to_string))
}

/// What the section says for kalangod's `driver.nvidia_estado`; None without such a card.
fn view(state: &Value, work: &Work) -> Option<View> {
    if state["placa"] != true {
        return None;
    }
    let nvidia = state["em_uso"].as_array().is_some_and(|a| a.iter().any(|d| d == "nvidia"));
    let installed = installed_series(state);
    let newest = state["series"].as_array().and_then(|a| a.first()?.as_str()).map(str::to_string);
    let in_use = match (nvidia, &installed) {
        (true, Some(n)) => format!("NVIDIA {n}"),
        (true, None) => "NVIDIA".into(),
        _ => tr("nouveau (open)").into(),
    };
    let said = |offer: String, text: String, button| Some(View { in_use: in_use.clone(), offer, text, button });
    if let Work::Installing(n) = work {
        return said(
            trf("installing {series}…", &[("series", n.clone())]),
            tr("Downloading and building it for this computer. It may take more than 10 minutes. You can keep using the system.").into(),
            Some((tr("Installing…"), None)),
        );
    }
    if nvidia {
        return said(tr("in use").into(), tr("To go back to the open driver, undo the installation in the Timeline.").into(), None);
    }
    if let (Some(n), true) = (&installed, state["compilado"] == true) {
        return said(trf("{series} installed", &[("series", n.clone())]), tr("The driver takes effect after a restart.").into(), Some((tr("Restart"), Some(Press::Restart))));
    }
    let failed = match work {
        Work::Failed(e) => Some(e.clone()),
        _ => None,
    };
    match (newest, failed) {
        (Some(n), Some(why)) => said(tr("not installed").into(), why, Some((tr("Try again"), Some(Press::Install(n))))),
        (Some(n), None) => said(
            trf("{series} available", &[("series", n.clone())]),
            tr("Faster in games and video, and needed to use the card with the AI models. The download is large and the system asks for your approval. It takes effect after a restart.").into(),
            Some((tr("Install"), Some(Press::Install(n)))),
        ),
        // (a system just installed has no package lists: nothing found there says nothing about the card)
        (None, failed) => said(
            tr("no version found").into(),
            failed.unwrap_or_else(|| tr("The package lists of this computer have no NVIDIA driver for this card. Looking for one needs the internet.").into()),
            Some(match work {
                Work::Looking => (tr("Looking…"), None),
                _ => (tr("Look"), Some(Press::Look)),
            }),
        ),
    }
}

/// "NVIDIA Corporation GA102 [GeForce RTX 3090] (rev a1)" → "GeForce RTX 3090"
fn card_name(gpu: &str) -> String {
    gpu.split_once('[').and_then(|(_, r)| r.split_once(']')).map(|(n, _)| n.to_string()).unwrap_or_else(|| gpu.to_string())
}

fn ask(tool: &'static str, args: Value) -> Result<Value, String> {
    // (the approval, a slow network and the build fit in it)
    let r = crate::servicos::kalangod_rpc_wait("tools/call", json!({"name": tool, "arguments": args}), Duration::from_secs(3 * 3600))?;
    match r["isError"] == true {
        true => Err(r["content"][0]["text"].as_str().unwrap_or("").to_string()),
        false => Ok(r["structuredContent"].clone()),
    }
}

/// Fills `place`, which stays hidden on a computer without an NVIDIA card.
pub fn refresh(place: &gtk::Box, gpu: &str) {
    let (place, gpu) = (place.downgrade(), gpu.to_string());
    crate::lateral::em_segundo_plano(|| crate::servicos::kalangod_chamar("driver.nvidia_estado", json!({})), move |r| {
        if let (Some(place), Ok(state)) = (place.upgrade(), r) {
            draw(&place, &Rc::new(state), &gpu);
        }
    });
}

fn draw(place: &gtk::Box, state: &Rc<Value>, gpu: &str) {
    while let Some(c) = place.first_child() {
        place.remove(&c);
    }
    let v = view(state, &WORK.with_borrow(Clone::clone));
    place.set_visible(v.is_some());
    let Some(v) = v else { return };
    let card = caixa(Orientation::Vertical, 6, "cfg-cartao");
    card.append(&rotulo_cartao("monitor", tr("GRAPHICS CARD")));
    for (k, t) in [(tr("Card"), &card_name(gpu)), (tr("Driver in use"), &v.in_use), (tr("NVIDIA driver"), &v.offer)] {
        let (line, value) = linha_valor(k);
        line.add_css_class("cfg-kv");
        value.set_max_width_chars(48);
        value.set_text(t);
        card.append(&line);
    }
    let foot = caixa(Orientation::Horizontal, 8, "");
    let text = rotulo(&v.text, "cfg-sub");
    text.set_xalign(0.0);
    text.set_wrap(true);
    text.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    text.set_hexpand(true);
    text.set_valign(Align::Center);
    foot.append(&text);
    if let Some((label, press)) = v.button {
        let b = gtk::Button::with_label(label);
        b.add_css_class("cfg-botao");
        b.set_valign(Align::Center);
        b.set_sensitive(press.is_some());
        let (w, state, gpu) = (place.downgrade(), state.clone(), gpu.to_string());
        b.connect_clicked(move |_| {
            let (tool, args, work) = match press.clone() {
                Some(Press::Install(n)) => ("driver.nvidia_instalar", json!({"serie": n}), Work::Installing(n)),
                Some(Press::Look) => ("atualizacoes.verificar", json!({}), Work::Looking),
                Some(Press::Restart) => return crate::energia::Energia::fazer("reiniciar", false),
                None => return,
            };
            WORK.set(work);
            if let Some(p) = w.upgrade() {
                draw(&p, &state, &gpu);
            }
            let (w, gpu) = (w.clone(), gpu.clone());
            crate::lateral::em_segundo_plano(move || ask(tool, args), move |r| {
                WORK.set(match r {
                    Ok(v) => v["falhou"].as_str().map_or(Work::Idle, |e| Work::Failed(e.into())),
                    Err(e) => Work::Failed(e),
                });
                if let Some(p) = w.upgrade() {
                    refresh(&p, &gpu);
                }
            });
        });
        foot.append(&b);
    }
    card.append(&foot);
    place.append(&card);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(in_use: &str, installed: &[&str], built: bool, series: &[&str]) -> Value {
        json!({"placa": true, "em_uso": [in_use], "instalado": installed, "compilado": built, "series": series})
    }

    fn press(state: &Value, work: &Work) -> Option<Press> {
        view(state, work).unwrap().button.and_then(|b| b.1)
    }

    #[test]
    fn each_state_of_the_card_offers_what_can_be_done() {
        assert_eq!(view(&json!({"placa": false}), &Work::Idle), None);
        let new = state("nouveau", &[], false, &["620", "595"]);
        assert_eq!(press(&new, &Work::Idle), Some(Press::Install("620".into())));
        assert_eq!(press(&new, &Work::Installing("620".into())), None);
        let failed = view(&new, &Work::Failed("why".into())).unwrap();
        assert_eq!((failed.text.as_str(), failed.button.unwrap().1), ("why", Some(Press::Install("620".into()))));
        let done = ["nvidia-driver-620-open 620.73.04-0ubuntu1", "nvidia-dkms-620-open 620.73.04-0ubuntu1"];
        assert_eq!(press(&state("nouveau", &done, true, &["620"]), &Work::Idle), Some(Press::Restart));
        let used = view(&state("nvidia", &done, true, &["620"]), &Work::Idle).unwrap();
        assert_eq!((used.in_use.as_str(), used.button), ("NVIDIA 620", None));
    }

    #[test]
    fn a_system_without_package_lists_looks_for_them() {
        let empty = state("nouveau", &[], false, &[]);
        assert_eq!(press(&empty, &Work::Idle), Some(Press::Look));
        assert_eq!(press(&empty, &Work::Looking), None);
        assert_eq!(press(&empty, &Work::Failed("offline".into())), Some(Press::Look));
    }

    #[test]
    fn the_card_is_called_by_its_name() {
        assert_eq!(card_name("NVIDIA Corporation GA102 [GeForce RTX 3090] (rev a1)"), "GeForce RTX 3090");
        assert_eq!(card_name("RTX 3090 · 24 GB of VRAM"), "RTX 3090 · 24 GB of VRAM");
    }

    /// Each state drawn as in the design (940 px wide, as there), with its button; KALANGO_CAPTURAS keeps the pictures.
    #[test]
    fn the_card_in_gtk_draws_every_state() {
        use crate::gold_test as o;
        let Some(dir) = o::isolated("placa-de-video") else { return };
        let place = caixa(Orientation::Vertical, 0, "");
        place.set_size_request(940, -1);
        place.set_valign(Align::Start);
        let window = gtk::Window::new();
        window.set_decorated(false);
        window.set_child(Some(&place));
        window.present();
        let done = ["nvidia-driver-620-open 620.73.04-0ubuntu1"];
        let new = state("nouveau", &[], false, &["620"]);
        let states = [
            ("disponivel", new.clone(), Work::Idle, Some(true)),
            ("instalando", new.clone(), Work::Installing("620".into()), Some(false)),
            ("reiniciar", state("nouveau", &done, true, &["620"]), Work::Idle, Some(true)),
            ("falhou", new, Work::Failed("the driver was not built for this kernel ".repeat(9)), Some(true)),
            ("em-uso", state("nvidia", &done, true, &["620"]), Work::Idle, None),
            ("sem-versao", state("nouveau", &[], false, &[]), Work::Idle, Some(true)),
        ];
        let out = std::env::var_os("KALANGO_CAPTURAS").map(std::path::PathBuf::from);
        for style in ["escuro", "claro"] {
            crate::tema::salvar(&crate::tema::Tema { estilo: style.into(), ..crate::tema::ler() });
            crate::tema::aplicar(&crate::tema::ler());
            o::run(600);
            for (name, state, work, button) in states.clone() {
                WORK.set(work);
                draw(&place, &Rc::new(state), "NVIDIA Corporation GA102 [GeForce RTX 3090] (rev a1)");
                o::run(150);
                assert_eq!(o::size(&place).0, 940, "{name}: nothing widens the card");
                let last = place.first_child().and_then(|c| c.last_child()).and_then(|f| f.last_child());
                assert_eq!(last.and_downcast::<gtk::Button>().map(|b| b.is_sensitive()), button, "{name}");
                if let Some(out) = &out {
                    std::fs::create_dir_all(out).unwrap();
                    let (w, h) = o::size(&place);
                    let snap = gtk::Snapshot::new();
                    gtk::WidgetPaintable::new(Some(&place)).snapshot(&snap, w as f64, h as f64);
                    let node = snap.to_node().expect("drawn");
                    window.renderer().expect("a renderer").render_texture(&node, None).save_to_png(out.join(format!("placa-{name}-{style}.png"))).unwrap();
                }
            }
        }
        window.destroy();
        o::clean(&dir);
    }
}
