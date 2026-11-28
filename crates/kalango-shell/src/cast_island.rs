//! Kalango Cast in the top bar (design "Kalango Cast · Integração com o sistema"): while Kalango Cast records, the
//! island shows it (the red dot, recording or paused, the time) and its menu acts on the recording: pause, mark this
//! moment, save the replay, stop, open Kalango Cast. It reads the recording service's own socket
//! (`$XDG_RUNTIME_DIR/kalango/cast.sock`, the user's, JSON-RPC `record.status`) once a second while the socket exists.
//! Resuming is not here: the service takes it only from Kalango Cast's own connection, so "Resume" opens the app.

use std::cell::RefCell;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{glib, Align, Orientation};
use serde_json::{json, Value};

use crate::i18n::tr;
use crate::ui::{caixa, rotulo};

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
    let sock = socket().ok_or("XDG_RUNTIME_DIR")?;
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

fn open_cast() {
    if let Some(app) = gtk::gio::DesktopAppInfo::new("os.kalango.Cast.desktop") {
        let _ = app.launch(&[], gtk::gio::AppLaunchContext::NONE);
    }
}

/// Runs a request off the GTK thread.
fn act(method: &'static str) {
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

    // the service's state, read once a second off the GTK thread while its socket exists
    let (tx, rx) = async_channel::bounded::<Option<CastState>>(1);
    std::thread::Builder::new()
        .name("kalango-cast-ilha".into())
        .spawn(move || loop {
            let st = if socket().is_some_and(|s| s.exists()) { call("record.status", json!({})).ok().and_then(|v| state_of(&v)) } else { None };
            if tx.send_blocking(st).is_err() {
                return;
            }
            std::thread::sleep(Duration::from_secs(1));
        })
        .ok();
    let centro = centro.downgrade();
    glib::spawn_future_local(async move {
        while let Ok(st) = rx.recv().await {
            let Some(c) = centro.upgrade() else { return };
            let was = STATE.with(|s| s.replace(st.clone()));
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
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_island_follows_the_services_status() {
        assert_eq!(state_of(&json!({"recording": false})), None);
        assert_eq!(state_of(&json!({"recording": true, "duration_s": 4368.7, "paused": true, "replay_s": 120})), Some(CastState { seconds: 4368, paused: true, replay: true }));
        assert_eq!(state_of(&json!({"recording": true})), Some(CastState::default()));
        assert_eq!(clock(4368), "01:12:48");
        assert_eq!(clock(768), "12:48");
    }

    #[test]
    fn no_service_is_an_error_not_a_hang() {
        // a runtime folder with no socket: the call fails at once
        let dir = std::env::temp_dir().join(format!("kalango-cast-ilha-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // SAFETY: tests of this module do not read the variable concurrently.
        let old = std::env::var_os("XDG_RUNTIME_DIR");
        unsafe { std::env::set_var("XDG_RUNTIME_DIR", &dir) };
        let r = call("record.status", json!({}));
        match old {
            // SAFETY: as above.
            Some(v) => unsafe { std::env::set_var("XDG_RUNTIME_DIR", v) },
            // SAFETY: as above.
            None => unsafe { std::env::remove_var("XDG_RUNTIME_DIR") },
        }
        assert!(r.is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
