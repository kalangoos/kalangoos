//! Pastes into the focused window as the person would: Ctrl+V (Ctrl+Shift+V in a terminal) through the
//! compositor's virtual keyboard (zwp_virtual_keyboard_v1), once the clipboard holds what was chosen.

use crate::clipboard_lend::{Lent, Why};
use std::io::Write;
use std::os::fd::AsFd;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{zwp_virtual_keyboard_manager_v1 as manager, zwp_virtual_keyboard_v1 as keyboard};

/// Just the keys a paste needs (the compositor fills in the rest from its own data).
const KEYMAP: &str = "xkb_keymap {
xkb_keycodes \"kalango\" { minimum = 8; maximum = 255; <LCTL> = 37; <LFSH> = 50; <AB04> = 55; };
xkb_types \"kalango\" { include \"complete\" };
xkb_compat \"kalango\" { include \"complete\" };
xkb_symbols \"kalango\" {
  key <LCTL> { [ Control_L ] };
  key <LFSH> { [ Shift_L ] };
  key <AB04> { [ v, V ] };
  modifier_map Control { <LCTL> };
  modifier_map Shift { <LFSH> };
};
};
";

// evdev codes (the keymap's less 8) and the modifier masks
const CTRL: u32 = 29;
const SHIFT: u32 = 42;
const V: u32 = 47;
const MASK_SHIFT: u32 = 1;
const MASK_CTRL: u32 = 4;

struct State {
    seat: Option<wl_seat::WlSeat>,
    manager: Option<manager::ZwpVirtualKeyboardManagerV1>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(s: &mut Self, r: &wl_registry::WlRegistry, ev: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_registry::Event::Global { name, interface, version } = ev {
            match interface.as_str() {
                "wl_seat" if s.seat.is_none() => s.seat = Some(r.bind(name, version.min(7), qh, ())),
                "zwp_virtual_keyboard_manager_v1" => s.manager = Some(r.bind(name, 1, qh, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<manager::ZwpVirtualKeyboardManagerV1, ()> for State {
    fn event(_: &mut Self, _: &manager::ZwpVirtualKeyboardManagerV1, _: manager::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<keyboard::ZwpVirtualKeyboardV1, ()> for State {
    fn event(_: &mut Self, _: &keyboard::ZwpVirtualKeyboardV1, _: keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

/// Where she was writing: the window in use, and whether a panel of the shell over it had the keyboard.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Target {
    window: Option<u64>,
    over: bool,
}

impl Target {
    /// The one now. A dictation takes it when she begins to speak.
    pub fn now() -> Target {
        Target { window: window_in_use().0, over: shell_field_in_use() }
    }

    /// Whether what was said for this one may be written where she is now.
    fn still(self, now: Target) -> bool {
        self == now && (self.over || self.window.is_some())
    }
}

/// Puts what was said in the field she was in when she began to speak, through the clipboard: what is pasted is never taken as
/// typed by her. The clipboard is lent (`clipboard_lend`): what she had copied is never lost, and the text enters no history.
/// When it cannot be written (another window is in use, the clipboard could not be taken, nobody took the paste), it is kept in
/// a notice, with a button that copies it. Returns at once, whatever the program does.
pub fn paste_text(text: &str, target: Target) {
    let Some(text) = writable(text, target) else { return };
    #[cfg(test)]
    SENT.with_borrow_mut(|s| s.push((Sent::Pasted, text.clone())));
    if cfg!(test) {
        return;
    }
    let words = text.clone();
    let shell_terminal = target.over && shell_terminal_in_use();
    let program = Arc::new(AtomicU32::new(0));
    let got_keys = program.clone();
    let keys = move || {
        // (again: the clipboard took a moment to be read)
        let (window, app) = window_in_use();
        if window != target.window {
            return Err(Why::Elsewhere);
        }
        if !target.over {
            got_keys.store(window_program(), Ordering::Relaxed);
        }
        paste(shell_terminal || !target.over && crate::clipboard::is_terminal(&app)).map_err(Why::Failed)
    };
    // (once she is in another window, her own copy is back there, and the stalled one does not hear of it: the compositor
    // tells only the window in use what is on the clipboard)
    let behind = move |since| match program.load(Ordering::Relaxed) {
        0 => false,
        pid => crate::stalled::behind(pid, since) && window_in_use().0 == target.window,
    };
    crate::clipboard_lend::lend(&text, keys, behind, move |l| {
        if std::env::var_os("KALANGO_SHELL_DEBUG").is_some() {
            eprintln!("debug colar: {l:?}");
        }
        if let Lent::Not(why) = l {
            gtk::glib::idle_add_once(move || keep(&words, why));
        }
    });
}

/// What was said as it may go to `target`, or nothing when she is in another window by now: then it is in a notice.
pub fn writable(text: &str, target: Target) -> Option<String> {
    if !target.still(Target::now()) {
        keep(text, Why::Elsewhere);
        return None;
    }
    Some(clean(text, if target.over { shell_terminal_in_use() } else { runs_lines(&window_in_use().1) }))
}

/// A window where a line break may run what came before it: a terminal, by its usual names, or one that is not known.
fn runs_lines(app_id: &str) -> bool {
    let a = app_id.to_lowercase();
    a.is_empty() || crate::clipboard::is_terminal(&a) || ["term", "rxvt", "tabby", "hyper", "warp", "contour"].iter().any(|t| a.contains(t))
}

/// A transcript is words: no control character of it reaches a program. Line breaks and tabs stay, except where a line break
/// runs the line (`runs_lines`): whoever was heard must not be able to press Enter there.
fn clean(text: &str, one_line: bool) -> String {
    text.replace("\r\n", "\n")
        .chars()
        .map(|c| match c {
            '\n' | '\t' if !one_line => c,
            '\u{2028}' | '\u{2029}' if one_line => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect()
}

/// The panel of the shell that has the keyboard. (One that was hidden may go on saying that it is active: the drop-down
/// terminal does, once it was opened.)
fn shell_panel_in_use() -> Option<gtk::Window> {
    use gtk::prelude::*;
    use gtk4_layer_shell::LayerShell;
    if !gtk::is_initialized() {
        return None;
    }
    gtk::Window::list_toplevels().into_iter().filter_map(|w| w.downcast::<gtk::Window>().ok()).find(|w| w.is_active() && w.is_visible() && w.is_layer_window())
}

fn shell_field_in_use() -> bool {
    shell_panel_in_use().is_some()
}

/// She is in a terminal of the shell's own panel (the drop-down one): a line break runs the line there too. The panel has
/// text fields as well, and those are fields as any other.
fn shell_terminal_in_use() -> bool {
    shell_panel_in_use().is_some_and(|w| in_a_terminal(&w))
}

/// (With anything but a text field in focus, or nothing, a panel that has a terminal counts as one.)
fn in_a_terminal(w: &gtk::Window) -> bool {
    use gtk::prelude::*;
    !GtkWindowExt::focus(w).is_some_and(|f| f.is::<gtk::Text>() || f.is::<gtk::TextView>()) && has_a_terminal(w.upcast_ref())
}

fn has_a_terminal(w: &gtk::Widget) -> bool {
    use gtk::prelude::*;
    w.is::<vte4::Terminal>() || std::iter::successors(w.first_child(), |c| c.next_sibling()).any(|c| has_a_terminal(&c))
}

/// The process of the window in use (0: not known).
fn window_program() -> u32 {
    let w = crate::servicos::niri_pedido(serde_json::json!("FocusedWindow")).unwrap_or_default();
    w["FocusedWindow"]["pid"].as_u64().and_then(|p| p.try_into().ok()).unwrap_or(0)
}

/// The window in use and its app id (none and empty: there is none, or it is not known).
fn window_in_use() -> (Option<u64>, String) {
    #[cfg(test)]
    let v = IN_USE.with_borrow(|(id, app)| serde_json::json!({ "FocusedWindow": { "id": id, "app_id": app } }));
    #[cfg(not(test))]
    let v = crate::servicos::niri_pedido(serde_json::json!("FocusedWindow")).unwrap_or_default();
    let w = &v["FocusedWindow"];
    (w["id"].as_u64(), w["app_id"].as_str().unwrap_or("").to_string())
}

/// The words that were not written stay in a notice, with why and a button that copies them.
fn keep(words: &str, why: Why) {
    use kalango_i18n::{tr, trf};
    #[cfg(test)]
    SENT.with_borrow_mut(|s| s.push((Sent::Kept, words.to_string())));
    if cfg!(test) {
        return;
    }
    let why = match why {
        Why::Unreadable => tr("What you said was not written: what you had copied could not be kept aside, so the clipboard was not touched.").to_string(),
        Why::Copied => tr("What you said was not written: something was copied at that moment, and it is on the clipboard.").to_string(),
        Why::Elsewhere => tr("What you said was not written: you are in another window now.").to_string(),
        Why::NoTaker => tr("What you said was not written: no field took it.").to_string(),
        Why::Failed(e) => trf("What you said could not be written: {error}", &[("error", e)]),
    };
    if std::env::var_os("KALANGO_SHELL_DEBUG").is_some() {
        eprintln!("debug colar: guardado no aviso ({} caracteres)", words.chars().count());
    }
    let words = words.trim().to_string();
    if let Some(s) = crate::shell_atual() {
        let body = format!("{why}\n“{words}”");
        s.notificacoes().notify_only_copy(tr("Dictation"), tr("Dictation"), &body, &[("copiar", tr("Copy"))], move |_| {
            if let Err(e) = crate::clipboard::copy_text(&words, false) {
                eprintln!("kalango-shell: copiar o ditado: {e}");
            }
        });
    }
}

// Test help: the window in use (no compositor in the tests).
#[cfg(test)]
thread_local! {
    static IN_USE: std::cell::RefCell<(Option<u64>, String)> = const { std::cell::RefCell::new((None, String::new())) };
}

/// Test help: `app` has the window in use from here on.
#[cfg(test)]
pub fn use_window(id: u64, app: &str) {
    IN_USE.set((Some(id), app.into()));
}

/// Test help: what the shell sent to the field in use. The virtual keyboard (`osk::type_text`) says it too.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Sent {
    Typed,
    Pasted,
    /// in the notice, not in a field
    Kept,
}

#[cfg(test)]
thread_local! {
    pub(crate) static SENT: std::cell::RefCell<Vec<(Sent, String)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Ctrl+V into the focused window (with Shift for a terminal). Blocking for a few milliseconds.
pub fn paste(shift: bool) -> Result<(), String> {
    let con = Connection::connect_to_env().map_err(|e| e.to_string())?;
    let mut queue = con.new_event_queue();
    let qh = queue.handle();
    let _registry = con.display().get_registry(&qh, ());
    let mut s = State { seat: None, manager: None };
    queue.roundtrip(&mut s).map_err(|e| e.to_string())?;
    let (Some(seat), Some(m)) = (s.seat.clone(), s.manager.clone()) else {
        return Err("the compositor has no virtual keyboard".into());
    };
    let kb = m.create_virtual_keyboard(&seat, &qh, ());
    // the keymap goes as a file (with its closing NUL)
    let path = gtk::glib::user_runtime_dir().join(format!("kalango-colar-{}.xkb", std::process::id()));
    let mut f = std::fs::File::create(&path).map_err(|e| e.to_string())?;
    f.write_all(KEYMAP.as_bytes()).and_then(|_| f.write_all(&[0])).map_err(|e| e.to_string())?;
    let f = std::fs::File::open(&path).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&path);
    kb.keymap(1, f.as_fd(), (KEYMAP.len() + 1) as u32);
    let t = |n: u32| n;
    let mods = MASK_CTRL | if shift { MASK_SHIFT } else { 0 };
    kb.key(t(0), CTRL, 1);
    if shift {
        kb.key(t(1), SHIFT, 1);
    }
    kb.modifiers(mods, 0, 0, 0);
    kb.key(t(2), V, 1);
    kb.key(t(3), V, 0);
    if shift {
        kb.key(t(4), SHIFT, 0);
    }
    kb.key(t(5), CTRL, 0);
    kb.modifiers(0, 0, 0, 0);
    queue.roundtrip(&mut s).map_err(|e| e.to_string())?;
    kb.destroy();
    let _ = con.flush();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_said_goes_only_where_she_began_to_speak() {
        let at = |window: Option<u64>, over: bool| Target { window, over };
        assert!(at(Some(7), false).still(at(Some(7), false)));
        assert!(!at(Some(7), false).still(at(Some(8), false)), "another window");
        assert!(!at(Some(7), true).still(at(Some(7), false)), "the shell's panel closed: the window below never asked for it");
        assert!(!at(Some(7), false).still(at(Some(7), true)), "a panel of the shell opened over it");
        assert!(!at(None, false).still(at(None, false)), "no window: nowhere to write");
        assert!(at(None, true).still(at(None, true)), "a panel of the shell over an empty desktop");
    }

    #[test]
    fn what_was_said_is_not_written_in_another_window() {
        SENT.take();
        use_window(1, "os.kalango.Editor");
        let began = Target::now();
        paste_text("um\ndois", began);
        use_window(1, "xterm");
        paste_text("um\ndois", began);
        use_window(2, "os.kalango.Editor");
        paste_text("três", began);
        let said = |how, t: &str| (how, t.to_string());
        assert_eq!(SENT.take(), [said(Sent::Pasted, "um\ndois"), said(Sent::Pasted, "um dois"), said(Sent::Kept, "três")]);
    }

    #[test]
    fn no_control_character_of_a_transcript_reaches_a_program() {
        assert_eq!(clean("ls\nrm -rf x\r\n\u{3}\u{1b}[A fim\u{2028}a\tb\u{85}", true), "ls rm -rf x   [A fim a b ");
        assert_eq!(clean("um\r\ndois\ttrês\u{1b}\u{8}\r", false), "um\ndois\ttrês   ");
        for a in ["os.kalango.Terminal", "XTerm", "terminator", "URxvt", "foot", ""] {
            assert!(runs_lines(a), "{a}");
        }
        assert!(!runs_lines("os.kalango.Editor") && !runs_lines("firefox"));
    }

    /// The drop-down terminal is a panel of the shell too: a line break in it runs the line.
    #[test]
    fn a_panel_gtk_with_a_terminal_is_told_from_a_field() {
        use gtk::prelude::*;
        if !crate::gtk_test::started() {
            return;
        }
        let (outer, inner, field, terminal) = (gtk::Box::default(), gtk::Overlay::new(), gtk::Entry::new(), vte4::Terminal::new());
        let button = gtk::Button::new();
        outer.append(&field);
        outer.append(&button);
        outer.append(&inner);
        let w = gtk::Window::builder().child(&outer).build();
        assert!(!in_a_terminal(&w));
        inner.set_child(Some(&terminal));
        assert!(in_a_terminal(&w), "nothing in focus");
        GtkWindowExt::set_focus(&w, Some(&terminal));
        assert!(in_a_terminal(&w));
        button.grab_focus();
        assert!(in_a_terminal(&w), "a button of the panel");
        field.grab_focus();
        assert!(!in_a_terminal(&w), "the field to ask for a command, in the same panel");
    }
}
