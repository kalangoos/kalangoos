//! The settings a slider changes. At each step of the drag only what is in memory changes ([`Store::later`]; every reader in the
//! shell sees it at once). It goes to the disk when the slider rests (300 ms), is let go of, or its page closes ([`slider`]),
//! and when the shell ends ([`settle_now`]), in a thread of its own: the screen does not wait for the disk.

use gtk::prelude::*;
use gtk::{gdk, glib};
use serde_json::{Map, Value};
use kalango_i18n::tr;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::io::ErrorKind;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Mutex, OnceLock};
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

    /// Any other change: on the disk when this returns. While another program has the file it waits as a slider's step does
    /// (every reader sees it), and is written in a thread.
    pub fn set(&'static self, changes: Map<String, Value>) -> std::io::Result<()> {
        self.set_at(&(self.path)(), changes)
    }

    fn set_at(&'static self, path: &Path, changes: Map<String, Value>) -> std::io::Result<()> {
        if let Some(_lock) = kalango_files::try_lock(path)? {
            return self.write_at(path, changes);
        }
        if !changes.is_empty() {
            self.hold(path.to_path_buf(), changes);
            settle();
        }
        Ok(())
    }

    /// Writes `changes` and what waits for this file, over what the file says by now (another process may have changed the
    /// other settings).
    pub(crate) fn write_at(&self, path: &Path, changes: Map<String, Value>) -> std::io::Result<()> {
        let _lock = kalango_files::lock(path)?;
        let waited = pending(path);
        let mut all = waited.clone();
        all.extend(changes);
        if all.is_empty() {
            return Ok(());
        }
        let mut v = (self.read)(path);
        for (k, x) in &all {
            v[k] = x.clone();
        }
        let done = (self.write)(path, &serde_json::to_string_pretty(&v)?);
        // (what waited is in the file, or gave way to `changes`; a step made meanwhile waits for its own write)
        let mut waiting = PENDING.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((_, _, m)) = waiting.iter_mut().find(|(p, _, _)| p == path) {
            m.retain(|k, x| waited.get(k) != Some(x));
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
        // (what could not be written still waits, for the next change or the end of the shell)
        told(&path, store.write_at(&path, Map::new()), true);
    }
    changes_done();
}

/// Waits for the changes of [`change`] that wait for another program: each is made, or gives up by itself.
pub(crate) fn changes_done() {
    while WAITING.load(Ordering::SeqCst) > 0 {
        std::thread::sleep(Duration::from_millis(10));
    }
}

type Change = Box<dyn FnOnce() + Send>;

/// How many changes wait in [`changes`]' thread.
static WAITING: AtomicUsize = AtomicUsize::new(0);

/// The thread of the changes that wait for another program, one after the other, in the order they were made.
fn changes() -> &'static mpsc::Sender<Change> {
    static TX: OnceLock<mpsc::Sender<Change>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Change>();
        std::thread::spawn(move || {
            for c in rx {
                c();
                WAITING.fetch_sub(1, Ordering::SeqCst);
            }
        });
        tx
    })
}

/// Changes a file that `f` reads, changes and writes back, with its lock. The screen never waits for another program that has
/// the file: the change is made in a thread then, after up to 2 s. One that cannot be made is not made by half, and she is
/// told.
pub fn change(path: PathBuf, f: impl FnOnce() -> std::io::Result<()> + Send + 'static) {
    change_as(path, true, f);
}

/// The same for what the shell notes by itself (the spaces used, the notifications that came): a failure goes to the log only.
pub fn note(path: PathBuf, f: impl FnOnce() -> std::io::Result<()> + Send + 'static) {
    change_as(path, false, f);
}

fn change_as(path: PathBuf, hers: bool, f: impl FnOnce() -> std::io::Result<()> + Send + 'static) {
    // (after the ones that wait: an older change must not come over this one)
    if WAITING.load(Ordering::SeqCst) == 0 {
        match kalango_files::try_lock(&path) {
            Ok(Some(_lock)) => return told(&path, f(), hers),
            Ok(None) => {}
            Err(e) => return told(&path, Err(e), hers),
        }
    }
    WAITING.fetch_add(1, Ordering::SeqCst);
    let _ = changes().send(Box::new(move || {
        let done = kalango_files::lock(&path).and_then(|_lock| f());
        told(&path, done, hers);
    }));
}

fn told(path: &Path, done: std::io::Result<()>, hers: bool) {
    let Err(e) = done else { return };
    eprintln!("kalango-shell: {}: {e}", path.display());
    if !hers {
        return;
    }
    let why = if e.kind() == ErrorKind::TimedOut { tr("another program is using the file").to_string() } else { e.to_string() };
    glib::idle_add_once(move || {
        if let Some(s) = crate::shell_atual() {
            s.notificacoes().notify_local(tr("Settings"), tr("The choice could not be saved."), &why);
        }
    });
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

    /// (what waits, and `settle_now`, are of the whole process: these tests run one at a time)
    static ALONE: Mutex<()> = Mutex::new(());

    #[test]
    fn a_drag_is_seen_at_once_and_written_once() {
        let _alone = ALONE.lock().unwrap_or_else(|p| p.into_inner());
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

    /// Another program has the file: the screen goes on at once, the changes wait, in their order, and are all there when it lets
    /// go; while it does not, nothing is written without the lock.
    #[test]
    fn a_file_another_program_has_does_not_stop_the_screen() {
        let _alone = ALONE.lock().unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let (f, g) = (dir.path().join("a.json"), dir.path().join("b.json"));
        TEST.write_at(&f, one("outro", json!(1))).unwrap();
        let hold = |p: &Path, ms: u64| {
            let (tx, rx) = std::sync::mpsc::channel();
            let p = p.to_path_buf();
            let t = std::thread::spawn(move || {
                let _l = kalango_files::lock(&p).unwrap();
                tx.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(ms));
            });
            rx.recv().unwrap();
            t
        };
        let push = |g: &Path, n: i64| {
            let p = g.to_path_buf();
            change(g.to_path_buf(), move || {
                let mut v: Vec<i64> = std::fs::read(&p).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
                v.push(n);
                kalango_files::replace(&p, serde_json::to_string(&v).unwrap())
            });
        };
        let others = [hold(&f, 700), hold(&g, 700)];
        let t = std::time::Instant::now();
        TEST.set_at(&f, one("volume", json!(3))).unwrap();
        for n in 0..5 {
            push(&g, n);
        }
        assert!(t.elapsed() < Duration::from_millis(350), "{:?}", t.elapsed());
        assert_eq!(TEST.now_at(&f), json!({"outro": 1, "volume": 3}), "seen at once");
        assert_eq!((file(&f), g.exists()), (json!({"outro": 1}), false), "not over the other program");
        for o in others {
            o.join().unwrap();
        }
        settle_now();
        assert_eq!(file(&f), json!({"outro": 1, "volume": 3}));
        assert_eq!(std::fs::read_to_string(&g).unwrap(), "[0,1,2,3,4]");
        // one that never lets go: given up, and a change of the store still waits
        let other = hold(&f, 3500);
        TEST.set_at(&f, one("volume", json!(4))).unwrap();
        settle_now();
        assert_eq!((file(&f)["volume"].clone(), TEST.now_at(&f)["volume"].clone()), (json!(3), json!(4)));
        other.join().unwrap();
        settle_now();
        assert_eq!(file(&f)["volume"], 4);
    }

    /// A real slider: its steps write nothing; at rest, and when its page closes, one write.
    #[test]
    fn kept_gtk_a_slider_is_written_at_rest_and_when_its_page_closes() {
        if !crate::gtk_test::started() {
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
