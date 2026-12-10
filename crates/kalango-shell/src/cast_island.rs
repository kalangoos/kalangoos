//! Kalango Cast in the top bar (design "Kalango Cast · Integração com o sistema"): while Kalango Cast records, the
//! island shows it (the red dot, recording or paused, the time) and its menu acts on the recording: pause, mark this
//! moment, save the replay, stop, open Kalango Cast. It reads the recording service's own socket
//! (`$XDG_RUNTIME_DIR/kalango/cast.sock`, the user's, JSON-RPC `record.status`) once a second while the socket exists.
//! Resuming is not here: the service takes it only from Kalango Cast's own connection, so "Resume" opens the app.

use std::cell::RefCell;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{glib, Align, Orientation};
use kalango_i18n::tr;
use serde_json::{json, Value};

use crate::superficies::{caixa, rotulo};

/// What the island needs of a recording.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CastState {
    pub seconds: u64,
    pub paused: bool,
    pub replay: bool,
}

fn socket() -> Option<PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty())?;
    Some(PathBuf::from(dir).join("kalango").join("cast.sock"))
}

/// One request to the recording service (blocking, short timeout: for a worker thread).
pub fn call(method: &str, params: Value) -> Result<Value, String> {
    call_at(&socket().ok_or("XDG_RUNTIME_DIR")?, method, params)
}

/// [`call`] on a given socket.
pub fn call_at(sock: &std::path::Path, method: &str, params: Value) -> Result<Value, String> {
    let mut s = UnixStream::connect(sock).map_err(|e| e.to_string())?;
    s.set_read_timeout(Some(Duration::from_secs(2))).ok();
    s.set_write_timeout(Some(Duration::from_secs(2))).ok();
    writeln!(s, "{}", json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})).map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(s).take(1 << 20).read_line(&mut line).map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
    match v.get("result") {
        Some(r) => Ok(r.clone()),
        None => Err(v["error"]["message"].as_str().unwrap_or("error").to_string()),
    }
}

/// The recording now, from `record.status` (None: Kalango Cast is not recording).
pub fn state_of(status: &Value) -> Option<CastState> {
    (status["recording"] == json!(true)).then(|| CastState {
        seconds: status["duration_s"].as_f64().unwrap_or(0.0).max(0.0) as u64,
        paused: status["paused"] == json!(true),
        replay: status["replay_s"].as_u64().unwrap_or(0) > 0,
    })
}

/// "01:12:48", or "12:48" under an hour.
pub fn clock(s: u64) -> String {
    if s >= 3600 {
        format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

thread_local! {
    static STATE: RefCell<Option<CastState>> = const { RefCell::new(None) };
}

/// Whether Kalango Cast is recording (the island shows it).
pub fn recording() -> bool {
    STATE.with(|s| s.borrow().is_some())
}

/// The seconds recorded so far (None when no recording runs).
pub fn seconds() -> Option<u64> {
    STATE.with(|s| s.borrow().as_ref().map(|s| s.seconds))
}

/// Whether the recording is paused (false when none runs).
pub fn paused() -> bool {
    STATE.with(|s| s.borrow().as_ref().is_some_and(|s| s.paused))
}

thread_local! {
    /// Who follows the recording starting, pausing and ending (the dock's mark on the Kalango Cast).
    static LISTENERS: RefCell<Vec<Box<dyn Fn()>>> = const { RefCell::new(Vec::new()) };
}

/// `f` runs whenever a recording starts, pauses, resumes or ends.
pub fn on_change(f: impl Fn() + 'static) {
    LISTENERS.with(|l| l.borrow_mut().push(Box::new(f)));
}

/// Whether the change from `was` to `now` is one the listeners hear (not the seconds going by).
pub fn changed(was: &Option<CastState>, now: &Option<CastState>) -> bool {
    match (was, now) {
        (None, None) => false,
        (Some(a), Some(b)) => a.paused != b.paused,
        _ => true,
    }
}

/// Whether `app_id` (a dock item's) is the Kalango Cast.
pub fn is_cast(app_id: &str) -> bool {
    let id = app_id.to_lowercase();
    let id = id.strip_suffix(".desktop").unwrap_or(&id);
    id == "os.kalango.cast" || id.ends_with("_os.kalango.cast")
}

pub(crate) fn open_cast() {
    if let Some(app) = gtk::gio::DesktopAppInfo::new("os.kalango.Cast.desktop") {
        // (through the shell's helper, like every app it starts)
        let _ = crate::apps::launch_with(app.upcast_ref(), &[], None);
    }
}

/// Runs a request off the GTK thread.
pub(crate) fn act(method: &'static str) {
    std::thread::spawn(move || {
        if let Err(e) = call(method, json!({})) {
            eprintln!("kalango-cast {method}: {e}");
        }
    });
}

fn menu_item(text: &str, key: &str, on: impl Fn() + 'static) -> gtk::Button {
    let r = caixa(Orientation::Horizontal, 12, "cast-menu-linha");
    let l = rotulo(text, "");
    l.set_hexpand(true);
    l.set_xalign(0.0);
    r.append(&l);
    if !key.is_empty() {
        r.append(&rotulo(key, "cast-menu-tecla"));
    }
    let b = gtk::Button::builder().child(&r).css_classes(["cast-menu-item"]).build();
    b.connect_clicked(move |b| {
        on();
        if let Some(p) = b.ancestor(gtk::Popover::static_type()).and_downcast::<gtk::Popover>() {
            p.popdown();
        }
    });
    b
}

/// The island page "cast" and its menu; the island shows it while Kalango Cast records.
pub fn island(centro: &gtk::Stack) {
    let b = gtk::MenuButton::new();
    b.add_css_class("ilha");
    b.add_css_class("gravando");
    b.set_valign(Align::Center);
    let r = caixa(Orientation::Horizontal, 8, "");
    let ponto = caixa(Orientation::Horizontal, 0, "gravando-ponto");
    ponto.set_size_request(8, 8);
    ponto.set_valign(Align::Center);
    r.append(&ponto);
    let estado = rotulo(tr("Kalango Cast · recording"), "data");
    r.append(&estado);
    let tempo = rotulo("00:00", "hora");
    r.append(&tempo);
    b.set_child(Some(&r));
    b.set_tooltip_text(Some(tr("Kalango Cast: the recording's menu")));

    let menu = caixa(Orientation::Vertical, 2, "cast-menu");
    let pause = menu_item(tr("Pause"), "P", || act("record.pause"));
    let resume = menu_item(tr("Resume in Kalango Cast"), "", open_cast);
    let mark = menu_item(tr("Mark this moment"), "M", || act("record.mark"));
    let replay = menu_item(tr("Save the replay"), "F9", || act("record.replay"));
    let stop = menu_item(tr("Stop recording"), "", || act("record.stop"));
    stop.add_css_class("perigo");
    let open = menu_item(tr("Open Kalango Cast"), "", open_cast);
    for w in [&pause, &resume, &mark, &replay, &stop, &open] {
        menu.append(w);
    }
    let pop = gtk::Popover::builder().child(&menu).has_arrow(false).css_classes(["cast-popover"]).build();
    b.set_popover(Some(&pop));
    centro.add_named(&b, Some("cast"));

    // the service's state, read once a second off the GTK thread while its socket exists (never two reads at once)
    let reading = std::rc::Rc::new(std::cell::Cell::new(false));
    let centro = centro.downgrade();
    glib::timeout_add_local(Duration::from_secs(1), move || {
        let Some(c) = centro.upgrade() else { return glib::ControlFlow::Break };
        if reading.replace(true) {
            return glib::ControlFlow::Continue;
        }
        let (reading, tempo, estado, pause, resume, replay) =
            (reading.clone(), tempo.clone(), estado.clone(), pause.clone(), resume.clone(), replay.clone());
        crate::lateral::em_segundo_plano(
            || if socket().is_some_and(|s| s.exists()) { call("record.status", json!({})).ok().and_then(|v| state_of(&v)) } else { None },
            move |st: Option<CastState>| {
                reading.set(false);
                let was = STATE.with(|s| s.replace(st.clone()));
                if changed(&was, &st) {
                    LISTENERS.with(|l| {
                        for f in l.borrow().iter() {
                            f();
                        }
                    });
                }
                match &st {
                    Some(s) => {
                        tempo.set_label(&clock(s.seconds));
                        estado.set_label(if s.paused { tr("Kalango Cast · paused") } else { tr("Kalango Cast · recording") });
                        pause.set_visible(!s.paused);
                        resume.set_visible(s.paused);
                        replay.set_visible(s.replay);
                        // an approval waiting, or the shell's own recording, keep the island
                        let busy = matches!(c.visible_child_name().as_deref(), Some("pedido" | "gravando"));
                        if !busy {
                            c.set_visible_child_name("cast");
                        }
                    }
                    None if was.is_some() && c.visible_child_name().as_deref() == Some("cast") => crate::focus_session::idle_island(&c),
                    None => {}
                }
            },
        );
        glib::ControlFlow::Continue
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_starting_pausing_and_ending_are_heard() {
        let st = |seconds, paused| Some(CastState { seconds, paused, replay: false });
        assert!(!changed(&None, &None));
        assert!(changed(&None, &st(0, false)), "a recording starts");
        assert!(!changed(&st(1, false), &st(2, false)), "the seconds go by");
        assert!(changed(&st(2, false), &st(2, true)), "paused");
        assert!(changed(&st(2, true), &None), "ended");
    }

    #[test]
    fn the_cast_is_known_by_its_app_id() {
        assert!(is_cast("os.kalango.Cast"));
        assert!(is_cast("os.kalango.Cast.desktop"));
        assert!(is_cast("flatpak_os.kalango.cast"));
        assert!(!is_cast("os.kalango.Castanha"));
        assert!(!is_cast("org.gnome.Nautilus"));
    }

    use super::*;

    #[test]
    fn the_island_follows_the_services_status() {
        assert_eq!(state_of(&json!({"recording": false})), None);
        assert_eq!(
            state_of(&json!({"recording": true, "duration_s": 4368.7, "paused": true, "replay_s": 120})),
            Some(CastState { seconds: 4368, paused: true, replay: true })
        );
        assert_eq!(state_of(&json!({"recording": true})), Some(CastState::default()));
        assert_eq!(clock(4368), "01:12:48");
        assert_eq!(clock(768), "12:48");
    }

    #[test]
    fn no_service_is_an_error_not_a_hang() {
        let missing = std::env::temp_dir().join(format!("kalango-cast-ilha-{}.sock", std::process::id()));
        let t = std::time::Instant::now();
        assert!(call_at(&missing, "record.status", json!({})).is_err());
        assert!(t.elapsed() < Duration::from_secs(1));
    }

    /// A service that answers: the island's request and the reply's shape (a socket of the test's own).
    #[test]
    fn the_status_is_asked_and_read() {
        let path = std::env::temp_dir().join(format!("kalango-cast-ilha-ok-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let l = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let h = std::thread::spawn(move || {
            let (c, _) = l.accept().unwrap();
            let mut line = String::new();
            BufReader::new(c.try_clone().unwrap()).read_line(&mut line).unwrap();
            let req: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(req["method"], "record.status");
            let mut c = c;
            writeln!(c, "{}", json!({"jsonrpc": "2.0", "id": 1, "result": {"recording": true, "duration_s": 75.0, "paused": false}})).unwrap();
        });
        let v = call_at(&path, "record.status", json!({})).unwrap();
        h.join().unwrap();
        assert_eq!(state_of(&v), Some(CastState { seconds: 75, paused: false, replay: false }));
        let _ = std::fs::remove_file(&path);
    }
}
