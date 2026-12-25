//! Whether a program has yet to take what the compositor sent it: keys pressed for a window that is stalled are done only
//! when it goes on, and what they find by then is what they use.
//!
//! Two signs, both from the kernel: what waits in the program's connection with the compositor, and what its main thread is
//! doing (a toolkit that reads the connection in another thread empties it even while the window is stalled).

use std::collections::HashSet;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::time::Duration;

/// How long a main thread that is only busy counts as stalled: one that draws without rest is busy all the time.
const BUSY_AT_MOST: Duration = Duration::from_secs(10);

/// Whether the program has not caught up yet, `since` the keys.
pub fn behind(program: u32, since: Duration) -> bool {
    (since < BUSY_AT_MOST && busy(program)) || compositor().is_some_and(|c| unread(program, c))
}

/// The main thread is running, waits for a disk, or was stopped: not waiting for something to happen.
fn busy(program: u32) -> bool {
    let stat = std::fs::read_to_string(format!("/proc/{program}/stat")).unwrap_or_default();
    // (the name before it, in parentheses, may have any character)
    stat.rsplit_once(')').and_then(|(_, s)| s.trim_start().chars().next()).is_some_and(|s| "RDTt".contains(s))
}

/// The process on the other side of the Wayland socket.
fn compositor() -> Option<u32> {
    let name = std::path::PathBuf::from(std::env::var_os("WAYLAND_DISPLAY")?);
    let path = if name.is_absolute() { name } else { std::path::PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?).join(name) };
    let s = UnixStream::connect(path).ok()?;
    let mut who = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: the kernel writes at most `len` bytes in `who`; the socket is open for the whole call.
    let r = unsafe { libc::getsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut who).cast(), &mut len) };
    (r == 0 && who.pid > 0).then_some(who.pid as u32)
}

/// The sockets a process has open, by inode (none when they may not be read).
fn sockets(pid: u32) -> HashSet<u32> {
    let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else { return HashSet::new() };
    fds.flatten()
        .filter_map(|e| std::fs::read_link(e.path()).ok()?.to_str()?.strip_prefix("socket:[")?.strip_suffix(']')?.parse().ok())
        .collect()
}

/// `program` has something of `from` it did not read.
fn unread(program: u32, from: u32) -> bool {
    let (its, theirs) = (sockets(program), sockets(from));
    !its.is_empty() && !theirs.is_empty() && waiting().unwrap_or_default().iter().any(|w| its.contains(&w.socket) && theirs.contains(&w.peer))
}

#[derive(Debug, PartialEq)]
struct Waiting {
    socket: u32,
    peer: u32,
}

const PEER: u16 = 2;
const QUEUE: u16 = 4;

/// Every connected local socket with something to read (`NETLINK_SOCK_DIAG`, `unix(7)` sockets, what `ss -x` asks).
fn waiting() -> Option<Vec<Waiting>> {
    const SOCK_DIAG_BY_FAMILY: u16 = 20;
    const ESTABLISHED: u32 = 1 << 1;
    const SHOW_PEER_AND_QUEUE: u32 = 0x4 | 0x10;
    // SAFETY: a new descriptor, owned from here on.
    let s = unsafe { libc::socket(libc::AF_NETLINK, libc::SOCK_RAW | libc::SOCK_CLOEXEC, libc::NETLINK_SOCK_DIAG) };
    if s < 0 {
        return None;
    }
    // SAFETY: just opened, and nothing else has it.
    let s = unsafe { OwnedFd::from_raw_fd(s) };
    let mut ask: Vec<u8> = Vec::with_capacity(40);
    ask.extend(40u32.to_ne_bytes());
    ask.extend(SOCK_DIAG_BY_FAMILY.to_ne_bytes());
    ask.extend(((libc::NLM_F_REQUEST | libc::NLM_F_DUMP) as u16).to_ne_bytes());
    ask.extend([0; 8]); // sequence, port
    ask.extend([libc::AF_UNIX as u8, 0, 0, 0]);
    for v in [ESTABLISHED, 0, SHOW_PEER_AND_QUEUE, u32::MAX, u32::MAX] {
        ask.extend(v.to_ne_bytes());
    }
    let wait = libc::timeval { tv_sec: 1, tv_usec: 0 };
    let mut answer = vec![0u8; 64 * 1024];
    let mut all = Vec::new();
    // SAFETY: the buffers outlive the calls, with their own sizes.
    unsafe {
        libc::setsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_RCVTIMEO, (&raw const wait).cast(), size_of::<libc::timeval>() as u32);
        if libc::send(s.as_raw_fd(), ask.as_ptr().cast(), ask.len(), 0) != ask.len() as isize {
            return None;
        }
        loop {
            let n = libc::recv(s.as_raw_fd(), answer.as_mut_ptr().cast(), answer.len(), 0);
            if n <= 0 {
                return None;
            }
            if !part(&answer[..n as usize], &mut all)? {
                return Some(all);
            }
        }
    }
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_ne_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// One part of the kernel's answer: whether there is more of it. Nothing for an error, or for what is not understood.
fn part(mut b: &[u8], all: &mut Vec<Waiting>) -> Option<bool> {
    const HEAD: usize = 16;
    while !b.is_empty() {
        let len = u32_at(b, 0)? as usize;
        match u16_at(b, 4)? as i32 {
            libc::NLMSG_DONE => return Some(false),
            libc::NLMSG_ERROR => return None,
            _ => {}
        }
        // (the socket: family, type, state, its inode and a cookie; then the attributes)
        let m = b.get(HEAD..len)?;
        let socket = u32_at(m, 4)?;
        let (mut peer, mut queue) = (0, 0);
        let mut a = m.get(16..)?;
        while a.len() >= 4 {
            let l = u16_at(a, 0)? as usize;
            match u16_at(a, 2)? {
                PEER => peer = u32_at(a, 4)?,
                QUEUE => queue = u32_at(a, 4)?,
                _ => {}
            }
            a = a.get(l.max(4).next_multiple_of(4)..).unwrap_or_default();
        }
        if queue > 0 {
            all.push(Waiting { socket, peer });
        }
        b = b.get(len.next_multiple_of(4)..).unwrap_or_default();
    }
    Some(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::process::{Child, Stdio};

    /// A program that never reads its connection with us (its standard input).
    struct Program(Child, UnixStream);

    impl Program {
        fn start() -> Program {
            let (ours, its) = UnixStream::pair().unwrap();
            let c = kalango_proc::command("sleep").arg("60").stdin(OwnedFd::from(its)).stdout(Stdio::null()).spawn().unwrap();
            Program(c, ours)
        }
    }

    impl Drop for Program {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn soon(f: impl Fn() -> bool) -> bool {
        (0..200).any(|_| f() || {
            std::thread::sleep(Duration::from_millis(10));
            false
        })
    }

    #[test]
    fn what_a_program_did_not_read_is_seen() {
        let mut p = Program::start();
        let (pid, us) = (p.0.id(), std::process::id());
        assert!(!unread(pid, us), "nothing was sent");
        p.1.write_all(b"keys").unwrap();
        assert!(unread(pid, us));
        assert!(!unread(pid, pid), "only what came from who is asked");
        // another one that did read what it was sent
        let (mut ours, mut its) = UnixStream::pair().unwrap();
        ours.write_all(b"keys").unwrap();
        its.read_exact(&mut [0; 4]).unwrap();
        let q = kalango_proc::command("sleep").arg("60").stdin(OwnedFd::from(its)).spawn().unwrap();
        let q = Program(q, ours);
        assert!(!unread(q.0.id(), us));
    }

    #[test]
    fn a_stopped_program_is_busy_and_one_that_waits_is_not() {
        let p = Program::start();
        let pid = p.0.id();
        assert!(soon(|| !busy(pid)), "it waits");
        // SAFETY: a signal to a child of ours that is alive.
        unsafe { libc::kill(pid as i32, libc::SIGSTOP) };
        assert!(soon(|| busy(pid)), "it was stopped");
        assert!(behind(pid, Duration::from_secs(3)));
        assert!(!busy(u32::MAX), "a program that is gone");
    }
}
