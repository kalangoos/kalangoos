//! What kalangod, as root, makes in places a person can change (their home, /tmp). A folder or a link left on the way
//! must never lead root to write, create or give away something elsewhere, so:
//!   - what belongs to the person is made with the person's own rights on files (`as_person`): the kernel then refuses
//!     whatever they could not do themselves, wherever a link leads, and it is theirs from the start (no chown after);
//!   - what only root may touch is made in a folder only root can enter (`RootStaging`), used through its descriptor
//!     and never through its path again.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};

/// This thread's rights on files while `as_person` runs; root's come back when it goes away (also on a panic).
struct Rights(bool);

impl Drop for Rights {
    fn drop(&mut self) {
        if self.0 {
            // (the user first: changing the group needs root's rights back)
            nix::unistd::setfsuid(nix::unistd::Uid::from_raw(0));
            nix::unistd::setfsgid(nix::unistd::Gid::from_raw(0));
        }
    }
}

/// Runs `f` with the person's rights on files (only this thread's; nothing changes when kalangod is not root).
pub fn as_person<T>(uid: u32, gid: u32, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let (uid, gid) = (nix::unistd::Uid::from_raw(uid), nix::unistd::Gid::from_raw(gid));
    if !nix::unistd::geteuid().is_root() || uid.is_root() {
        return f();
    }
    let _back = Rights(true);
    nix::unistd::setfsgid(gid);
    nix::unistd::setfsuid(uid);
    // (these calls do not say when they fail: asking again, with a value that is never valid, gives the current one)
    let now = (nix::unistd::setfsuid(nix::unistd::Uid::from_raw(u32::MAX)), nix::unistd::setfsgid(nix::unistd::Gid::from_raw(u32::MAX)));
    if now != (uid, gid) {
        return Err("setfsuid".into());
    }
    f()
}

/// A name nobody can guess (64 random bits).
pub fn random_name() -> Result<String, String> {
    use std::io::Read;
    let mut b = [0u8; 8];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).map_err(|e| e.to_string())?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// A new folder of the person's in `parent` (made when missing), with a name nobody can guess.
pub fn new_person_dir(parent: &Path, uid: u32, gid: u32) -> Result<PathBuf, String> {
    use std::os::unix::fs::DirBuilderExt;
    let dir = parent.join(random_name()?);
    as_person(uid, gid, || {
        std::fs::create_dir_all(parent).and_then(|()| std::fs::DirBuilder::new().mode(0o700).create(&dir)).map_err(|e| format!("{}: {e}", dir.display()))
    })?;
    Ok(dir)
}

/// Removes a folder of the person's, with the person's rights.
pub fn remove_person_dir(dir: &Path, uid: u32, gid: u32) {
    let _ = as_person(uid, gid, || std::fs::remove_dir_all(dir).map_err(|e| e.to_string()));
}

fn fd_path(fd: &OwnedFd) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", fd.as_raw_fd()))
}

/// A folder only root can enter, inside a folder of the person's (so that what is put in it can be renamed into their
/// home, on the same disk). Whoever owns the folder around it can move it away or put a link in its place: nothing
/// here uses its path again after it is opened. Removed when dropped.
pub struct RootStaging {
    parent: OwnedFd,
    name: String,
    dir: OwnedFd,
}

impl RootStaging {
    pub fn new(parent: &Path, uid: u32, gid: u32) -> Result<RootStaging, String> {
        use nix::fcntl::OFlag;
        let parent_fd = as_person(uid, gid, || {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
            crate::sandbox::open_dir_nofollow(parent, false)
        })?;
        let name = random_name()?;
        let err = |e: nix::errno::Errno| format!("{}: {e}", parent.join(&name).display());
        nix::sys::stat::mkdirat(Some(parent_fd.as_raw_fd()), name.as_str(), nix::sys::stat::Mode::from_bits_truncate(0o700)).map_err(err)?;
        let fd = nix::fcntl::openat(Some(parent_fd.as_raw_fd()), name.as_str(), OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC, nix::sys::stat::Mode::empty())
            .map_err(err)?;
        let dir = unsafe { OwnedFd::from_raw_fd(fd) };
        // (what was opened is what was made: ours, closed to everyone else)
        let st = nix::sys::stat::fstat(dir.as_raw_fd()).map_err(err)?;
        if st.st_uid != nix::unistd::geteuid().as_raw() || st.st_mode & 0o7777 != 0o700 {
            return Err(err(nix::errno::Errno::EPERM));
        }
        Ok(RootStaging { parent: parent_fd, name, dir })
    }

    /// The folder through its descriptor: the same one whatever happened to its path. For this process, and for the
    /// folder a child starts in (`Command::current_dir`, entered before the descriptor closes).
    pub fn path(&self) -> PathBuf {
        fd_path(&self.dir)
    }

    /// A folder inside it, opened.
    pub fn open(&self, name: &str) -> Result<OwnedFd, String> {
        use nix::fcntl::OFlag;
        nix::fcntl::openat(Some(self.dir.as_raw_fd()), name, OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC, nix::sys::stat::Mode::empty())
            .map(|fd| unsafe { OwnedFd::from_raw_fd(fd) })
            .map_err(|e| format!("{name}: {e}"))
    }
}

impl Drop for RootStaging {
    fn drop(&mut self) {
        for e in std::fs::read_dir(self.path()).into_iter().flatten().flatten() {
            let _ = if e.file_type().is_ok_and(|t| t.is_dir()) { std::fs::remove_dir_all(e.path()) } else { std::fs::remove_file(e.path()) };
        }
        // (only an empty folder goes: another one put under this name keeps what it has)
        let _ = nix::unistd::unlinkat(Some(self.parent.as_raw_fd()), self.name.as_str(), nix::unistd::UnlinkatFlags::RemoveDir);
    }
}

/// Opens `path` (a folder) beneath `root`, refusing whatever leads out of it: a disk of another system can hold links,
/// and an absolute one would lead to this computer's own files.
pub fn open_beneath(root: &Path, path: &Path) -> Result<OwnedFd, String> {
    use nix::fcntl::{openat2, OFlag, OpenHow, ResolveFlag};
    let err = |e: String| format!("{}: {e}", path.display());
    let r = std::fs::File::open(root).map_err(|e| err(e.to_string()))?;
    let rel = path.strip_prefix(root).map_err(|e| err(e.to_string()))?;
    openat2(r.as_raw_fd(), rel, OpenHow::new().flags(OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC).resolve(ResolveFlag::RESOLVE_BENEATH))
        .map(|fd| unsafe { OwnedFd::from_raw_fd(fd) })
        .map_err(|e| err(e.to_string()))
}

/// Lets a child keep `fd` open under the same number (only that child: it is undone in no other one).
pub fn inherit(cmd: &mut std::process::Command, fd: &OwnedFd) -> PathBuf {
    use std::os::unix::process::CommandExt;
    let n = fd.as_raw_fd();
    unsafe {
        cmd.pre_exec(move || if libc::fcntl(n, libc::F_SETFD, 0) < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) });
    }
    fd_path(fd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, MetadataExt};

    fn me() -> (u32, u32) {
        (nix::unistd::getuid().as_raw(), nix::unistd::getgid().as_raw())
    }

    #[test]
    fn a_folder_of_the_person_is_new_private_and_unguessable() {
        let d = tempfile::tempdir().unwrap();
        let parent = d.path().join("estado/copias");
        let (a, b) = (new_person_dir(&parent, me().0, me().1).unwrap(), new_person_dir(&parent, me().0, me().1).unwrap());
        assert_ne!(a, b);
        let md = std::fs::metadata(&a).unwrap();
        assert_eq!((md.uid(), md.mode() & 0o777), (me().0, 0o700));
        assert!(!a.display().to_string().contains(&std::process::id().to_string()), "no pid in the name");
        remove_person_dir(&a, me().0, me().1);
        assert!(!a.exists() && b.exists());
    }

    #[test]
    fn a_staging_folder_is_not_made_through_a_link() {
        let d = tempfile::tempdir().unwrap();
        let real = std::fs::canonicalize(d.path()).unwrap();
        std::fs::create_dir_all(real.join("alvo")).unwrap();
        symlink(real.join("alvo"), real.join("importar")).unwrap();
        assert!(RootStaging::new(&real.join("importar"), me().0, me().1).is_err());
        assert_eq!(std::fs::read_dir(real.join("alvo")).unwrap().count(), 0);
    }

    /// The folder moved away and a link put in its place while it is used: what is written goes to the folder, and the
    /// removal at the end touches nothing of where the link leads.
    #[test]
    fn a_staging_folder_swapped_for_a_link_changes_nothing_elsewhere() {
        let d = tempfile::tempdir().unwrap();
        let real = std::fs::canonicalize(d.path()).unwrap();
        std::fs::create_dir_all(real.join("alvo/conteudo")).unwrap();
        std::fs::write(real.join("alvo/conteudo/fica"), "x").unwrap();
        let st = RootStaging::new(&real.join("importar"), me().0, me().1).unwrap();
        let place = real.join("importar").join(&st.name);
        std::fs::rename(&place, real.join("importar/longe")).unwrap();
        symlink(real.join("alvo"), &place).unwrap();
        std::fs::create_dir(st.path().join("novo")).unwrap();
        let o = std::process::Command::new("pwd").arg("-P").current_dir(st.path()).output().unwrap();
        assert!(String::from_utf8_lossy(&o.stdout).trim().ends_with("importar/longe"), "{o:?}");
        assert!(real.join("importar/longe/novo").is_dir());
        drop(st);
        assert!(real.join("alvo/conteudo/fica").exists() && !real.join("alvo/novo").exists());
        assert_eq!(std::fs::read_dir(real.join("importar/longe")).unwrap().count(), 0);
    }

    #[test]
    fn what_leads_out_of_the_other_disk_is_not_opened() {
        let d = tempfile::tempdir().unwrap();
        let disk = d.path().join("disco");
        std::fs::create_dir_all(disk.join("home/ana/Docs")).unwrap();
        std::fs::create_dir_all(d.path().join("fora")).unwrap();
        symlink("Docs", disk.join("home/ana/Documentos")).unwrap();
        symlink(d.path().join("fora"), disk.join("home/ana/Imagens")).unwrap();
        symlink("../../../fora", disk.join("home/ana/Videos")).unwrap();
        assert!(open_beneath(&disk, &disk.join("home/ana/Docs")).is_ok());
        assert!(open_beneath(&disk, &disk.join("home/ana/Documentos")).is_ok(), "a link inside the disk is fine");
        assert!(open_beneath(&disk, &disk.join("home/ana/Imagens")).is_err());
        assert!(open_beneath(&disk, &disk.join("home/ana/Videos")).is_err());
    }
}
