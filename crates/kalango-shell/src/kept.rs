//! The settings a slider changes. At each step of the drag only what is in memory changes ([`Store::later`]; every reader in the
//! shell sees it at once). It goes to the disk when the slider rests (300 ms), is let go of, or its page closes ([`slider`]),
//! and when the shell ends ([`settle_now`]), in a thread of its own: the screen does not wait for the disk.

use gtk::prelude::*;
use gtk::{gdk, glib};
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

const REST: Duration = Duration::from_millis(300);

/// One file of settings, a JSON object.
pub struct Store {
    pub path: fn() -> PathBuf,
    /// what the file says now, as its reader takes it (the defaults, or the safe side, when there is nothing to read)
    pub read: fn(&Path) -> Value,
    pub write: fn(&Path, &str) -> std::io::Result<()>,
    /// what is made from the file, after each write
    pub after: Option<fn()>,
}

/// What waits to be written, by file.
static PENDING: Mutex<Vec<(PathBuf, &'static Store, Map<String, Value>)>> = Mutex::new(Vec::new());

thread_local! {
    static TIMER: RefCell<Option<glib::SourceId>> = const { RefCell::new(None) };
}

impl Store {
    /// The settings as they are for the person: the file's, and over them what waits to be written.
    pub fn now(&self) -> Value {
        self.now_at(&(self.path)())
    }

    fn now_at(&self, path: &Path) -> Value {
        // (what waits first: written in between, it is in the file too)
        let waiting = pending(path);
        let mut v = (self.read)(path);
        for (k, x) in waiting {
            v[k] = x;
        }
        v
    }

    /// A step of a slider.
    pub fn later(&'static self, changes: Map<String, Value>) {
        if changes.is_empty() {
            return;
        }
        self.hold((self.path)(), changes);
        let t = glib::timeout_add_local_once(REST, || {
            TIMER.with(|t| t.borrow_mut().take());
            settle();
        });
        if let Some(old) = TIMER.with(|x| x.borrow_mut().replace(t)) {
            old.remove();
        }
    }

    fn hold(&'static self, path: PathBuf, changes: Map<String, Value>) {
        let mut all = PENDING.lock().unwrap_or_else(|p| p.into_inner());
        match all.iter_mut().find(|(p, _, _)| *p == path) {
            Some((_, _, m)) => m.extend(changes),
            None => all.push((path, self, changes)),
        }
    }

    /// Any other change: on the disk when this returns.
    pub fn set(&self, changes: Map<String, Value>) -> std::io::Result<()> {
        self.write_at(&(self.path)(), changes)
    }

    /// Writes `changes` and what waits for this file, over what the file says by now (another process may have changed the
    /// other settings).
    pub(crate) fn write_at(&self, path: &Path, changes: Map<String, Value>) -> std::io::Result<()> {
        let _lock = kalango_files::lock(path)?;
        let mut all = pending(path);
        all.extend(changes);
        if all.is_empty() {
            return Ok(());
        }
        let mut v = (self.read)(path);
        for (k, x) in &all {
            v[k] = x.clone();
        }
        let done = (self.write)(path, &serde_json::to_string_pretty(&v)?);
        // (a step made meanwhile waits for its own write)
        let mut waiting = PENDING.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((_, _, m)) = waiting.iter_mut().find(|(p, _, _)| p == path) {
            m.retain(|k, x| all.get(k) != Some(x));
        }
        waiting.retain(|(_, _, m)| !m.is_empty());
        drop(waiting);
        done?;
        if let Some(f) = self.after {
            f();
        }
        Ok(())
    }
}

fn pending(path: &Path) -> Map<String, Value> {
    let all = PENDING.lock().unwrap_or_else(|p| p.into_inner());
    all.iter().find(|(p, _, _)| p == path).map(|(_, _, m)| m.clone()).unwrap_or_default()
}

/// The settings of `to` that are not as in `from`.
pub fn changed(from: &impl serde::Serialize, to: &impl serde::Serialize) -> Map<String, Value> {
    let object = |v: serde_json::Result<Value>| match v {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    };
    let from = object(serde_json::to_value(from));
    object(serde_json::to_value(to)).into_iter().filter(|(k, v)| from.get(k) != Some(v)).collect()
}

/// Writes what waits, in a thread.
pub fn settle() {
    if !PENDING.lock().unwrap_or_else(|p| p.into_inner()).is_empty() {
        std::thread::spawn(settle_now);
    }
}

/// Writes what waits before it returns: when the shell ends.
pub fn settle_now() {
    let all: Vec<_> =
        PENDING.lock().unwrap_or_else(|p| p.into_inner()).iter().map(|(p, s, _)| (p.clone(), *s)).collect();
    for (path, store) in all {
        if let Err(e) = store.write_at(&path, Map::new()) {
            eprintln!("kalango-shell: {}: {e}", path.display());
        }
    }
}

/// For the slider whose steps go to [`Store::later`]: let go of, or its page closed, what waits is written without waiting
/// for the rest.
pub fn slider(s: &gtk::Scale) {
    let c = gtk::EventControllerLegacy::new();
    c.set_propagation_phase(gtk::PropagationPhase::Capture);
    c.connect_event(|_, e| {
        if matches!(e.event_type(), gdk::EventType::ButtonRelease | gdk::EventType::TouchEnd | gdk::EventType::TouchCancel) {
            settle();
        }
        glib::Propagation::Proceed
    });
    s.add_controller(c);
    s.connect_unmap(|_| settle());
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static WRITES: AtomicUsize = AtomicUsize::new(0);
    const COUNTED: Store = Store {
        path: || unreachable!("each test names its file"),
        read: |p| kalango_files::read_json(p).ok().flatten().unwrap_or_else(|| json!({})),
        write: |p, t| {
            WRITES.fetch_add(1, Ordering::SeqCst);
            kalango_files::replace_read(p, t)
        },
        after: None,
    };

    static TEST: Store = COUNTED;

    fn one(k: &str, v: Value) -> Map<String, Value> {
        Map::from_iter([(k.to_string(), v)])
    }

    fn file(p: &Path) -> Value {
        kalango_files::read_json(p).unwrap().unwrap_or(Value::Null)
    }

    #[test]
    fn a_drag_is_seen_at_once_and_written_once() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("a.json");
        TEST.write_at(&f, one("outro", json!(1))).unwrap();
        let before = WRITES.load(Ordering::SeqCst);
        for n in 0..50 {
            TEST.hold(f.clone(), one("volume", json!(n)));
            assert_eq!(TEST.now_at(&f), json!({"outro": 1, "volume": n}));
        }
        assert_eq!((WRITES.load(Ordering::SeqCst), file(&f)), (before, json!({"outro": 1})), "nothing at each step");
        // (another process changed another setting meanwhile)
        std::fs::write(&f, r#"{"outro": 2}"#).unwrap();
        settle_now();
        assert_eq!((WRITES.load(Ordering::SeqCst), file(&f)), (before + 1, json!({"outro": 2, "volume": 49})));
        assert!(pending(&f).is_empty());
        // a change of the same setting by other means is the last word, and takes what waits with it
        TEST.hold(f.clone(), one("volume", json!(7)));
        TEST.hold(f.clone(), one("fonte", json!(12)));
        TEST.write_at(&f, one("volume", json!(8))).unwrap();
        assert_eq!((file(&f), pending(&f).is_empty()), (json!({"outro": 2, "volume": 8, "fonte": 12}), true));
    }

    /// A real slider: its steps write nothing; at rest, and when its page closes, one write.
    #[test]
    fn kept_gtk_a_slider_is_written_at_rest_and_when_its_page_closes() {
        if std::env::var_os("KALANGO_TESTE_GTK").is_none() || gtk::init().is_err() {
            eprintln!("(sem KALANGO_TESTE_GTK e uma tela: pulado)");
            return;
        }
        static SLIDER: Store = Store { path: || std::env::temp_dir().join(format!("kalango-kept-{}.json", std::process::id())), ..COUNTED };
        let f = (SLIDER.path)();
        let run = |ms: u64| {
            let end = std::time::Instant::now() + Duration::from_millis(ms);
            while std::time::Instant::now() < end {
                glib::MainContext::default().iteration(false);
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        let s = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
        s.connect_value_changed(|s| SLIDER.later(one("v", json!(s.value()))));
        slider(&s);
        let w = gtk::Window::new();
        w.set_child(Some(&s));
        w.present();
        run(300);
        let start = WRITES.load(Ordering::SeqCst);
        for n in 1..=30 {
            s.set_value(f64::from(n));
            run(10);
        }
        assert!(!f.exists(), "no write while it moves");
        run(600);
        assert_eq!((WRITES.load(Ordering::SeqCst) - start, file(&f)), (1, json!({"v": 30.0})));
        s.set_value(40.0);
        w.set_child(gtk::Widget::NONE);
        run(150);
        assert_eq!(file(&f), json!({"v": 40.0}), "the page closed before the slider rested");
        let _ = std::fs::remove_file(&f);
        let _ = std::fs::remove_file(f.with_extension("json.lock"));
    }
}
