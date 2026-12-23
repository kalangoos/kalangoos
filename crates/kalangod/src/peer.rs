//! Quem está chamando: identificado pelo kernel (SO_PEERCRED + /proc), nunca pelo que o chamador diz.

use nix::sys::socket::{getsockopt, sockopt::PeerCredentials};
use serde::Serialize;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize)]
pub struct Peer {
    pub pid: i32,
    pub uid: u32,
    pub gid: u32,
    pub exe: String,
    pub cgroup: String,
    /// The home for the caller's own paths ("~" in an agent's arguments): from passwd, or the test session's folder
    /// (config `home`).
    pub home: PathBuf,
    /// The home from passwd, always: where the person's programs are (~/.local/bin) and what kalangod's helpers run
    /// with. A test session's `home` must not move those.
    pub passwd_home: PathBuf,
    pub user: String,
    /// O processo tem terminal de controle (usado para aprovação presencial).
    pub has_tty: bool,
}

impl Peer {
    pub fn from_stream(s: &UnixStream) -> std::io::Result<Peer> {
        let cred = getsockopt(s, PeerCredentials).map_err(std::io::Error::from)?;
        Ok(Peer::from_ids(cred.pid(), cred.uid(), cred.gid()))
    }

    pub fn from_ids(pid: i32, uid: u32, gid: u32) -> Peer {
        let exe = std::fs::read_link(format!("/proc/{pid}/exe")).map(|p| p.display().to_string()).unwrap_or_default();
        let cgroup = std::fs::read_to_string(format!("/proc/{pid}/cgroup"))
            .ok()
            .and_then(|t| t.lines().find_map(|l| l.strip_prefix("0::").map(str::to_string)))
            .unwrap_or_default();
        let (user, home) = match nix::unistd::User::from_uid(nix::unistd::Uid::from_raw(uid)) {
            Ok(Some(u)) => (u.name, u.dir),
            _ => (uid.to_string(), PathBuf::from("/nonexistent")),
        };
        Peer { pid, uid, gid, exe, cgroup, passwd_home: home.clone(), home, user, has_tty: has_tty(pid) }
    }
}

/// State and start time (3rd and 22nd fields) of a `/proc/<pid>/stat`. The name, in parentheses, is whatever the program
/// chose — spaces, parentheses, bytes that are not UTF-8 —, so the fields are read after the last `)`.
fn parse_stat(stat: &[u8]) -> Option<(u8, u64)> {
    let end = stat.iter().rposition(|b| *b == b')')?;
    let mut f = std::str::from_utf8(&stat[end + 1..]).ok()?.split_whitespace();
    Some((*f.next()?.as_bytes().first()?, f.nth(18)?.parse().ok()?))
}

/// The name the bridge (`kalangod mcp`) takes when the agent behind it has ended. The connection cannot say it while the
/// calls the agent had already sent are still in it. A process only names itself, and all the name does is drop its requests.
const NOBODY_BEHIND: &str = "kalangod: fim";

/// The bridge says that nobody is behind it any more. (On its main thread, whose name is the process's.)
pub fn nobody_behind_me() {
    if let Ok(name) = std::ffi::CString::new(NOBODY_BEHIND) {
        let _ = nix::sys::prctl::set_name(&name);
    }
}

/// Whether the process said it (`nobody_behind_me`).
pub fn says_nobody_behind(pid: i32) -> bool {
    std::fs::read(format!("/proc/{pid}/comm")).is_ok_and(|n| n.trim_ascii_end() == NOBODY_BEHIND.as_bytes())
}

/// Whether the process is stopped ("Pausar agentes", SIGSTOP): it is there, but sees and does nothing.
pub fn stopped(pid: i32) -> bool {
    std::fs::read(format!("/proc/{pid}/stat")).ok().and_then(|s| parse_stat(&s)).is_some_and(|(state, _)| matches!(state, b'T' | b't'))
}

/// The file a process runs (device and inode: an update that replaces it on disk does not change them for who runs it).
pub fn program(pid: i32) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(format!("/proc/{pid}/exe")).ok().map(|m| (m.dev(), m.ino()))
}

/// Asks the process to end (SIGTERM), if it is still the one meant: `still` is asked once the process is held, so a pid
/// given to another one meanwhile gets nothing.
pub fn end_process(pid: i32, still: impl Fn() -> bool) -> std::io::Result<()> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    // SAFETY: plain system calls; the descriptor returned is ours alone
    let held = match unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } {
        -1 => return Err(std::io::Error::last_os_error()),
        fd => unsafe { OwnedFd::from_raw_fd(fd as i32) },
    };
    if !still() {
        return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
    }
    match unsafe { libc::syscall(libc::SYS_pidfd_send_signal, held.as_raw_fd(), libc::SIGTERM, std::ptr::null::<libc::siginfo_t>(), 0) } {
        -1 => Err(std::io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// When the process started, which with the pid tells it from another one given the same number later. None when it is
/// gone, a zombie included.
pub fn start_time(pid: i32) -> Option<u64> {
    let (state, start) = parse_stat(&std::fs::read(format!("/proc/{pid}/stat")).ok()?)?;
    (!matches!(state, b'Z' | b'X')).then_some(start)
}

/// tty_nr (7º campo de /proc/pid/stat) diferente de zero: há terminal de controle.
fn has_tty(pid: i32) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { return false };
    // o nome do processo pode ter espaços: os campos começam depois do último ')'
    let Some(rest) = stat.rsplit_once(')').map(|(_, r)| r) else { return false };
    rest.split_whitespace().nth(4).and_then(|v| v.parse::<i64>().ok()).map(|v| v != 0).unwrap_or(false)
}

/// Tests that start a process, or write a program and run it: one at a time (written while another thread forks, it is
/// "text file busy").
#[cfg(test)]
pub static SPAWN_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_of_a_process_does_not_move_the_fields_of_its_stat() {
        let rest = " S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 777 20 21";
        for name in [&b"sh"[..], b"a) Z 1 (b", b"\xff\xfe \xc3"] {
            let stat = [b"42 (", name, b")", rest.as_bytes()].concat();
            assert_eq!(parse_stat(&stat), Some((b'S', 777)), "{name:?}");
        }
        assert_eq!(parse_stat(b"42 (sh"), None);
    }

    #[test]
    fn a_process_that_ended_has_no_start_time_even_before_anyone_waits_for_it() {
        let _spawn = SPAWN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        assert!(start_time(std::process::id() as i32).is_some());
        let mut c = kalango_proc::command("true").spawn().unwrap();
        let pid = c.id() as i32;
        assert!((0..200).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            start_time(pid).is_none()
        }));
        c.wait().unwrap();
        assert!(start_time(pid).is_none());
    }
}
