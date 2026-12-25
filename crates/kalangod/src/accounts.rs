//! What kalangod keeps of an account, and the only place that forgets it: the guest's uid is always the same, so whatever
//! stays here of one guest is the next one's.
//!
//! Something new kept by uid, on the disk or in memory, is forgotten in `forget`. A new field of `State` does not compile
//! until it is there; a new `static` or a new name in the state folder fails the test below until it is listed.

use crate::peer::Peer;
use crate::server::State;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// What kalangod is doing now for each account (requests, and the work that goes on after the answer), and the connections
/// it answers. Under one lock: a request either began before its connection was ended, and is waited for, or never begins.
#[derive(Default)]
struct Now {
    working: HashMap<u32, usize>,
    open: HashMap<u64, (u32, Arc<UnixStream>)>,
    last: u64,
}

static NOW: Mutex<Option<Now>> = Mutex::new(None);
static DONE: Condvar = Condvar::new();

fn now() -> MutexGuard<'static, Option<Now>> {
    NOW.lock().unwrap_or_else(|e| e.into_inner())
}
/// How long what an account asked for may take to end once nobody is waiting for it.
const FINISH: Duration = Duration::from_secs(20);

pub struct Working(u32);

impl Working {
    pub fn begin(uid: u32) -> Working {
        *now().get_or_insert_with(Now::default).working.entry(uid).or_default() += 1;
        Working(uid)
    }
}

impl Drop for Working {
    fn drop(&mut self) {
        let mut g = now();
        if let Some(m) = g.as_mut().map(|n| &mut n.working) {
            if let Some(n) = m.get_mut(&self.0) {
                *n -= 1;
                if *n == 0 {
                    m.remove(&self.0);
                }
            }
        }
        DONE.notify_all();
    }
}

/// A connection somebody opened, theirs until it is dropped. Whoever holds the other end speaks as the account that opened
/// it, also a program of another account it was handed to: so it does not outlive the account's session.
pub struct Connection {
    id: u64,
    uid: u32,
    pub stream: Arc<UnixStream>,
}

impl Connection {
    pub fn opened(stream: UnixStream, uid: u32) -> Connection {
        let stream = Arc::new(stream);
        let mut g = now();
        let n = g.get_or_insert_with(Now::default);
        n.last += 1;
        n.open.insert(n.last, (uid, stream.clone()));
        Connection { id: n.last, uid, stream }
    }

    /// A request that came through it begins; none does once the connection was ended, also one that had already arrived.
    pub fn begin(&self) -> Option<Working> {
        let mut g = now();
        let n = g.as_mut().filter(|n| n.open.contains_key(&self.id))?;
        *n.working.entry(self.uid).or_default() += 1;
        Some(Working(self.uid))
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        if let Some(n) = now().as_mut() {
            n.open.remove(&self.id);
        }
    }
}

/// Ends every connection the account opened.
fn hang_up(uid: u32) {
    if let Some(n) = now().as_mut() {
        n.open.retain(|_, (of, stream)| {
            if *of == uid {
                let _ = stream.shutdown(Shutdown::Both);
            }
            *of != uid
        });
    }
}

/// Ends the account's connections, also the ones that were made and not yet accepted: they are accepted in order, so once
/// one made now is answered, all that came before are known.
fn end_connections(uid: u32, socket: &Path) -> Result<(), String> {
    hang_up(uid);
    let answered = || -> std::io::Result<()> {
        let mut s = match UnixStream::connect(socket) {
            // (nobody listens there: nothing waits to be accepted)
            Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused) => return Ok(()),
            s => s?,
        };
        s.set_read_timeout(Some(FINISH))?;
        s.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":0,\"method\":\"ping\"}\n")?;
        match BufReader::new(s).read_line(&mut String::new())? {
            0 => Err(std::io::ErrorKind::UnexpectedEof.into()),
            _ => Ok(()),
        }
    };
    let r = answered().map_err(|e| format!("{}: {e}", socket.display()));
    hang_up(uid);
    r
}

/// Waits until nothing is being done for the account: what still ran would write its results after they were forgotten.
/// `unask` takes away, now and then, a question asked meanwhile: nobody is there to answer it.
fn finished(uid: u32, limit: Duration, unask: impl Fn()) -> bool {
    const LOOK: Duration = Duration::from_millis(250);
    let end = Instant::now() + limit;
    let mut g = now();
    while g.as_ref().is_some_and(|n| n.working.contains_key(&uid)) {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        let (woken, waited) = DONE.wait_timeout(g, left.min(LOOK)).unwrap_or_else(|e| e.into_inner());
        g = woken;
        if waited.timed_out() {
            drop(g);
            unask();
            g = now();
        }
    }
    true
}

/// Removes a file or a folder of kalangod's own (what is not there is not an error).
pub fn remove(p: &Path) -> Result<(), String> {
    let r = match p.symlink_metadata() {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(p),
        Ok(_) => std::fs::remove_file(p),
        Err(e) => Err(e),
    };
    match r {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("{}: {e}", p.display())),
        _ => Ok(()),
    }
}

/// Removes what has such a name in a folder of kalangod's own.
pub fn remove_named(dir: &Path, theirs: impl Fn(&str) -> bool) -> Result<(), String> {
    let list = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        l => l.map_err(|e| format!("{}: {e}", dir.display()))?,
    };
    for e in list {
        let e = e.map_err(|e| format!("{}: {e}", dir.display()))?;
        if e.file_name().to_str().is_some_and(&theirs) {
            remove(&e.path())?;
        }
    }
    Ok(())
}

/// The account starts again from nothing. Everything is tried; what could not be forgotten is an error, and then the next
/// guest does not get in.
pub fn forget(st: &State, uid: u32, asked_by: &Peer) -> Result<(), String> {
    let State { cfg, timeline, approvals, folders, caches, remote_control, screen, d1_marks, later } = st;
    // nothing more is asked in its name, and what is waiting or running for it ends first
    let hung_up = end_connections(uid, &cfg.socket);
    later.forget_account(uid);
    let _ = approvals.forget_account(uid);
    screen.forget_account(uid, remote_control);
    crate::tools::craft::stop_account(uid);
    let ended = if finished(uid, FINISH, || {
        later.forget_account(uid);
        let _ = approvals.forget_account(uid);
    }) { Ok(()) } else { Err(kalango_i18n::tr("the system service is still finishing something the guest asked for").to_string()) };

    // in memory (what was still running may have left one more question)
    later.forget_account(uid);
    screen.forget_account(uid, remote_control);
    remote_control.forget_account(uid);
    d1_marks.forget_account(uid);
    crate::startup::forget_account(uid);
    crate::tools::live_browser::forget_account(uid);
    crate::tools::plataforma::forget_account(uid);
    crate::tools::maquinas::forget_account(uid);
    crate::tools::suporte_remoto::forget_account(uid);
    crate::tools::gatilho_internet::forget_account(uid);
    // on the disk (and what is in memory of the same)
    let wrong: Vec<String> = [
        hung_up,
        ended,
        approvals.forget_account(uid),
        folders.forget_account(uid),
        caches.forget_account(uid),
        crate::redes::forget_account(&cfg.state_dir, uid),
        remove(&crate::tools::arquivos::copies_of(&cfg.state_dir, uid)),
        crate::tools::tela::forget_account(&cfg.state_dir, uid),
        crate::tools::craft::forget_account(cfg, uid),
        crate::tools::importar::forget_account(uid),
        // the records stay, for root: from this one back they are nobody's (`timeline::disown`)
        timeline.append_checked(crate::timeline::Entry {
            id: 0, time: 0, caller: asked_by.exe.clone(), uid: 0, pid: asked_by.pid, tool: crate::timeline::STARTS_AGAIN.into(), level: "auditoria".into(),
            args: serde_json::json!({"uid": uid}), status: "ok".into(), summary: kalango_i18n::tr("the guest left, and nothing of it stays").into(),
            inverse: None, restore_point: None, miniatura: None, startup: None, d1: None,
        }).map(drop).map_err(|e| e.to_string()),
    ].into_iter().filter_map(Result::err).collect();
    if wrong.is_empty() { Ok(()) } else { Err(wrong.join("; ")) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;

    /// Every `static` that holds something, and every name used in the state folder: forgotten by `forget`, or why not.
    const HELD: &[(&str, &str)] = &[
        ("accounts.rs NOW", "`forget` ends the connections and waits for the rest"),
        ("approval.rs ENGINE", "one request's, of the thread that answers it"),
        ("approval.rs FROM_OUTSIDE", "one request's"),
        ("approval.rs ASKER", "one request's"),
        ("apt.rs ONE_AT_A_TIME", "a lock"),
        ("apt.rs FOUND_OUT", "the packages of the machine that take files of others: nobody's"),
        ("apt.rs format!(\"{FOUND_OUT}.novo\"", "the same, while it is written"),
        ("guard.rs ESTADO", "the guard's own state"),
        ("peer.rs SPAWN_LOCK", "a lock"),
        ("policy.rs BASE", "a folder of the system"),
        ("redes.rs TESTE", "the tests'"),
        ("sandbox.rs ROOTS", "folders of the system"),
        ("startup.rs MODES", "forgotten"),
        ("startup.rs PROCESS_PATHS", "forgotten"),
        ("startup.rs SHELL_PATHS", "forgotten"),
        ("startup.rs RESOLVED", "forgotten"),
        ("startup.rs CARVED", "forgotten"),
        ("sweep.rs MEANWHILE", "the tests'"),
        ("tools/craft.rs ANDAMENTO", "empties itself; `stop_account` ends it"),
        ("tools/craft.rs ESTADO", "a lock"),
        ("tools/craft.rs SESSOES", "forgotten (a count of closings stays)"),
        ("tools/gatilho_internet.rs APPROVED_RISES", "forgotten"),
        ("tools/gatilho_internet.rs EXPECTED", "forgotten"),
        ("tools/gatilho_internet.rs PREAPPROVED", "forgotten"),
        ("tools/gatilho_internet.rs STAND_IN", "the tests'"),
        ("tools/live_browser.rs S", "forgotten"),
        ("tools/maquinas.rs OWN_SOCKET", "kalangod's own"),
        ("tools/maquinas.rs TEST_SESSION", "kalangod's own"),
        ("tools/maquinas.rs PROOFS", "forgotten"),
        ("tools/plataforma.rs SHOWN", "forgotten"),
        ("tools/plataforma.rs DRAFTS", "forgotten"),
        ("tools/suporte_remoto.rs LIMITER", "forgotten"),
        ("tools/suporte_remoto.rs BUSY", "empties itself"),
        // the state folder
        ("allowlist.rs \"pastas-de-projeto.json\"", "forgotten"),
        ("allowlist.rs \"caches-dos-agentes.json\"", "forgotten"),
        ("approval.rs \"aprovacoes-sempre.json\"", "forgotten, with the one beside it (REFUSING_FILE)"),
        ("redes.rs \"redes-sem-agentes.json\"", "forgotten"),
        ("restore.rs \"pontos\"", "the computer's, not an account's"),
        ("restore.rs \"restaurando\"", "the computer's"),
        ("restore.rs UNDER_WAY", "the computer's; for as long as it takes"),
        ("tools/arquivos.rs \"copias\"", "forgotten"),
        ("tools/craft.rs \"craft\"", "forgotten"),
        ("tools/craft.rs \"craft/baixando\"", "forgotten"),
        ("tools/craft.rs \"craft/repo\"", "its references are forgotten"),
        ("tools/tela.rs \"tela\"", "forgotten"),
    ];

    fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            if e.path().is_dir() { sources(&e.path(), out) } else if e.path().extension().is_some_and(|x| x == "rs") { out.push(e.path()) }
        }
    }

    /// (By reading the source: it sees a `static` that can change and what follows `state_dir.join(`. It does not see a
    /// file made some other way, nor a new map inside something already listed.)
    #[test]
    fn whatever_keeps_something_says_whether_it_forgets_an_account() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        sources(&src, &mut files);
        let mut found = std::collections::BTreeSet::new();
        for f in files {
            let name = f.strip_prefix(&src).unwrap().display().to_string();
            let mut in_tests = false;
            let text = std::fs::read_to_string(&f).unwrap();
            let lines: Vec<&str> = text.lines().collect();
            for (i, l) in lines.iter().enumerate() {
                in_tests = in_tests && *l != "}" || i > 0 && lines[i - 1] == "#[cfg(test)]" && l.starts_with("mod ") && l.ends_with('{');
                if in_tests || l.trim_start().starts_with("//") {
                    continue;
                }
                if let Some((id, kind)) = l.split_once("static ").and_then(|(_, r)| r.split_once(": ")) {
                    let holds = ["Mutex<", "RwLock<", "OnceLock<", "LazyLock<", "RefCell<", "Cell<", "Kept<"].iter().any(|k| kind.contains(k));
                    if holds && id.chars().all(|c| c.is_ascii_uppercase() || c == '_') {
                        found.insert(format!("{name} {id}"));
                    }
                }
                for after in l.split("state_dir.join(").skip(1) {
                    found.insert(format!("{name} {}", after.split(')').next().unwrap()));
                }
            }
        }
        let listed: std::collections::BTreeSet<String> = HELD.iter().map(|(n, _)| n.to_string()).collect();
        assert_eq!(listed.len(), HELD.len());
        assert_eq!(found.difference(&listed).collect::<Vec<_>>(), Vec::<&String>::new(), "kept, and not said whether `forget` takes it");
        assert_eq!(listed.difference(&found).collect::<Vec<_>>(), Vec::<&String>::new(), "listed, and no longer there");
    }

    fn state(d: &Path) -> State {
        let mut cfg = crate::policy::Config::system_default();
        cfg.state_dir = d.join("estado");
        cfg.socket = d.join("s");
        cfg.callers = vec![crate::policy::CallerRule { name: "t".into(), uid: None, exe_prefix: None, cgroup_prefix: None, max_level: crate::policy::Level::Total, allowed_paths: vec![] }];
        std::fs::create_dir_all(&cfg.state_dir).unwrap();
        State {
            timeline: std::sync::Arc::new(crate::timeline::Timeline::open(&cfg.state_dir).unwrap()),
            approvals: crate::approval::Approvals::open(&cfg.state_dir),
            folders: crate::allowlist::Store::open(&cfg.state_dir),
            caches: crate::allowlist::CacheIndex::open(&cfg.state_dir),
            remote_control: crate::remote_control::RemoteControl::new(d.join("rc"), vec![]),
            screen: Default::default(),
            d1_marks: Default::default(),
            later: Default::default(),
            cfg,
        }
    }

    fn peer(uid: u32) -> Peer {
        Peer { pid: 1, uid, gid: uid, exe: "/x".into(), cgroup: String::new(), home: "/h".into(), passwd_home: "/h".into(), user: "x".into(), has_tty: false }
    }

    /// Two accounts with something of each kind: after one is forgotten nothing in the state folder names it, and what the
    /// other had is as it was.
    #[test]
    fn one_account_is_forgotten_and_the_other_keeps_everything() {
        // (uids no other test uses: part of this is the whole process's)
        let (guest, person) = (4_100_997, 4_101_000);
        let d = tempfile::tempdir().unwrap();
        let st = state(d.path());
        let dir = st.cfg.state_dir.clone();
        let write = |p: String| {
            std::fs::create_dir_all(dir.join(&p).parent().unwrap()).unwrap();
            std::fs::write(dir.join(p), "{}").unwrap();
        };
        for u in [guest, person] {
            crate::redes::definir(&dir, u, "Casa", false).unwrap();
            st.folders.add(u, format!("/h{u}/projeto").into(), (1, 1), "teste");
            st.caches.touch(u, Path::new("/h"), "escopo", &[]);
            for p in ["copias/{}/1-2", "tela/{}-17.png", "craft/{}.json", "craft/{}-verificados.json", "craft/{}.tmp1-2", "craft/{}-verificados.tmp1-2", "craft/baixando/{}/app"] {
                write(p.replace("{}", &u.to_string()));
            }
            for _ in 0..9 {
                st.d1_marks.person_denied(u);
            }
            st.screen.set_locked(u, true);
            st.screen.mark_injected(u);
            st.screen.set_look(u, Default::default());
        }
        forget(&st, guest, &peer(0)).unwrap();
        // on the disk
        fn all(p: &Path, out: &mut String) {
            for e in std::fs::read_dir(p).unwrap().flatten() {
                out.push_str(&format!("{}\n", e.path().display()));
                if e.path().is_dir() { all(&e.path(), out) } else if e.file_name() != "linha-do-tempo.jsonl" { out.push_str(&std::fs::read_to_string(e.path()).unwrap()) }
            }
        }
        let mut now = String::new();
        all(&dir, &mut now);
        assert!(!now.contains(&guest.to_string()), "{now}");
        assert_eq!(crate::redes::lista(&dir, person).unwrap(), ["Casa"]);
        for p in ["copias/{}/1-2", "tela/{}-17.png", "craft/{}.json", "craft/{}-verificados.json", "craft/baixando/{}/app"] {
            assert!(dir.join(p.replace("{}", &person.to_string())).exists(), "{p}");
        }
        // in memory
        assert_eq!((st.folders.list(guest).len(), st.folders.list(person).len(), st.caches.entries().len()), (0, 1, 1));
        assert_eq!((st.d1_marks.refusing(guest), st.d1_marks.refusing(person)), (false, true));
        assert_eq!((st.screen.is_locked(guest), st.screen.is_locked(person)), (false, true));
        assert_eq!((st.screen.injected_recently(guest), st.screen.injected_recently(person)), (false, true));
        assert_eq!((st.screen.look(guest).is_some(), st.screen.look(person).is_some()), (false, true));
        assert_eq!(st.timeline.all().last().unwrap().args, json!({"uid": guest}));
    }

    #[test]
    fn what_cannot_be_forgotten_is_an_error() {
        let d = tempfile::tempdir().unwrap();
        let st = state(d.path());
        // a list that cannot be read may hold its networks
        std::fs::write(st.cfg.state_dir.join("redes-sem-agentes.json"), "{").unwrap();
        assert!(forget(&st, 4_102_000, &peer(0)).unwrap_err().contains("redes-sem-agentes.json"));
    }

    /// A question asked right after the account's questions were taken away is taken away too, and does not hold the
    /// end of the session until it runs out.
    #[test]
    fn a_question_asked_while_the_account_leaves_does_not_hold_it() {
        let uid = 4_000_071;
        let question = Mutex::new(Some(Working::begin(uid)));
        let began = Instant::now();
        assert!(finished(uid, Duration::from_secs(20), || drop(question.lock().unwrap().take())));
        assert!(began.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn what_is_still_running_for_the_account_is_waited_for() {
        let uid = 4_103_000;
        let w = Working::begin(uid);
        assert!(finished(uid + 1, Duration::ZERO, || {}) && !finished(uid, Duration::from_millis(30), || {}));
        let t = std::thread::spawn(move || finished(uid, Duration::from_secs(20), || {}));
        std::thread::sleep(Duration::from_millis(50));
        drop(w);
        assert!(t.join().unwrap());
    }

    /// A request that always leaves a record in the timeline.
    const RECORDED: &[u8] = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"kalango/controle_remoto\",\"params\":{\"acao\":\"teste\"}}\n";

    fn requests(st: &State) -> usize {
        st.timeline.all().iter().filter(|e| e.tool == "controle_remoto.teste").count()
    }

    /// The length of the next answer (0: the connection is over).
    fn answer(s: &UnixStream) -> usize {
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        BufReader::new(s).read_line(&mut String::new()).unwrap()
    }

    fn open_of(uid: u32) -> usize {
        now().as_ref().unwrap().open.values().filter(|(u, _)| *u == uid).count()
    }

    #[test]
    fn a_connection_handed_to_another_program_ends_with_the_account() {
        let (guest, person) = (4_104_000, 4_104_001);
        let d = tempfile::tempdir().unwrap();
        let st = Arc::new(state(d.path()));
        let connect = |uid| {
            let (theirs, ours) = UnixStream::pair().unwrap();
            let (st, c) = (st.clone(), Connection::opened(ours, uid));
            let kept = Arc::downgrade(&c.stream);
            (theirs, kept, std::thread::spawn(move || crate::server::handle(st, c)))
        };
        let (a, kept_a, ta) = connect(guest);
        let (b, kept_b, tb) = connect(person);
        for mut s in [&a, &b] {
            s.write_all(RECORDED).unwrap();
            assert!(answer(s) > 0);
        }
        assert_eq!(requests(&st), 2);
        // (the descriptor another program holds: the same connection)
        let handed = a.try_clone().unwrap();
        drop(a);
        forget(&st, guest, &peer(0)).unwrap();
        assert_eq!(answer(&handed), 0);
        assert!((&handed).write_all(RECORDED).is_err());
        let _ = ta.join().unwrap();
        // the other account's goes on, and an ended one is not kept
        (&b).write_all(RECORDED).unwrap();
        assert!(answer(&b) > 0);
        assert_eq!((requests(&st), open_of(guest), open_of(person), kept_a.strong_count()), (3, 0, 1, 0));
        drop(b);
        let _ = tb.join().unwrap();
        assert_eq!((open_of(person), kept_b.strong_count()), (0, 0));
    }

    /// What had arrived when the connection was ended is not done: the kernel still delivers it.
    #[test]
    fn a_request_that_had_already_arrived_does_not_begin_after_the_end() {
        let uid = 4_105_000;
        let d = tempfile::tempdir().unwrap();
        let st = Arc::new(state(d.path()));
        for ended in [false, true] {
            let (theirs, ours) = UnixStream::pair().unwrap();
            let c = Connection::opened(ours, uid);
            (&theirs).write_all(RECORDED).unwrap();
            if ended {
                hang_up(uid);
                assert!(c.begin().is_none() && finished(uid, Duration::ZERO, || {}));
            } else {
                theirs.shutdown(Shutdown::Write).unwrap();
            }
            let _ = crate::server::handle(st.clone(), c);
            assert_eq!(requests(&st), 1, "{ended}");
        }
    }

    /// Made before the account was forgotten, accepted after `forget` began: it is found too.
    #[test]
    fn a_connection_not_yet_accepted_is_ended_too() {
        let uid = 4_106_000;
        let d = tempfile::tempdir().unwrap();
        let st = Arc::new(state(d.path()));
        let listener = std::os::unix::net::UnixListener::bind(&st.cfg.socket).unwrap();
        let waiting = UnixStream::connect(&st.cfg.socket).unwrap();
        let s2 = st.clone();
        let t = std::thread::spawn(move || forget(&s2, uid, &peer(0)));
        std::thread::sleep(Duration::from_millis(100));
        assert!(!t.is_finished());
        // (the first is the guest's, the ones after it root's)
        let first = std::sync::atomic::AtomicBool::new(true);
        let s3 = st.clone();
        std::thread::spawn(move || crate::server::accept(&s3, &listener, |_| Ok(if first.swap(false, std::sync::atomic::Ordering::SeqCst) { uid } else { 0 })));
        t.join().unwrap().unwrap();
        assert_eq!(answer(&waiting), 0);
        assert!((&waiting).write_all(RECORDED).is_err());
        assert_eq!((open_of(uid), requests(&st)), (0, 0));
    }
}
