//! Rewriting a file of the person's (a setting, a state) so that a reader sees the old one or the new one, never half of
//! one, and a write that fails leaves the old one as it was.
//!
//! [`replace`] takes what `std::fs::write` takes and goes wherever a whole file is written again. Logs that only grow are
//! not for it.

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{Error, ErrorKind, Result, Write};
use std::marker::PhantomData;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{fchown, DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Writes a setting: a temporary file in the same folder, on the disk before it takes the name. The file keeps its mode,
/// owner and access list, and a link to it stays a link (the file it leads to is the one replaced). What cannot be kept, or a file the
/// person made read-only, is an error, and nothing changes.
pub fn replace(path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> Result<()> {
    write(path.as_ref(), bytes.as_ref(), true, false, None)
}

/// [`replace`] for a secret: only its owner reads the file, whatever mode it had.
pub fn replace_private(path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> Result<()> {
    write(path.as_ref(), bytes.as_ref(), true, true, None)
}

/// The same for a state written often, or that can be made again (a counter, a cache): whole to every reader, without the
/// wait for the disk. A power cut may bring back an older one.
pub fn replace_state(path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> Result<()> {
    write(path.as_ref(), bytes.as_ref(), false, false, None)
}

/// [`replace`], for settings that were read, changed and are written back: when what is there cannot be read (so it is not
/// in `bytes`), a copy stays beside it first (`<name>.ilegivel`, see [`put_aside`]). Without the copy nothing is written.
pub fn replace_read(path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> Result<()> {
    replace_read_as::<Map<String, Value>>(path, bytes)
}

/// The same for a file its reader takes as a `T` (a list, a struct): one that is not a `T` was not read either.
pub fn replace_read_as<T: DeserializeOwned>(path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> Result<()> {
    let path = path.as_ref();
    match std::fs::read(path) {
        Ok(old) if serde_json::from_slice::<T>(&old).is_err() => put_aside(path, &old)?,
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    replace(path, bytes)
}

/// Keeps a copy of a file that could not be read: `<name>.ilegivel`, then `<name>.ilegivel-2`… An earlier copy is never
/// written over (the same contents are kept once), and only the owner reads one, whatever the file allowed: what is in it
/// could not be looked at.
fn put_aside(path: &Path, bytes: &[u8]) -> Result<()> {
    for n in 1u32.. {
        let mut aside = path.as_os_str().to_owned();
        aside.push(if n == 1 { ".ilegivel".to_string() } else { format!(".ilegivel-{n}") });
        match OpenOptions::new().write(true).create_new(true).mode(0o600).open(&aside) {
            Ok(mut f) => {
                let done = f.write_all(bytes).and_then(|()| f.sync_all());
                if done.is_err() {
                    let _ = std::fs::remove_file(&aside);
                }
                return done;
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                if std::fs::read(&aside).is_ok_and(|b| b == bytes) {
                    return std::fs::set_permissions(&aside, std::fs::Permissions::from_mode(0o600));
                }
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

/// Held while a file is read, changed and written back, so that two processes (or two threads) doing so do not lose one's
/// change. Who already holds it in this thread gets it again at once.
pub struct Lock {
    file: Option<File>,
    at: PathBuf,
    // (what is held is remembered by the thread: it stays in it)
    _here: PhantomData<*const ()>,
}

thread_local! {
    static HELD: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
}

impl Drop for Lock {
    fn drop(&mut self) {
        if self.file.take().is_some() {
            let _ = HELD.try_with(|h| h.borrow_mut().retain(|p| *p != self.at));
        }
    }
}

/// How long a change waits for whoever has the lock: a change takes milliseconds, and a program that holds it and does not let
/// go must not stop the others for good.
const WAIT: Duration = Duration::from_secs(2);
/// The same for the secrets: many connectors may keep theirs at once, and nobody else reaches their lock.
const SECRETS_WAIT: Duration = Duration::from_secs(20);

/// The lock of a file (`<name>.lock` beside it), waiting up to 2 s for whoever has it ([`ErrorKind::TimedOut`] then). Its
/// folder is made when it is not there. Without the lock the change must not be made: it would undo somebody else's.
pub fn lock(path: impl AsRef<Path>) -> Result<Lock> {
    lock_at(beside(path.as_ref())?, WAIT)?.ok_or_else(busy)
}

/// [`lock`] without any wait, for the thread of a screen: `None` while somebody else has it.
pub fn try_lock(path: impl AsRef<Path>) -> Result<Option<Lock>> {
    lock_at(beside(path.as_ref())?, Duration::ZERO)
}

fn busy() -> Error {
    Error::new(ErrorKind::TimedOut, "another program is using the file")
}

fn beside(path: &Path) -> Result<PathBuf> {
    let path = behind_links(path)?;
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let mut at = path.into_os_string();
    at.push(".lock");
    Ok(at.into())
}

fn lock_at(at: PathBuf, wait: Duration) -> Result<Option<Lock>> {
    if HELD.with(|h| h.borrow().contains(&at)) {
        return Ok(Some(Lock { file: None, at, _here: PhantomData }));
    }
    let until = Instant::now() + wait;
    let f = OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(&at)?;
    // SAFETY: flock on a descriptor `f` owns.
    while unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        match Error::last_os_error() {
            e if e.kind() == ErrorKind::Interrupted => {}
            e if e.kind() != ErrorKind::WouldBlock => return Err(e),
            _ if Instant::now() >= until => return Ok(None),
            _ => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    HELD.with(|h| h.borrow_mut().push(at.clone()));
    Ok(Some(Lock { file: Some(f), at, _here: PhantomData }))
}

/// A file of secrets, a JSON object. What its changes leave on the disk besides it (the lock, the temporary file, which has
/// every secret) is in a folder of its own, `<name>.d`, that can be protected by name before anything is in it.
pub struct Secrets {
    file: PathBuf,
    room: PathBuf,
}

impl Secrets {
    pub fn at(file: impl Into<PathBuf>) -> Secrets {
        let file = file.into();
        let mut room = file.clone().into_os_string();
        room.push(".d");
        Secrets { file, room: room.into() }
    }

    fn lock(&self) -> Result<Lock> {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&self.room)?;
        std::fs::set_permissions(&self.room, std::fs::Permissions::from_mode(0o700))?;
        lock_at(self.room.join("lock"), SECRETS_WAIT)?.ok_or_else(busy)
    }

    /// Reads, changes and writes the secrets, one at a time among every process. Secrets that cannot be read are an error,
    /// and nothing is written over them.
    pub fn change<T>(&self, f: impl FnOnce(&mut Map<String, Value>) -> T) -> Result<T> {
        let _lock = self.lock()?;
        self.clean();
        let mut m = match read_json(&self.file)? {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        };
        let r = f(&mut m);
        write(&self.file, &serde_json::to_vec_pretty(&m)?, true, true, Some(&self.room))?;
        Ok(r)
    }

    /// Takes away what a change cut in the middle (the process killed, a power cut) left behind: to call at the start.
    pub fn sweep(&self) -> Result<()> {
        if !self.room.exists() && !self.file.with_extension("tmp").exists() {
            return Ok(());
        }
        let _lock = self.lock()?;
        self.clean();
        Ok(())
    }

    /// (with the lock held nobody is writing: every temporary file is a leftover; `.tmp` beside the file is the name they
    /// had before)
    fn clean(&self) {
        let left = std::fs::read_dir(&self.room).into_iter().flatten().flatten().map(|e| e.path());
        for p in left.filter(|p| p.extension().is_some_and(|x| x == "tmp")).chain([self.file.with_extension("tmp")]) {
            let _ = std::fs::remove_file(p);
        }
        // (the file is a link to another disk: see `write`)
        let Some((dir, name)) = behind_links(&self.file).ok().filter(|p| *p != self.file).and_then(|p| Some((p.parent()?.to_path_buf(), p.file_name()?.to_owned()))) else {
            return;
        };
        let start = format!(".{}.", name.to_string_lossy());
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with(&start) && n.ends_with(".tmp") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// The JSON object in a file of settings. `None`: there is no file, nothing was ever chosen. An error is a file that is there
/// and cannot be read: what the person chose is unknown, and a privacy or safety choice falls to the safe side.
pub fn read_json(path: impl AsRef<Path>) -> Result<Option<Value>> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let v: Value = serde_json::from_slice(&bytes)?;
    if v.is_object() {
        Ok(Some(v))
    } else {
        Err(Error::new(ErrorKind::InvalidData, "not a JSON object"))
    }
}

/// Where the links at `path` lead, also when nothing is there yet.
fn behind_links(path: &Path) -> Result<PathBuf> {
    let mut p = path.to_path_buf();
    // (as many as the kernel follows)
    for _ in 0..40 {
        match std::fs::read_link(&p) {
            Ok(to) => p = p.parent().unwrap_or(Path::new("")).join(to),
            Err(_) => return Ok(p),
        }
    }
    Err(Error::from_raw_os_error(libc::ELOOP))
}

const ACL: &std::ffi::CStr = c"system.posix_acl_access";

/// The file's access list, when it has one besides its mode.
fn access_list(f: &File) -> Result<Option<Vec<u8>>> {
    let mut v = vec![0u8; 4096];
    // SAFETY: the buffer is `v`, with its length.
    let n = unsafe { libc::fgetxattr(f.as_raw_fd(), ACL.as_ptr(), v.as_mut_ptr().cast(), v.len()) };
    if n >= 0 {
        v.truncate(n as usize);
        return Ok(Some(v));
    }
    match Error::last_os_error() {
        e if matches!(e.raw_os_error(), Some(libc::ENODATA | libc::EOPNOTSUPP)) => Ok(None),
        e => Err(e),
    }
}

/// Gives a new file the mode and the access list of the one it replaces, and no other: a list its folder gives to new files
/// is taken off. (With a list, the mode's group bits are the list's mask, not what the group may do: the mode alone would
/// give the group more than it had.)
fn same_access(f: &File, mode: u32, list: Option<Vec<u8>>) -> Result<()> {
    // SAFETY: calls on a descriptor `f` owns; the list is read with its length.
    let done = unsafe {
        match &list {
            Some(l) => libc::fsetxattr(f.as_raw_fd(), ACL.as_ptr(), l.as_ptr().cast(), l.len(), 0),
            None => libc::fremovexattr(f.as_raw_fd(), ACL.as_ptr()),
        }
    };
    if done != 0 {
        let e = Error::last_os_error();
        if list.is_some() || !matches!(e.raw_os_error(), Some(libc::ENODATA | libc::EOPNOTSUPP)) {
            return Err(e);
        }
    }
    f.set_permissions(std::fs::Permissions::from_mode(mode))
}

/// `room`: where the temporary file is made, when not beside the file. A file on another disk than its room (the person keeps
/// hers elsewhere, behind a link) cannot take a name from there: the temporary file is made beside it then.
fn write(path: &Path, bytes: &[u8], sync: bool, private: bool, room: Option<&Path>) -> Result<()> {
    match write_from(path, bytes, sync, private, room) {
        Err(e) if room.is_some() && e.raw_os_error() == Some(libc::EXDEV) => write_from(path, bytes, sync, private, None),
        done => done,
    }
}

fn write_from(path: &Path, bytes: &[u8], sync: bool, private: bool, room: Option<&Path>) -> Result<()> {
    let path = behind_links(path)?;
    let old = match std::fs::metadata(&path) {
        // (a device, as /dev/null: there is nothing to replace)
        Ok(m) if !m.is_file() => return std::fs::write(&path, bytes),
        Ok(m) => {
            // a file she may not write stays as it is, though its folder would let it be replaced
            let f = OpenOptions::new().write(true).open(&path)?;
            let list = if private { None } else { access_list(&f)? };
            Some((m, list))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let name = path.file_name().ok_or_else(|| Error::from(ErrorKind::InvalidInput))?;
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    // (private while it is being written; a new file gets the mode any new file gets)
    let (tmp, mut f) = temporary(room.unwrap_or(dir), name, if private || old.is_some() { 0o600 } else { 0o666 })?;
    let done = (|| {
        f.write_all(bytes)?;
        if let Some((old, list)) = old {
            let new = f.metadata()?;
            if (new.uid(), new.gid()) != (old.uid(), old.gid()) {
                fchown(&f, Some(old.uid()), Some(old.gid()))?;
            }
            same_access(&f, if private { 0o600 } else { old.mode() & 0o7777 }, list)?;
        } else if private {
            same_access(&f, 0o600, None)?;
        }
        if sync {
            f.sync_all()?;
        }
        std::fs::rename(&tmp, &path)
    })();
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    } else if sync {
        // (the new name on the disk too; the file is whole either way)
        let _ = File::open(dir).and_then(|d| d.sync_all());
    }
    done
}

/// A new file of this moment only, hidden, beside the one it will replace. It is only ever created: a file or a link that is
/// already at the name is never written through.
fn temporary(dir: &Path, name: &std::ffi::OsStr, mode: u32) -> Result<(PathBuf, File)> {
    static N: AtomicU64 = AtomicU64::new(0);
    loop {
        let mut tmp = OsString::from(".");
        tmp.push(name);
        tmp.push(format!(".{}-{}.tmp", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let tmp = dir.join(tmp);
        match OpenOptions::new().write(true).create_new(true).mode(mode).open(&tmp) {
            Ok(f) => return Ok((tmp, f)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        v.sort();
        v
    }

    #[test]
    fn a_reader_never_sees_part_of_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("configuracoes.json");
        let whole = |n: usize| serde_json::json!({"n": n, "texto": "x".repeat(200_000 + n)}).to_string();
        replace(&file, whole(0)).unwrap();
        let stop = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            let readers: Vec<_> = (0..3)
                .map(|_| {
                    s.spawn(|| {
                        let mut seen = 0;
                        while !stop.load(Ordering::SeqCst) {
                            let v = read_json(&file).expect("whole").expect("always there");
                            assert_eq!(v["texto"].as_str().unwrap().len(), 200_000 + v["n"].as_u64().unwrap() as usize);
                            seen += 1;
                        }
                        seen
                    })
                })
                .collect();
            for n in 0..200 {
                if n % 2 == 0 { replace(&file, whole(n)) } else { replace_state(&file, whole(n)) }.unwrap();
            }
            stop.store(true, Ordering::SeqCst);
            assert!(readers.into_iter().all(|r| r.join().expect("no reader saw a part") > 0));
        });
        assert_eq!(names(dir.path()), ["configuracoes.json"], "nothing left behind");
    }

    #[test]
    fn a_write_that_fails_keeps_the_old_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.json");
        replace(&file, "velho").unwrap();
        // as a disk that fills up: the child below may write files of one block only
        let exe = std::env::current_exe().unwrap();
        let out = std::process::Command::new("sh")
            .args(["-c", "trap '' XFSZ; ulimit -f 1; exec \"$0\" --exact tests::limited_child --ignored"])
            .arg(exe)
            .env("KALANGO_FILES_LIMITED", &file)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "velho");
        assert_eq!(names(dir.path()), ["a.json"], "the part that was written is gone");
        // a file she made read-only is not replaced behind her back
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).unwrap();
        if unsafe { libc::geteuid() } != 0 {
            assert_eq!(replace(&file, "novo").unwrap_err().kind(), ErrorKind::PermissionDenied);
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "velho");
        }
        assert!(replace(dir.path().join("nao-existe/a.json"), "x").is_err());
    }

    /// The child of the test above.
    #[test]
    #[ignore = "run by a_write_that_fails_keeps_the_old_file, under a limit"]
    fn limited_child() {
        let Some(file) = std::env::var_os("KALANGO_FILES_LIMITED") else { return };
        assert!(replace(file, vec![b'n'; 100_000]).is_err());
    }

    #[test]
    fn mode_owner_and_links_stay() {
        let dir = tempfile::tempdir().unwrap();
        let (real, link) = (dir.path().join("dela"), dir.path().join("link"));
        std::fs::create_dir(&real).unwrap();
        let file = real.join("a.json");
        symlink("dela/a.json", &link).unwrap();
        // a link to a file that is not there yet
        replace(&link, "um").unwrap();
        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "um");
        let plain = dir.path().join("comum");
        std::fs::write(&plain, "").unwrap();
        assert_eq!(file.metadata().unwrap().mode(), plain.metadata().unwrap().mode(), "a new file's mode is any new file's");
        for mode in [0o600, 0o640, 0o664] {
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
            let before = file.metadata().unwrap();
            replace(&link, format!("{mode}")).unwrap();
            let after = file.metadata().unwrap();
            assert!(link.symlink_metadata().unwrap().is_symlink());
            assert_eq!(std::fs::read_to_string(&link).unwrap(), format!("{mode}"));
            assert_eq!((after.mode(), after.uid(), after.gid()), (before.mode(), before.uid(), before.gid()));
            assert_ne!(after.ino(), before.ino(), "another file took the name");
        }
        replace_private(&file, "segredo").unwrap();
        assert_eq!(file.metadata().unwrap().mode() & 0o777, 0o600);
        replace_private(dir.path().join("novo"), "segredo").unwrap();
        assert_eq!(dir.path().join("novo").metadata().unwrap().mode() & 0o777, 0o600);
        // a group that is not the one her new files get, when she has another
        let mut groups = [0; 64];
        let n = unsafe { libc::getgroups(64, groups.as_mut_ptr()) };
        let own = file.metadata().unwrap().gid();
        if let Some(other) = groups[..n.max(0) as usize].iter().find(|g| **g != own) {
            std::os::unix::fs::chown(&file, None, Some(*other)).unwrap();
            replace(&file, "grupo").unwrap();
            assert_eq!(file.metadata().unwrap().gid(), *other);
        }
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        symlink(&b, &a).unwrap();
        symlink(&a, &b).unwrap();
        assert!(replace(&a, "x").is_err(), "a loop of links");
    }

    #[test]
    fn what_could_not_be_read_is_kept_beside() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.json");
        assert!(read_json(&file).unwrap().is_none(), "no file: nothing chosen");
        replace_read(&file, r#"{"a": 1}"#).unwrap();
        replace_read(&file, r#"{"a": 2}"#).unwrap();
        assert_eq!(read_json(&file).unwrap().unwrap()["a"], 2);
        assert_eq!(names(dir.path()), ["a.json"], "read and written: nothing to keep");
        for (half, aside) in [("", "a.json.ilegivel"), (r#"{"a": 1, "b"#, "a.json.ilegivel-2"), ("[]", "a.json.ilegivel-3")] {
            std::fs::write(&file, half).unwrap();
            assert!(read_json(&file).is_err(), "{half:?} is not \"nothing chosen\"");
            replace_read(&file, r#"{"a": 3}"#).unwrap();
            assert_eq!(std::fs::read_to_string(dir.path().join(aside)).unwrap(), half);
            assert_eq!(read_json(&file).unwrap().unwrap()["a"], 3);
        }
    }

    fn mode(p: &Path) -> u32 {
        p.metadata().unwrap().mode() & 0o7777
    }

    /// The copy of what could not be read is hers alone, and the next corruption keeps the first copy.
    #[test]
    fn every_unreadable_version_is_kept_for_the_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.json");
        for (n, had) in [(1, 0o600), (2, 0o664)] {
            std::fs::write(&file, format!("{{\"corte\": {n}, ")).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(had)).unwrap();
            replace_read(&file, "{}").unwrap();
            assert_eq!(mode(&file), had);
        }
        // (the same contents again: kept already)
        std::fs::write(&file, "{\"corte\": 1, ").unwrap();
        replace_read(&file, "{}").unwrap();
        assert_eq!(names(dir.path()), ["a.json", "a.json.ilegivel", "a.json.ilegivel-2"]);
        for (name, n) in [("a.json.ilegivel", 1), ("a.json.ilegivel-2", 2)] {
            let copy = dir.path().join(name);
            assert_eq!((std::fs::read_to_string(&copy).unwrap(), mode(&copy)), (format!("{{\"corte\": {n}, "), 0o600));
        }
    }

    #[test]
    fn a_list_that_is_not_what_its_reader_takes_is_kept_beside() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("favoritas.json");
        let put = |t: &str| replace_read_as::<Vec<String>>(&file, t).unwrap();
        put(r#"["a"]"#);
        put(r#"["a", "b"]"#);
        assert_eq!(names(dir.path()), ["favoritas.json"], "a list that can be read leaves no copy");
        std::fs::write(&file, r#"{"v": ["a", "b"]}"#).unwrap();
        put(r#"["c"]"#);
        assert_eq!(std::fs::read_to_string(dir.path().join("favoritas.json.ilegivel")).unwrap(), r#"{"v": ["a", "b"]}"#);
    }

    /// An access list as the kernel takes it: (tag, rights, id).
    fn acl(entries: &[(u16, u16, u32)]) -> Vec<u8> {
        let mut v = 2u32.to_le_bytes().to_vec();
        for (tag, rights, id) in entries {
            v.extend(tag.to_le_bytes());
            v.extend(rights.to_le_bytes());
            v.extend(id.to_le_bytes());
        }
        v
    }

    fn set_acl(p: &Path, which: &std::ffi::CStr, list: &[u8]) {
        let f = File::open(p).unwrap();
        // SAFETY: the list is read with its length.
        let r = unsafe { libc::fsetxattr(f.as_raw_fd(), which.as_ptr(), list.as_ptr().cast(), list.len(), 0) };
        assert_eq!(r, 0, "{}", Error::last_os_error());
    }

    /// `user:65534:r--`, `group::---`: the group gets nothing after a write either, and the other user still reads.
    #[test]
    fn the_access_list_stays_and_the_group_gets_no_more_than_it_had() {
        const NONE: u32 = u32::MAX;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.json");
        std::fs::write(&file, "1").unwrap();
        let list = acl(&[(1, 6, NONE), (2, 4, 65534), (4, 0, NONE), (0x10, 4, NONE), (0x20, 0, NONE)]);
        set_acl(&file, ACL, &list);
        assert_eq!(mode(&file), 0o640, "the mode shows the mask, not the group");
        replace(&file, "2").unwrap();
        assert_eq!(access_list(&File::open(&file).unwrap()).unwrap(), Some(list));
        assert_eq!(mode(&file), 0o640);
        // a secret: its owner only
        replace_private(&file, "3").unwrap();
        assert_eq!((access_list(&File::open(&file).unwrap()).unwrap(), mode(&file)), (None, 0o600));
        // a folder that gives a list to new files: a file that had none gets none
        let default = acl(&[(1, 7, NONE), (2, 7, 65534), (4, 7, NONE), (0x10, 7, NONE), (0x20, 0, NONE)]);
        set_acl(dir.path(), c"system.posix_acl_default", &default);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o660)).unwrap();
        replace(&file, "4").unwrap();
        assert_eq!((access_list(&File::open(&file).unwrap()).unwrap(), mode(&file)), (None, 0o660));
    }

    /// Several threads reading, changing and writing one file: no change is lost; the same thread takes the lock twice.
    /// A lock somebody does not let go of: a screen knows at once, a change waits for a while and gives up, and neither goes
    /// on without it. Free again, both have it.
    #[test]
    fn a_lock_that_is_held_is_waited_for_only_so_long() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("a.json");
        let (held, is_held) = std::sync::mpsc::channel();
        let (go, gone) = std::sync::mpsc::channel::<()>();
        let g = f.clone();
        let other = std::thread::spawn(move || {
            let l = lock(&g).unwrap();
            held.send(()).unwrap();
            gone.recv().unwrap();
            drop(l);
        });
        is_held.recv().unwrap();
        let t = Instant::now();
        assert!(try_lock(&f).unwrap().is_none());
        assert!(t.elapsed() < Duration::from_millis(500), "{:?}", t.elapsed());
        let t = Instant::now();
        assert_eq!(lock(&f).err().map(|e| e.kind()), Some(ErrorKind::TimedOut));
        assert!(t.elapsed() >= WAIT && t.elapsed() < WAIT * 3, "{:?}", t.elapsed());
        go.send(()).unwrap();
        other.join().unwrap();
        let mine = try_lock(&f).unwrap();
        assert!(mine.is_some() && lock(&f).is_ok(), "free, and again in the same thread");
    }

    /// The secrets behind a link to another disk: kept there, the link stays, and nothing is left beside them.
    #[test]
    fn secrets_on_another_disk_are_kept() {
        let here = tempfile::tempdir().unwrap();
        let there = tempfile::tempdir_in("/dev/shm").unwrap();
        let dev = |p: &Path| std::fs::metadata(p).unwrap().dev();
        assert_ne!(dev(here.path()), dev(there.path()), "this test needs two disks");
        let (link, real) = (here.path().join("cofre.json"), there.path().join("meu.json"));
        std::fs::write(&real, r#"{"a": "1"}"#).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        // (left by a change cut in the middle)
        std::fs::write(there.path().join(".meu.json.1-1.tmp"), "{}").unwrap();
        Secrets::at(&link).change(|m| m.insert("b".into(), Value::from("2"))).unwrap();
        assert_eq!(read_json(&real).unwrap().unwrap(), serde_json::json!({"a": "1", "b": "2"}));
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(names(there.path()), ["meu.json"]);
        assert_eq!(names(&here.path().join("cofre.json.d")), ["lock"]);
        assert_eq!(std::fs::metadata(&real).unwrap().mode() & 0o777, 0o600);
    }

    #[test]
    fn changes_under_the_lock_are_not_lost() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("novo/a.json");
        std::thread::scope(|s| {
            for n in 0..24 {
                let file = &file;
                s.spawn(move || {
                    // (24 in line on a slow disk take more than the 2 s of `lock`: this is about what is written, not the wait)
                    let _outer = lock_at(beside(file).unwrap(), SECRETS_WAIT * 3).unwrap().unwrap();
                    let _again = lock(file).unwrap();
                    let mut v = read_json(file).unwrap().unwrap_or(serde_json::json!({}));
                    v[n.to_string()] = n.into();
                    std::thread::sleep(std::time::Duration::from_millis(1));
                    replace_read(file, v.to_string()).unwrap();
                });
            }
        });
        assert_eq!(read_json(&file).unwrap().unwrap().as_object().unwrap().len(), 24);
        let held = lock(&file).unwrap();
        drop(lock(&file).unwrap());
        assert_eq!(HELD.with(|h| h.borrow().len()), 1, "the second one let go of keeps the first");
        drop(held);
        assert!(HELD.with(|h| h.borrow().is_empty()));
    }

    /// Nothing with a secret in it is ever outside the folder kept for it, and what a killed process left goes away.
    #[test]
    fn what_a_change_of_the_secrets_leaves_is_in_its_own_folder_and_goes_away() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cofre.json");
        let secrets = Secrets::at(&file);
        secrets.sweep().unwrap();
        assert!(names(dir.path()).is_empty(), "nothing is made where there is no vault");
        secrets.change(|m| m.insert("um".into(), "1".into())).unwrap();
        let room = dir.path().join("cofre.json.d");
        assert_eq!((names(dir.path()), names(&room)), (vec!["cofre.json".to_string(), "cofre.json.d".into()], vec!["lock".to_string()]));
        assert_eq!((mode(&room), mode(&file)), (0o700, 0o600));
        for sweep in [true, false] {
            // (a process killed before the rename; and the name an earlier version used)
            let (tmp, _) = temporary(&room, file.file_name().unwrap(), 0o600).unwrap();
            assert_eq!(tmp.parent(), Some(room.as_path()));
            std::fs::write(dir.path().join("cofre.tmp"), "x").unwrap();
            if sweep { secrets.sweep().unwrap() } else { secrets.change(|_| ()).unwrap() }
            assert_eq!((names(dir.path()).len(), names(&room)), (2, vec!["lock".to_string()]));
        }
        // a write in course is in that folder: the file is not replaced when it cannot be made there
        let closed = |m: &mut Map<String, Value>| {
            std::fs::set_permissions(&room, std::fs::Permissions::from_mode(0o500)).unwrap();
            m.clear();
        };
        assert!(secrets.change(closed).is_err());
        assert_eq!(read_json(&file).unwrap().unwrap()["um"], "1");
        std::fs::set_permissions(&room, std::fs::Permissions::from_mode(0o700)).unwrap();
        // (left read-only by the person: not replaced)
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o400)).unwrap();
        assert!(secrets.change(|m| m.clear()).is_err());
        assert_eq!(read_json(&file).unwrap().unwrap()["um"], "1");
    }
}
