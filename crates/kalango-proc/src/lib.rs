//! The one way a program of KalangoOS starts another: [`command`].
//!
//! A child process gets its standard input, its outputs and nothing else. What our programs open is closed in a child
//! already (Rust opens with `O_CLOEXEC`), but what they were started with themselves is not: a lock or a file of whoever
//! ran them went on to every child, and stayed held by the ones that live long (the model's server, a connector, an app).
//! `std::process::Command::new` outside this crate is an error of clippy in the crates that already use it
//! (`disallowed_methods`, in their `clippy.toml`).

use std::ffi::OsStr;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::{Arc, Once};

/// A command whose child keeps only standard input and outputs of this process's descriptors. One that needs another is
/// given it by [`pass`].
///
/// The marks are made here, in this process, and not between fork and exec: with a `pre_exec` the standard library copies
/// the whole process (the shell is a large one) instead of using `posix_spawn`. Ask for the command when it is to run, not
/// long before.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    command_with(mark_range, program)
}

fn command_with(range: impl Fn() -> bool, program: impl AsRef<OsStr>) -> Command {
    if !range() {
        static SAID: Once = Once::new();
        SAID.call_once(|| eprintln!("kalango-proc: close_range is not available here; the descriptors are marked one by one"));
        mark_one_by_one();
    }
    Command::new(program)
}

/// Gives the child this descriptor, under the same number, besides the standard ones. It lives as long as the command.
pub fn pass(c: &mut Command, fd: Arc<OwnedFd>) {
    // SAFETY: fcntl on a descriptor the closure keeps open, between fork and exec: the mark is taken back in the child only.
    unsafe {
        c.pre_exec(move || match libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, 0) {
            -1 => Err(std::io::Error::last_os_error()),
            _ => Ok(()),
        });
    }
}

/// Marks every descriptor but the standard ones to close at an exec: the mark only, nothing is closed. False when the
/// kernel does not have it (before 5.11) or something forbids it.
fn mark_range() -> bool {
    // SAFETY: a system call that takes no pointer; it changes only the close-on-exec mark.
    unsafe { libc::syscall(libc::SYS_close_range, 3 as libc::c_uint, libc::c_uint::MAX, libc::CLOSE_RANGE_CLOEXEC) == 0 }
}

/// The same for a system without `close_range`.
fn mark_one_by_one() {
    let Ok(open) = std::fs::read_dir("/proc/self/fd") else { return };
    for fd in open.flatten().filter_map(|e| e.file_name().to_str()?.parse::<i32>().ok()).filter(|fd| *fd > 2) {
        // SAFETY: fcntl reads and sets the marks of a number; one that was closed meanwhile is only an error.
        unsafe {
            let marks = libc::fcntl(fd, libc::F_GETFD);
            if marks >= 0 {
                libc::fcntl(fd, libc::F_SETFD, marks | libc::FD_CLOEXEC);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file of someone else, open in this process without the mark, as what a program is started with.
    fn someones_file(dir: &std::path::Path, name: &str) -> Arc<OwnedFd> {
        let f = OwnedFd::from(std::fs::File::create(dir.join(name)).unwrap());
        // SAFETY: fcntl on a descriptor this function owns.
        assert_eq!(unsafe { libc::fcntl(f.as_raw_fd(), libc::F_SETFD, 0) }, 0);
        Arc::new(f)
    }

    fn open_in(c: &mut Command) -> String {
        String::from_utf8(c.args(["-l", "/proc/self/fd"]).output().unwrap().stdout).unwrap()
    }

    #[test]
    fn a_child_gets_only_stdio_and_what_is_passed_with_and_without_close_range() {
        let dir = std::env::temp_dir().join(format!("kalango-proc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let range: fn() = || assert!(mark_range(), "this kernel has it");
        for mark in [range, mark_one_by_one] {
            let (_lock, wanted) = (someones_file(&dir, "SOMEONES-LOCK"), someones_file(&dir, "WANTED"));
            assert!(open_in(&mut Command::new("ls")).contains("SOMEONES-LOCK"), "the leak is there without the helper");
            mark();
            let open = open_in(&mut Command::new("ls"));
            assert!(open.contains(" 1 ->") && !open.contains("SOMEONES-LOCK") && !open.contains("WANTED"), "{open}");
            let mut c = Command::new("ls");
            pass(&mut c, wanted);
            let open = open_in(&mut c);
            assert!(open.contains("WANTED") && !open.contains("SOMEONES-LOCK"), "{open}");
        }
        let _lock = someones_file(&dir, "SOMEONES-LOCK");
        assert!(!open_in(&mut command("ls")).contains("SOMEONES-LOCK"), "the helper makes the marks");
        let _lock = someones_file(&dir, "SOMEONES-LOCK");
        let open = open_in(&mut command_with(|| false, "ls"));
        assert!(!open.contains("SOMEONES-LOCK"), "and one by one when the kernel does not have close_range: {open}");
        assert!(command("/nonexistent/program").spawn().is_err(), "a program that does not start is still said");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
