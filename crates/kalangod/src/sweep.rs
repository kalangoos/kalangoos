//! Takes away what an account owns in folders that other accounts write in too (the guest's leftovers: guest.rs).
//!
//! Root does this while other people may be using the computer. Whoever owns a folder on the way can change it for a link
//! at any moment, and a path looked at a moment ago leads elsewhere now. So no path is used below the first folder (whose
//! place only root can change): each folder is opened from the one above it, without following a link, judged by what was
//! opened (`fstat`), and what is in it is removed through that same descriptor.
//!
//! What is another account's stays, also inside a folder of the guest's. That folder cannot go then, and must not be the
//! next guest's, who has the same uid: it becomes root's.

use nix::errno::Errno;
use nix::fcntl::{AtFlags, OFlag, OpenHow, ResolveFlag};
use nix::sys::stat::{fstat, fstatat, Mode};
use nix::unistd::{unlinkat, UnlinkatFlags};
use std::ffi::{CStr, CString};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;

const DIR: OFlag = OFlag::O_RDONLY.union(OFlag::O_DIRECTORY).union(OFlag::O_NOFOLLOW).union(OFlag::O_CLOEXEC);
/// How many folders of the way down stay open. A deeper one is reached again from the one below it: how deep a guest made
/// its folders must not use up the descriptors.
const KEPT_OPEN: usize = 64;

fn owned(fd: i32) -> OwnedFd {
    // SAFETY: a descriptor that was just opened, and is nobody else's
    unsafe { OwnedFd::from_raw_fd(fd) }
}

/// A folder by its path, when it is one (not a link to one). Only for places nobody but root can change.
fn open_top(dir: &Path) -> io::Result<Option<OwnedFd>> {
    match nix::fcntl::open(dir, DIR, Mode::empty()) {
        Ok(fd) => Ok(Some(owned(fd))),
        Err(Errno::ENOENT | Errno::ENOTDIR | Errno::ELOOP) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// A folder in another: never through a link, and never into another file system mounted there.
fn open_in(dir: &OwnedFd, name: &CStr) -> nix::Result<OwnedFd> {
    let how = OpenHow::new().flags(DIR).resolve(ResolveFlag::RESOLVE_NO_XDEV | ResolveFlag::RESOLVE_NO_SYMLINKS);
    nix::fcntl::openat2(dir.as_raw_fd(), name, how).map(owned)
}

fn names(dir: &OwnedFd) -> io::Result<Vec<CString>> {
    let again = nix::fcntl::openat(Some(dir.as_raw_fd()), c".", DIR, Mode::empty())?;
    let mut all = nix::dir::Dir::from(owned(again))?;
    let mut out = Vec::new();
    for e in all.iter() {
        let e = e?;
        if e.file_name() != c"." && e.file_name() != c".." {
            out.push(e.file_name().to_owned());
        }
    }
    Ok(out)
}

struct Level {
    name: CString,
    /// None: closed on the way down (`KEPT_OPEN`)
    dir: Option<OwnedFd>,
    id: (u64, u64),
    theirs: bool,
    todo: Vec<CString>,
}

impl Level {
    fn of(name: CString, dir: OwnedFd, owners: &[u32]) -> io::Result<Level> {
        let st = fstat(dir.as_raw_fd())?;
        Ok(Level { name, id: (st.st_dev, st.st_ino), theirs: owners.contains(&st.st_uid), todo: names(&dir)?, dir: Some(dir) })
    }
}

#[cfg(test)]
thread_local! {
    /// What another account does right after a folder was looked at, and before anything in it is removed.
    static MEANWHILE: std::cell::RefCell<Option<Box<dyn FnMut(&CStr)>>> = const { std::cell::RefCell::new(None) };
}

/// Removes what `owners` own below `top`, at any depth, on this file system. (`top` itself stays.)
fn clear(top: OwnedFd, owners: &[u32]) -> io::Result<()> {
    let mut way = vec![Level::of(CString::default(), top, owners)?];
    while let Some(here) = way.last_mut() {
        let Some(name) = here.todo.pop() else {
            // nothing more in this folder: it goes, from the one above it
            let Some(done) = way.pop() else { break };
            let (Some(above), Some(dir)) = (way.last_mut(), done.dir) else { break };
            if above.dir.is_none() {
                let up = owned(nix::fcntl::openat(Some(dir.as_raw_fd()), c"..", DIR, Mode::empty())?);
                let st = fstat(up.as_raw_fd())?;
                // (somebody moved it: what is above it now is not where this came from)
                if (st.st_dev, st.st_ino) != above.id {
                    return Err(io::Error::other(kalango_i18n::trf("a folder was moved while it was being cleaned: {name}", &[("name", done.name.to_string_lossy().into_owned())])));
                }
                above.dir = Some(up);
            }
            if let (true, Some(up)) = (done.theirs, &above.dir) {
                remove_dir(up, &done.name, &dir)?;
            }
            continue;
        };
        let Some(dir) = &here.dir else { break };
        match open_in(dir, &name) {
            Ok(inside) => {
                let next = Level::of(name, inside, owners)?;
                #[cfg(test)]
                MEANWHILE.with_borrow_mut(|m| if let Some(f) = m { f(&next.name) });
                if way.len() > KEPT_OPEN {
                    if let Some(l) = way.last_mut() {
                        l.dir = None;
                    }
                }
                way.push(next);
            }
            // gone, or something mounted there by root (the guest's own mounts were taken off before)
            Err(Errno::ENOENT | Errno::EXDEV) => {}
            Err(Errno::EAGAIN) => here.todo.push(name),
            // not a folder. (Its device is not compared: an overlay gives a file the device of the disk it is really on.)
            Err(Errno::ENOTDIR | Errno::ELOOP) => match fstatat(Some(dir.as_raw_fd()), name.as_c_str(), AtFlags::AT_SYMLINK_NOFOLLOW) {
                Ok(st) if owners.contains(&st.st_uid) => match unlinkat(Some(dir.as_raw_fd()), name.as_c_str(), UnlinkatFlags::NoRemoveDir) {
                    Ok(()) | Err(Errno::ENOENT) => {}
                    // (a folder is there now: looked at again)
                    Err(Errno::EISDIR) => here.todo.push(name),
                    Err(e) => return Err(io::Error::new(io::Error::from(e).kind(), format!("{}: {e}", name.to_string_lossy()))),
                },
                Ok(_) | Err(Errno::ENOENT) => {}
                Err(e) => return Err(e.into()),
            },
            Err(e) => return Err(io::Error::new(io::Error::from(e).kind(), format!("{}: {e}", name.to_string_lossy()))),
        }
    }
    Ok(())
}

/// Removes a folder of the account that was emptied; when it cannot go (something of another account is in it, or it is
/// no longer under this name), it is root's from now on.
fn remove_dir(above: &OwnedFd, name: &CStr, dir: &OwnedFd) -> io::Result<()> {
    match unlinkat(Some(above.as_raw_fd()), name, UnlinkatFlags::RemoveDir) {
        // (what went may be another one, put under this name while this one was moved elsewhere: it would be the next guest's)
        Ok(()) if fstat(dir.as_raw_fd())?.st_nlink > 0 => give_to_root(dir),
        Ok(()) => Ok(()),
        Err(Errno::ENOTEMPTY | Errno::EEXIST | Errno::EBUSY | Errno::ENOENT | Errno::ENOTDIR) => give_to_root(dir),
        Err(e) => Err(io::Error::new(io::Error::from(e).kind(), format!("{}: {e}", name.to_string_lossy()))),
    }
}

/// The folder stops being the account's, in every way: owner, group and what an access list gives it by name. Others
/// keep what they could do in it, but where everyone writes, each takes away only their own (the sticky bit).
fn give_to_root(dir: &OwnedFd) -> io::Result<()> {
    for list in [c"system.posix_acl_access", c"system.posix_acl_default"] {
        // SAFETY: a valid descriptor and a C string (one that is not there only gives an error)
        unsafe { libc::fremovexattr(dir.as_raw_fd(), list.as_ptr()) };
    }
    nix::unistd::fchown(dir.as_raw_fd(), Some(0.into()), Some(0.into()))?;
    let mode = fstat(dir.as_raw_fd())?.st_mode & 0o777;
    let mode = if mode & 0o002 != 0 { mode | 0o1000 } else { mode };
    Ok(nix::sys::stat::fchmod(dir.as_raw_fd(), Mode::from_bits_truncate(mode))?)
}

/// Takes away what belongs to `uid` in a folder that everybody shares, at any depth, without leaving its disk.
pub fn sweep(dir: &Path, uid: u32) -> io::Result<()> {
    match open_top(dir)? {
        Some(top) => clear(top, &[uid]),
        None => Ok(()),
    }
}

/// A new, empty home at `home` (a place only root can change). What root made in the old one goes too: it was made for the
/// account. If another account left something in it, that stays, in a folder of root's beside it.
pub fn empty_home(home: &Path, uid: u32, gid: u32) -> io::Result<()> {
    let (Some(parent), Some(name)) = (home.parent(), home.file_name()) else { return Err(io::ErrorKind::InvalidInput.into()) };
    let parent = open_top(parent)?.ok_or(io::ErrorKind::NotFound)?;
    let at = Some(parent.as_raw_fd());
    match nix::fcntl::openat(at, name, DIR, Mode::empty()) {
        Ok(fd) => {
            let old = owned(fd);
            clear(old.try_clone()?, &[uid, 0])?;
            match unlinkat(at, name, UnlinkatFlags::RemoveDir) {
                Ok(()) => {}
                Err(Errno::ENOTEMPTY | Errno::EEXIST) => {
                    give_to_root(&old)?;
                    let aside = format!("{}-{}", name.to_string_lossy(), crate::person_fs::random_name().map_err(io::Error::other)?);
                    nix::fcntl::renameat(at, name, at, aside.as_str())?;
                    eprintln!("kalangod: {}: {aside}", home.display());
                }
                Err(e) => return Err(e.into()),
            }
        }
        Err(Errno::ENOENT) => {}
        Err(Errno::ENOTDIR | Errno::ELOOP) => unlinkat(at, name, UnlinkatFlags::NoRemoveDir)?,
        Err(e) => return Err(e.into()),
    }
    // (fails when there is still something with that name)
    nix::sys::stat::mkdirat(at, name, Mode::S_IRWXU)?;
    let new = owned(nix::fcntl::openat(at, name, DIR, Mode::empty())?);
    nix::unistd::fchown(new.as_raw_fd(), Some(uid.into()), Some(gid.into()))?;
    Ok(nix::sys::stat::fchmod(new.as_raw_fd(), Mode::S_IRWXU)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;
    use std::path::PathBuf;

    fn me() -> (u32, u32) {
        (nix::unistd::getuid().as_raw(), nix::unistd::getgid().as_raw())
    }

    #[test]
    fn the_home_comes_back_empty_and_links_are_not_followed() {
        let d = tempfile::tempdir().unwrap();
        let (uid, gid) = me();
        let (home, other) = (d.path().join("convidado"), d.path().join("outra"));
        std::fs::create_dir_all(home.join("a/b")).unwrap();
        std::fs::create_dir(&other).unwrap();
        std::fs::write(other.join("fica"), "x").unwrap();
        std::os::unix::fs::symlink(&other, home.join("a/link")).unwrap();
        empty_home(&home, uid, gid).unwrap();
        assert_eq!(std::fs::read_dir(&home).unwrap().count(), 0);
        assert_eq!(home.metadata().unwrap().mode() & 0o7777, 0o700);
        // the home itself changed for a link
        std::fs::remove_dir(&home).unwrap();
        std::os::unix::fs::symlink(&other, &home).unwrap();
        empty_home(&home, uid, gid).unwrap();
        assert!(home.symlink_metadata().unwrap().is_dir() && other.join("fica").exists());
    }

    #[test]
    fn only_what_is_theirs_leaves_the_shared_folders() {
        let d = tempfile::tempdir().unwrap();
        let uid = me().0;
        std::fs::create_dir_all(d.path().join("pasta/dentro")).unwrap();
        std::fs::write(d.path().join("arquivo"), "").unwrap();
        std::os::unix::fs::symlink("/", d.path().join("link")).unwrap();
        sweep(d.path(), uid + 1).unwrap();
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 3);
        sweep(d.path(), uid).unwrap();
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
        sweep(&d.path().join("nao-existe"), uid).unwrap();
    }

    /// Deeper than the descriptors a process may have, and than a path may be long.
    #[test]
    fn a_very_deep_folder_goes_too() {
        let d = tempfile::tempdir().unwrap();
        let mut at = open_top(d.path()).unwrap().unwrap();
        for _ in 0..3000 {
            nix::sys::stat::mkdirat(Some(at.as_raw_fd()), c"d", Mode::S_IRWXU).unwrap();
            at = open_in(&at, c"d").unwrap();
        }
        drop(at);
        sweep(d.path(), me().0).unwrap();
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
    }

    /// `d/deles` is a folder of another account's with the guest's `x` in it, and `d/ana` a person's, with an `x` too. Right
    /// after `x` was looked at, `deles` becomes a link to `ana`: what goes is the guest's, never hers.
    fn race(clean: impl FnOnce(&Path)) -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        for p in ["deles/x", "ana/x"] {
            std::fs::create_dir_all(d.path().join(p)).unwrap();
            std::fs::write(d.path().join(p).join("arquivo"), "x").unwrap();
        }
        clean(&d.path().join("deles"));
        let hers = d.path().join("ana/x/arquivo");
        (d, hers)
    }

    fn swap(dir: &Path) {
        std::fs::rename(dir, dir.with_file_name("movida")).unwrap();
        std::os::unix::fs::symlink(dir.with_file_name("ana"), dir).unwrap();
    }

    /// The guest's folder moved elsewhere and an empty one put under its name: the one that goes is the other, and the
    /// guest's must not stay as it was, for the next guest (without root here, that is an error and not a "done").
    #[test]
    fn a_folder_changed_for_an_empty_one_meanwhile_does_not_stay_the_guests() {
        let d = tempfile::tempdir().unwrap();
        let (x, moved) = (d.path().join("x"), d.path().join("movida"));
        std::fs::create_dir(&x).unwrap();
        let (from, to) = (x.clone(), moved.clone());
        MEANWHILE.set(Some(Box::new(move |name| {
            if name == c"x" {
                std::fs::rename(&from, &to).unwrap();
                std::fs::create_dir(&from).unwrap();
            }
        })));
        let r = sweep(d.path(), me().0);
        MEANWHILE.set(None);
        assert!(moved.is_dir() && (r.is_err() || moved.metadata().unwrap().uid() == 0), "{r:?}");
    }

    #[test]
    fn a_folder_changed_for_a_link_meanwhile_does_not_lead_to_another_persons_files() {
        let (d, hers) = race(|dir| {
            let changed = dir.to_path_buf();
            MEANWHILE.set(Some(Box::new(move |name| {
                if name == c"x" {
                    swap(&changed);
                }
            })));
            sweep(dir, me().0).unwrap();
            MEANWHILE.set(None);
        });
        assert!(hers.exists());
        assert!(!d.path().join("movida/x").exists(), "the guest's goes, wherever its folder is now");
        // the same by paths, as it was done before: the race is real, and hers goes
        let (_d, hers) = race(|dir| {
            let x = dir.join("x");
            assert!(x.symlink_metadata().unwrap().uid() == me().0 && x.is_dir());
            swap(dir);
            std::fs::remove_dir_all(&x).unwrap();
        });
        assert!(!hers.exists());
    }
}
