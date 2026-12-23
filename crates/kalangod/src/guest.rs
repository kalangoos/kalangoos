//! The guest account ("convidado") starts from nothing each time. Its uid is always the same, so whatever one guest leaves
//! behind would belong to the next: programs still running (logind leaves them, KillUserProcesses is off), scheduled ones,
//! files in the shared folders (sweep.rs), what the system's services keep of it (guest_system.rs), and what kalangod
//! remembers of the account (accounts.rs).
//!
//! `kalangod convidado-limpar` runs as root in a service of its own (kalango-convidado-limpar.service), never inside the
//! session: ending the session would end the cleaning too. PAM starts it when a guest session closes, and again before one
//! opens: a session does not start on a home that could not be emptied.

use crate::guest_system as system;
use crate::sweep::{empty_home, sweep};
use crate::tools::exec;
use kalango_i18n::trf;
use nix::sys::signal::{kill, Signal};
use nix::unistd::{Pid, User};
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const NAME: &str = "convidado";
const HOME: &str = "/home/convidado";
/// Where any account can leave something.
const SHARED: [&str; 7] = ["/tmp", "/var/tmp", "/dev/shm", "/dev/mqueue", "/run/lock", "/var/crash", "/var/spool"];

/// The uid and gid of the guest's account, from what the system says of that name. One that is not as the image makes it is
/// an error: nothing is emptied on its behalf.
pub fn account(found: nix::Result<Option<User>>) -> Result<Option<(u32, u32)>, String> {
    let Some(user) = found.map_err(|e| format!("{NAME}: {e}"))? else { return Ok(None) };
    let (uid, gid) = (user.uid.as_raw(), user.gid.as_raw());
    if uid == 0 || user.dir != Path::new(HOME) {
        return Err(format!("{NAME}: uid {uid}, {}", user.dir.display()));
    }
    Ok(Some((uid, gid)))
}

/// `forget`: tells the running kalangod that this account starts again. Everything is tried, whatever fails on the way: a
/// guest that cannot be cleaned completely does not leave more than it has to. Any failure is the whole's.
pub fn clean(forget: impl Fn(u32) -> Result<(), String>) -> Result<(), String> {
    let Some((uid, gid)) = account(User::from_name(NAME))? else { return Ok(()) };
    // (a session that is closing may still say it is open for a moment)
    let deadline = Instant::now() + Duration::from_secs(5);
    while open_session(uid) {
        if Instant::now() > deadline {
            return Err(kalango_i18n::tr("the guest has an open session").into());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let mut wrong: Vec<String> = Vec::new();
    let mut step = |r: Result<(), String>| wrong.extend(r.err());
    let swept = |d: &Path| sweep(d, uid).map_err(|e| format!("{}: {e}", d.display()));
    // what would start programs again goes first: the manager that outlives a session, and what is scheduled
    let _ = exec("loginctl", &["disable-linger", NAME]);
    step(swept(Path::new("/var/spool")));
    stop_units(uid);
    step(end_processes(uid));
    // (kalangod may still be doing something it had asked for, and that may start programs as the account: it ends, and
    // they are looked for again)
    step(forget(uid));
    step(end_processes(uid));
    step(unmount(uid));
    // (before the home: an attached image is known by whose the file is)
    step(system::detach_loops(&system::loops_of(Path::new("/sys/block"), uid, system::set_up_by)));
    step(empty_home(Path::new(HOME), uid, gid).map_err(|e| format!("{HOME}: {e}")));
    for d in SHARED {
        step(swept(Path::new(d)));
    }
    step(swept(&PathBuf::from(format!("/run/user/{uid}"))));
    step(end_ipc(uid));
    step(system::clear_keys(uid, gid));
    step(system::forget_connections());
    step(system::forget_account_service());
    step(system::forget_print_jobs());
    if wrong.is_empty() { Ok(()) } else { Err(wrong.join("; ")) }
}

/// Whether the account has a session somebody is in (one that only waits for its programs to end is "closing").
fn open_session(uid: u32) -> bool {
    let ids = exec("loginctl", &["show-user", NAME, "-p", "Sessions", "--value"]).unwrap_or_default();
    ids.split_whitespace().any(|id| {
        let about = exec("loginctl", &["show-session", id, "-p", "User", "-p", "State", "-p", "Class"]).unwrap_or_default();
        let has = |l: &str| about.lines().any(|x| x == l);
        has(&format!("User={uid}")) && !has("State=closing") && !about.lines().any(|x| x.starts_with("Class=manager"))
    })
}

/// The processes that are, or can become, this uid. (A zombie is already over: only its parent can take it away.)
fn processes(proc: &Path, uid: u32) -> Vec<i32> {
    std::fs::read_dir(proc).into_iter().flatten().flatten().filter_map(|e| {
        let pid: i32 = e.file_name().to_str()?.parse().ok()?;
        let status = std::fs::read_to_string(e.path().join("status")).ok()?;
        let field = |k: &str| status.lines().find_map(|l| l.strip_prefix(k)).unwrap_or_default().trim();
        let theirs = field("Uid:").split_whitespace().any(|u| u.parse() == Ok(uid));
        (theirs && !field("State:").starts_with(['Z', 'X'])).then_some(pid)
    }).collect()
}

fn stop_units(uid: u32) {
    let _ = exec("loginctl", &["terminate-user", &uid.to_string()]);
    // (the whole group at once, so that a program that keeps starting copies of itself does not get ahead)
    let _ = exec("systemctl", &["kill", "--signal=SIGKILL", &format!("user-{uid}.slice")]);
    let _ = exec("systemctl", &["stop", &format!("user@{uid}.service"), &format!("user-{uid}.slice")]);
}

fn end_processes(uid: u32) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut quiet = 0;
    loop {
        let left = processes(Path::new("/proc"), uid);
        quiet = if left.is_empty() { quiet + 1 } else { 0 };
        if quiet == 3 {
            return Ok(());
        }
        if Instant::now() > deadline {
            return Err(trf("programs of the guest are still running: {pids}", &[("pids", format!("{left:?}"))]));
        }
        for p in left {
            let _ = kill(Pid::from_raw(p), Signal::SIGKILL);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A name of `mountinfo`: any bytes a file name can have, with spaces and the like in octal.
fn unescaped(raw: &[u8]) -> PathBuf {
    let (mut out, mut i) = (Vec::with_capacity(raw.len()), 0);
    while i < raw.len() {
        let octal = raw.get(i + 1..i + 4).filter(|_| raw[i] == b'\\').and_then(|o| u8::from_str_radix(std::str::from_utf8(o).ok()?, 8).ok());
        out.push(octal.unwrap_or(raw[i]));
        i += if octal.is_some() { 4 } else { 1 };
    }
    PathBuf::from(OsString::from_vec(out))
}

/// The mount points of `mountinfo` that this account made or that are among its files, the innermost first. (Bytes, not
/// text: a name that is not UTF-8, which the guest can choose, must not hide the others.)
fn mounts(mountinfo: &[u8], uid: u32) -> Vec<PathBuf> {
    let near = [HOME.to_string(), format!("/run/media/{NAME}"), format!("/media/{NAME}"), format!("/run/user/{uid}")];
    let made = format!("user_id={uid}");
    let mut out: Vec<PathBuf> = mountinfo.split(|b| *b == b'\n').filter_map(|l| {
        let point = unescaped(l.split(|b| *b == b' ').nth(4)?);
        let rest = &l[l.windows(3).position(|w| w == b" - ")?..];
        let theirs = near.iter().any(|n| point.starts_with(n)) || rest.split(|b| b" ,".contains(b)).any(|o| o == made.as_bytes());
        theirs.then_some(point)
    }).collect();
    out.reverse();
    out
}

fn unmount(uid: u32) -> Result<(), String> {
    let now = || std::fs::read("/proc/self/mountinfo").map_err(|e| e.to_string());
    for m in mounts(&now()?, uid) {
        let _ = nix::mount::umount2(&m, nix::mount::MntFlags::MNT_DETACH | nix::mount::MntFlags::UMOUNT_NOFOLLOW);
    }
    match mounts(&now()?, uid).first() {
        Some(m) => Err(trf("{folder} is still mounted", &[("folder", m.display().to_string())])),
        None => Ok(()),
    }
}

/// The System V objects of `uid` in a table of /proc/sysvipc: their ids. (Columns by the names of the first line.)
fn ipc_of(table: &str, uid: u32) -> Vec<i32> {
    let mut lines = table.lines();
    let names: Vec<&str> = lines.next().unwrap_or_default().split_whitespace().collect();
    let at = |n: &str| names.iter().position(|x| *x == n);
    let (Some(id), Some(owner), Some(creator)) = (names.iter().position(|x| ["shmid", "semid", "msqid"].contains(x)), at("uid"), at("cuid")) else { return vec![] };
    lines.filter_map(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        let theirs = [owner, creator].iter().any(|i| f.get(*i).and_then(|v| v.parse().ok()) == Some(uid));
        if theirs { f.get(id)?.parse().ok() } else { None }
    }).collect()
}

fn end_ipc(uid: u32) -> Result<(), String> {
    let left = |kind: &str| ipc_of(&std::fs::read_to_string(format!("/proc/sysvipc/{kind}")).unwrap_or_default(), uid);
    // SAFETY: IPC_RMID takes no buffer; an id that is already gone only gives an error
    unsafe {
        for id in left("shm") {
            libc::shmctl(id, libc::IPC_RMID, std::ptr::null_mut());
        }
        for id in left("sem") {
            libc::semctl(id, 0, libc::IPC_RMID);
        }
        for id in left("msg") {
            libc::msgctl(id, libc::IPC_RMID, std::ptr::null_mut());
        }
    }
    match ["shm", "sem", "msg"].iter().any(|k| !left(k).is_empty()) {
        true => Err(kalango_i18n::tr("shared memory of the guest is still there").into()),
        false => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStrExt;

    #[test]
    fn any_of_the_four_uids_counts_and_a_zombie_does_not() {
        let d = tempfile::tempdir().unwrap();
        for (pid, state, uids) in [("10", "S (sleeping)", "997\t997\t997\t997"), ("11", "R (running)", "0\t0\t997\t0"), ("12", "Z (zombie)", "997\t997\t997\t997"),
            ("13", "S (sleeping)", "1000\t1000\t1000\t1000"), ("14", "S (sleeping)", "9970\t9970\t9970\t9970")] {
            std::fs::create_dir(d.path().join(pid)).unwrap();
            std::fs::write(d.path().join(pid).join("status"), format!("Name:\tx\nState:\t{state}\nUid:\t{uids}\n")).unwrap();
        }
        std::fs::create_dir(d.path().join("sys")).unwrap();
        let mut p = processes(d.path(), 997);
        p.sort();
        assert_eq!(p, [10, 11]);
    }

    #[test]
    fn mounts_among_their_files_or_made_by_them() {
        let info = "36 1 8:1 / / rw - ext4 /dev/sda1 rw\n\
            90 36 0:50 / /home/convidado/rede rw - fuse.sshfs x rw,user_id=997,group_id=997\n\
            91 90 0:51 / /home/convidado/rede/dentro\\040dele rw - tmpfs tmpfs rw\n\
            92 36 0:52 / /tmp/y rw - fuse.x x rw,user_id=997,group_id=997\n\
            93 36 0:53 / /home/convidados rw - fuse.x x rw,user_id=9970\n\
            94 36 0:54 / /run/user/1000/doc rw - fuse.portal portal rw,user_id=1000\n";
        assert_eq!(mounts(info.as_bytes(), 997), ["/tmp/y", "/home/convidado/rede/dentro dele", "/home/convidado/rede"].map(PathBuf::from));
        // a name that is not text, before another
        let info = b"92 36 0:52 / /tmp/\xff rw - fuse.x x rw,user_id=997\n93 36 0:53 / /tmp/a\\134b\\011c rw - fuse.x x rw,user_id=997\n";
        assert_eq!(mounts(info, 997), [Path::new("/tmp/a\\b\tc"), Path::new(std::ffi::OsStr::from_bytes(b"/tmp/\xff"))]);
    }

    #[test]
    fn shared_memory_by_owner_or_creator() {
        let t = "       key      shmid perms       size  cpid  lpid nattch   uid   gid  cuid  cgid\n\
                 0          5  1600     524288  2100  2200      2   997   997   997   997\n\
                 0          6  1600     524288  2100  2200      2  1000  1000  1000  1000\n\
                 0          7  1600     524288  2100  2200      2  1000  1000   997   997\n";
        assert_eq!(ipc_of(t, 997), [5, 7]);
        assert!(ipc_of("", 997).is_empty());
    }
}
