//! Rewriting a file of the person's (a setting, a state) so that a reader sees the old one or the new one, never half of
//! one, and a write that fails leaves the old one as it was.
//!
//! [`replace`] takes what `std::fs::write` takes and goes wherever a whole file is written again. Logs that only grow are
//! not for it.

use serde_json::Value;
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{Error, ErrorKind, Result, Write};
use std::os::unix::fs::{fchown, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Writes a setting: a temporary file in the same folder, on the disk before it takes the name. The file keeps its mode and
/// owner, and a link to it stays a link (the file it leads to is the one replaced). What cannot be kept, or a file the
/// person made read-only, is an error, and nothing changes.
pub fn replace(path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> Result<()> {
    write(path.as_ref(), bytes.as_ref(), true, false)
}

/// [`replace`] for a secret: only its owner reads the file, whatever mode it had.
pub fn replace_private(path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> Result<()> {
    write(path.as_ref(), bytes.as_ref(), true, true)
}

/// The same for a state written often, or that can be made again (a counter, a cache): whole to every reader, without the
/// wait for the disk. A power cut may bring back an older one.
pub fn replace_state(path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> Result<()> {
    write(path.as_ref(), bytes.as_ref(), false, false)
}

/// [`replace`], for settings that were read, changed and are written back: when what is there cannot be read (so it is not
/// in `bytes`), a copy stays beside it as `<name>.ilegivel` first. Without the copy nothing is written.
pub fn replace_read(path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> Result<()> {
    let path = path.as_ref();
    if read_json(path).is_err() {
        let mut aside = path.as_os_str().to_owned();
        aside.push(".ilegivel");
        replace(aside, std::fs::read(path)?)?;
    }
    replace(path, bytes)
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

fn write(path: &Path, bytes: &[u8], sync: bool, private: bool) -> Result<()> {
    let path = behind_links(path)?;
    let old = match std::fs::metadata(&path) {
        // (a device, as /dev/null: there is nothing to replace)
        Ok(m) if !m.is_file() => return std::fs::write(&path, bytes),
        Ok(m) => {
            // a file she may not write stays as it is, though its folder would let it be replaced
            OpenOptions::new().write(true).open(&path)?;
            Some(m)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let name = path.file_name().ok_or_else(|| Error::from(ErrorKind::InvalidInput))?;
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    // (private while it is being written; a new file gets the mode any new file gets)
    let (tmp, mut f) = temporary(dir, name, if private || old.is_some() { 0o600 } else { 0o666 })?;
    let done = (|| {
        f.write_all(bytes)?;
        if let Some(old) = &old {
            let new = f.metadata()?;
            if (new.uid(), new.gid()) != (old.uid(), old.gid()) {
                fchown(&f, Some(old.uid()), Some(old.gid()))?;
            }
            f.set_permissions(std::fs::Permissions::from_mode(if private { 0o600 } else { old.mode() & 0o7777 }))?;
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
        for half in ["", r#"{"a": 1, "b"#, "[]"] {
            std::fs::write(&file, half).unwrap();
            assert!(read_json(&file).is_err(), "{half:?} is not \"nothing chosen\"");
            replace_read(&file, r#"{"a": 3}"#).unwrap();
            assert_eq!(std::fs::read_to_string(dir.path().join("a.json.ilegivel")).unwrap(), half);
            assert_eq!(read_json(&file).unwrap().unwrap()["a"], 3);
        }
    }
}
