//! The guest account ("convidado") starts from nothing each time. Its uid is always the same, so whatever one guest leaves
//! behind would belong to the next: programs still running (logind leaves them, KillUserProcesses is off), scheduled ones,
//! files in the shared folders, shared memory, and what kalangod remembers of the account.
//!
//! `kalangod convidado-limpar` runs as root in a service of its own (kalango-convidado-limpar.service), never inside the
//! session: ending the session would end the cleaning too. PAM starts it when a guest session closes, and again before one
//! opens: a session does not start on a home that could not be emptied.

use crate::tools::exec;
use kalango_i18n::trf;
use nix::sys::signal::{kill, Signal};
use nix::unistd::{Pid, User};
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const NAME: &str = "convidado";
const HOME: &str = "/home/convidado";
/// Where any account can leave something.
const SHARED: [&str; 7] = ["/tmp", "/var/tmp", "/dev/shm", "/dev/mqueue", "/run/lock", "/var/crash", "/var/spool"];

/// `forget`: tells the running kalangod that this account starts again.
pub fn clean(forget: impl Fn(u32) -> Result<(), String>) -> Result<(), String> {
    let Some(user) = User::from_name(NAME).map_err(|e| e.to_string())? else { return Ok(()) };
    let uid = user.uid.as_raw();
    if uid == 0 || user.dir != Path::new(HOME) {
        return Err(format!("{NAME}: uid {uid}, {}", user.dir.display()));
    }
    // (a session that is closing may still say it is open for a moment)
    let deadline = Instant::now() + Duration::from_secs(5);
    while open_session(uid) {
        if Instant::now() > deadline {
            return Err(kalango_i18n::tr("the guest has an open session").into());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    // what would start programs again goes first: the manager that outlives a session, and what is scheduled
    let _ = exec("loginctl", &["disable-linger", NAME]);
    sweep(Path::new("/var/spool"), uid).map_err(|e| format!("/var/spool: {e}"))?;
    end_processes(uid)?;
    unmount(uid)?;
    empty_home(Path::new(HOME), uid, user.gid.as_raw()).map_err(|e| format!("{HOME}: {e}"))?;
    for d in SHARED.iter().map(PathBuf::from).chain([PathBuf::from(format!("/run/user/{uid}"))]) {
        sweep(&d, uid).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    let photo = Path::new("/var/lib/AccountsService/icons").join(NAME);
    if photo.symlink_metadata().is_ok() {
        std::fs::remove_file(&photo).map_err(|e| format!("{}: {e}", photo.display()))?;
    }
    end_ipc(uid)?;
    forget(uid)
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

fn end_processes(uid: u32) -> Result<(), String> {
    let _ = exec("loginctl", &["terminate-user", &uid.to_string()]);
    // (the whole group at once, so that a program that keeps starting copies of itself does not get ahead)
    let _ = exec("systemctl", &["kill", "--signal=SIGKILL", &format!("user-{uid}.slice")]);
    let _ = exec("systemctl", &["stop", &format!("user@{uid}.service"), &format!("user-{uid}.slice")]);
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

/// The mount points of `mountinfo` that this account made or that are among its files, the innermost first.
fn mounts(mountinfo: &str, uid: u32) -> Vec<PathBuf> {
    let near = [HOME.to_string(), format!("/run/media/{NAME}"), format!("/media/{NAME}"), format!("/run/user/{uid}")];
    let mut out: Vec<PathBuf> = mountinfo.lines().filter_map(|l| {
        let (point, rest) = (l.split(' ').nth(4)?, l.split(" - ").nth(1)?);
        // (spaces and the like are written in octal)
        let point = point.replace("\\040", " ").replace("\\011", "\t").replace("\\012", "\n").replace("\\134", "\\");
        let theirs = near.iter().any(|n| Path::new(&point).starts_with(n)) || rest.split([' ', ',']).any(|o| o == format!("user_id={uid}"));
        theirs.then(|| PathBuf::from(point))
    }).collect();
    out.reverse();
    out
}

fn unmount(uid: u32) -> Result<(), String> {
    let now = || std::fs::read_to_string("/proc/self/mountinfo").map_err(|e| e.to_string());
    for m in mounts(&now()?, uid) {
        let _ = nix::mount::umount2(&m, nix::mount::MntFlags::MNT_DETACH | nix::mount::MntFlags::UMOUNT_NOFOLLOW);
    }
    match mounts(&now()?, uid).first() {
        Some(m) => Err(trf("{folder} is still mounted", &[("folder", m.display().to_string())])),
        None => Ok(()),
    }
}

/// A new, empty home. (Nothing here follows a link: `remove_dir_all` does not, and the processes that could change one in
/// the meantime are over.)
fn empty_home(home: &Path, uid: u32, gid: u32) -> io::Result<()> {
    match home.symlink_metadata() {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(home)?,
        Ok(_) => std::fs::remove_file(home)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    // (fails when there is still something with that name)
    std::fs::create_dir(home)?;
    std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700))?;
    std::os::unix::fs::chown(home, Some(uid), Some(gid))
}

/// Takes away what belongs to `uid` in a folder that everybody shares, at any depth, without leaving its disk.
fn sweep(dir: &Path, uid: u32) -> io::Result<()> {
    let gone = |r: io::Result<()>| match r {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        r => r,
    };
    let Ok(top) = dir.symlink_metadata() else { return Ok(()) };
    if !top.is_dir() {
        return Ok(());
    }
    let list = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        l => l?,
    };
    for e in list {
        let p = e?.path();
        let Ok(m) = p.symlink_metadata() else { continue };
        if m.dev() != top.dev() {
            continue;
        }
        match (m.uid() == uid, m.is_dir()) {
            (true, true) => gone(std::fs::remove_dir_all(&p))?,
            (true, false) => gone(std::fs::remove_file(&p))?,
            (false, true) => sweep(&p, uid)?,
            (false, false) => {}
        }
    }
    Ok(())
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
    fn the_home_comes_back_empty_and_links_are_not_followed() {
        let d = tempfile::tempdir().unwrap();
        let (me, group) = (nix::unistd::getuid().as_raw(), nix::unistd::getgid().as_raw());
        let (home, other) = (d.path().join("convidado"), d.path().join("outra"));
        std::fs::create_dir_all(home.join("a/b")).unwrap();
        std::fs::create_dir(&other).unwrap();
        std::fs::write(other.join("fica"), "x").unwrap();
        std::os::unix::fs::symlink(&other, home.join("a/link")).unwrap();
        empty_home(&home, me, group).unwrap();
        assert_eq!(std::fs::read_dir(&home).unwrap().count(), 0);
        assert_eq!(home.metadata().unwrap().mode() & 0o7777, 0o700);
        // the home itself changed for a link
        std::fs::remove_dir(&home).unwrap();
        std::os::unix::fs::symlink(&other, &home).unwrap();
        empty_home(&home, me, group).unwrap();
        assert!(home.symlink_metadata().unwrap().is_dir() && other.join("fica").exists());
    }

    #[test]
    fn only_what_is_theirs_leaves_the_shared_folders() {
        let d = tempfile::tempdir().unwrap();
        let me = nix::unistd::getuid().as_raw();
        std::fs::create_dir_all(d.path().join("pasta/dentro")).unwrap();
        std::fs::write(d.path().join("arquivo"), "").unwrap();
        sweep(d.path(), me + 1).unwrap();
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 2);
        sweep(d.path(), me).unwrap();
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
        sweep(&d.path().join("nao-existe"), me).unwrap();
    }

    #[test]
    fn mounts_among_their_files_or_made_by_them() {
        let info = "36 1 8:1 / / rw - ext4 /dev/sda1 rw\n\
            90 36 0:50 / /home/convidado/rede rw - fuse.sshfs x rw,user_id=997,group_id=997\n\
            91 90 0:51 / /home/convidado/rede/dentro\\040dele rw - tmpfs tmpfs rw\n\
            92 36 0:52 / /tmp/y rw - fuse.x x rw,user_id=997,group_id=997\n\
            93 36 0:53 / /home/convidados rw - fuse.x x rw,user_id=9970\n\
            94 36 0:54 / /run/user/1000/doc rw - fuse.portal portal rw,user_id=1000\n";
        assert_eq!(mounts(info, 997), ["/tmp/y", "/home/convidado/rede/dentro dele", "/home/convidado/rede"].map(PathBuf::from));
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
