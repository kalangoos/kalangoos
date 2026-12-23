//! What the guest leaves in the system's other services (guest.rs): networks saved in NetworkManager, disk images attached
//! by udisks, what the accounts service keeps, documents waiting to print, and keys in the kernel.

use crate::guest::NAME;
use crate::tools::exec;
use kalango_i18n::{tr, trf};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn is_active(unit: &str) -> bool {
    exec("systemctl", &["is-active", "--quiet", unit]).is_ok()
}

/// The entries of a folder that may not be there.
fn entries(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let list = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        l => l.map_err(|e| format!("{}: {e}", dir.display()))?,
    };
    list.map(|e| e.map(|e| e.path()).map_err(|e| format!("{}: {e}", dir.display()))).collect()
}

/// Removes a file; whether there was one.
fn remove(p: &Path) -> Result<bool, String> {
    match std::fs::remove_file(p) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{}: {e}", p.display())),
    }
}

// ---------------------------------------------------------------- networks

/// What to do with a connection, by its `connection.permissions`.
#[derive(Debug, PartialEq)]
enum Fate {
    Stays,
    Goes,
    /// also another person's: it stays, only for them. (The guest cannot make one like this: NetworkManager asks for an
    /// administrator as soon as somebody else is named. So it was made by one, and for that person.)
    OnlyFor(Vec<String>),
}

/// `list`: `user:NAME` entries, separated by commas (nmcli) or semicolons (the files), each maybe ended by a colon.
fn fate(list: &str) -> Fate {
    let all: Vec<&str> = list.split([',', ';']).map(str::trim).filter(|e| !e.is_empty()).collect();
    let (guest, rest): (Vec<&str>, Vec<&str>) = all.into_iter().partition(|e| e.strip_prefix("user:").map(|n| n.trim_end_matches(':')) == Some(NAME));
    match (guest.is_empty(), rest.is_empty()) {
        (true, _) => Fate::Stays,
        (_, true) => Fate::Goes,
        _ => Fate::OnlyFor(rest.into_iter().map(str::to_string).collect()),
    }
}

/// The connections of the guest that NetworkManager has: (uuid, what to do). None: it does not answer.
fn connections() -> Option<Vec<(String, Fate)>> {
    let list = || crate::redes::nmcli_saida(&["-t", "-f", "UUID", "connection", "show"]).map(|o| o.lines().map(str::to_string).collect::<Vec<_>>());
    let mut out = Vec::new();
    for uuid in list()? {
        match crate::redes::nmcli_saida(&["-g", "connection.permissions", "connection", "show", "uuid", &uuid]) {
            Some(p) => match fate(&crate::redes::campos(p.trim()).join(":")) {
                Fate::Stays => {}
                f => out.push((uuid, f)),
            },
            // (one that went away meanwhile is not one that cannot be read)
            None if list()?.contains(&uuid) => return None,
            None => {}
        }
    }
    Some(out)
}

/// The networks only the guest could use, with their passwords, go.
pub fn forget_connections() -> Result<(), String> {
    if let Some(theirs) = connections() {
        let nmcli = crate::redes::nmcli().display().to_string();
        let mut wrong = String::new();
        for (uuid, f) in &theirs {
            let r = match f {
                Fate::OnlyFor(rest) => exec(&nmcli, &["-w", "10", "connection", "modify", "uuid", uuid, "connection.permissions", &rest.join(",")]),
                _ => exec(&nmcli, &["-w", "10", "connection", "delete", "uuid", uuid]),
            };
            wrong = r.err().unwrap_or(wrong);
        }
        // (what it has now, not what it answered)
        match connections() {
            Some(left) if left.is_empty() => return Ok(()),
            Some(left) => return Err(trf("a network of the guest is still saved ({uuid}): {e}", &[("uuid", left[0].0.clone()), ("e", wrong)])),
            None => {}
        }
    }
    // it is off, or not installed, or does not answer: the files it reads when it starts
    let answers = !is_active("NetworkManager.service");
    forget_connection_files(Path::new("/"))?;
    match answers {
        true => Ok(()),
        // (what it has in memory is not in the files)
        false => Err(tr("NetworkManager does not answer, and it may still have a network of the guest").into()),
    }
}

/// The same in the files, below `root`: NetworkManager's own, and netplan's, where Ubuntu's NetworkManager writes them (one
/// file for each connection, `90-NM-UUID.yaml`; what is in /run is made again from them).
fn forget_connection_files(root: &Path) -> Result<(), String> {
    for dir in ["etc/NetworkManager/system-connections", "run/NetworkManager/system-connections", "etc/netplan", "run/netplan"] {
        for f in entries(&root.join(dir))? {
            if !f.symlink_metadata().is_ok_and(|m| m.is_file()) {
                continue;
            }
            let bytes = std::fs::read(&f).map_err(|e| format!("{}: {e}", f.display()))?;
            let text = String::from_utf8_lossy(&bytes);
            let netplan = dir.ends_with("netplan");
            let key = if netplan { "connection.permissions:" } else { "permissions=" };
            // (each line with what it says of the permissions)
            let judged: Vec<(&str, Fate)> = text.lines().map(|l| (l, l.trim_start().strip_prefix(key).map_or(Fate::Stays, |v| fate(v.trim().trim_matches(['"', '\'']))))).collect();
            if judged.iter().all(|(_, f)| *f == Fate::Stays) {
                continue;
            }
            let own = !netplan || f.file_name().is_some_and(|n| n.as_bytes().starts_with(b"90-NM-"));
            if own && judged.iter().any(|(_, f)| *f == Fate::Goes) {
                remove(&f)?;
                continue;
            }
            if judged.iter().any(|(_, f)| *f == Fate::Goes) {
                // a file written by hand, with other connections in it: only NetworkManager takes one out
                return Err(trf("{file} has a network of the guest among others, and NetworkManager is off", &[("file", f.display().to_string())]));
            }
            let new: String = judged.iter().map(|(l, f)| match f {
                Fate::OnlyFor(rest) => {
                    let (before, _) = l.split_once(key).unwrap_or((l, ""));
                    let list: String = rest.iter().map(|r| format!("{r};")).collect();
                    if netplan { format!("{before}{key} \"{list}\"\n") } else { format!("{before}{key}{list}\n") }
                }
                _ => format!("{l}\n"),
            }).collect();
            kalango_files::replace_private(&f, new).map_err(|e| format!("{}: {e}", f.display()))?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- disk images

/// The loop devices the guest attached: by what udisks wrote down, and where it says nothing, by whose the image is.
/// (Before the guest's files go: a removed image has no owner to ask about, and would stay on the disk while attached.)
pub fn loops_of(sys_block: &Path, uid: u32, set_up_by: impl Fn(&str) -> Option<u32>) -> Vec<String> {
    use std::os::unix::fs::MetadataExt;
    let near = [format!("/home/{NAME}"), format!("/run/user/{uid}"), format!("/run/media/{NAME}"), format!("/media/{NAME}")];
    entries(sys_block).unwrap_or_default().into_iter().filter_map(|d| {
        let name = d.file_name()?.to_str().filter(|n| n.starts_with("loop"))?.to_string();
        let image = std::fs::read(d.join("loop/backing_file")).ok()?;
        let image = Path::new(std::ffi::OsStr::from_bytes(image.strip_suffix(b"\n").unwrap_or(&image)));
        let theirs = near.iter().any(|n| image.starts_with(n)) || match set_up_by(&name) {
            Some(who) => who == uid,
            None => image.symlink_metadata().is_ok_and(|m| m.uid() == uid),
        };
        theirs.then_some(name)
    }).collect()
}

/// Who asked udisks for a loop device.
pub fn set_up_by(name: &str) -> Option<u32> {
    let path = format!("/org/freedesktop/UDisks2/block_devices/{name}");
    exec("busctl", &["--system", "--timeout=5", "get-property", "org.freedesktop.UDisks2", &path, "org.freedesktop.UDisks2.Loop", "SetupByUID"])
        .ok()?.trim().strip_prefix("u ")?.parse().ok()
}

pub fn detach_loops(names: &[String]) -> Result<(), String> {
    const LOOP_CLR_FD: u32 = 0x4C01;
    let sys = |n: &str| Path::new("/sys/block").join(n);
    for n in names {
        // an encrypted image the guest opened holds the device, itself or one of its partitions
        let parts = entries(&sys(n)).unwrap_or_default().into_iter().filter(|p| p.file_name().is_some_and(|f| f.as_bytes().starts_with(n.as_bytes())));
        for holder in [sys(n)].into_iter().chain(parts).flat_map(|p| entries(&p.join("holders")).unwrap_or_default()) {
            if let Ok(mapped) = std::fs::read_to_string(holder.join("dm/name")) {
                let _ = exec("dmsetup", &["remove", "--retry", mapped.trim()]);
            }
        }
        if let Ok(f) = std::fs::File::open(Path::new("/dev").join(n)) {
            // SAFETY: LOOP_CLR_FD takes no argument; a device with nothing attached only gives an error. (One still in use lets
            // go by itself when whoever uses it closes it.)
            unsafe { libc::ioctl(std::os::fd::AsRawFd::as_raw_fd(&f), LOOP_CLR_FD as _, 0) };
        }
    }
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        match names.iter().find(|n| sys(n).join("loop/backing_file").exists()) {
            None => return Ok(()),
            Some(n) if Instant::now() > end => return Err(trf("a disk image of the guest is still attached ({device})", &[("device", n.clone())])),
            Some(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

// ---------------------------------------------------------------- the accounts service

/// The photo and the choices (language, session) kept for the account; whether there were choices.
fn remove_account_files(base: &Path) -> Result<bool, String> {
    let photo = base.join("icons").join(NAME);
    // (and the one being written, if that stopped in the middle: `usuarios.foto`)
    remove(&photo.with_extension("novo"))?;
    remove(&photo)?;
    remove(&base.join("users").join(NAME))
}

pub fn forget_account_service() -> Result<(), String> {
    const SERVICE: &str = "accounts-daemon.service";
    // (the service keeps what it read, and would write it back)
    if remove_account_files(Path::new("/var/lib/AccountsService"))? && is_active(SERVICE) {
        exec("systemctl", &["restart", SERVICE])?;
    }
    Ok(())
}

// ---------------------------------------------------------------- printing

/// The control files (`cNNNNN`) of the guest's jobs in CUPS's spool. They are root's, with the documents (`dNNNNN-NNN`)
/// beside them; whose each is, is in the control file, an IPP message: the attribute's name, two bytes with the length of its
/// value, and the value.
fn print_jobs(spool: &Path) -> Result<Vec<PathBuf>, String> {
    const OWNER: &[u8] = b"job-originating-user-name";
    let mut out = Vec::new();
    for f in entries(spool)? {
        let number = f.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_prefix('c')).unwrap_or("");
        if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let b = std::fs::read(&f).map_err(|e| format!("{}: {e}", f.display()))?;
        let value = b.windows(OWNER.len()).position(|w| w == OWNER).and_then(|i| {
            let rest = &b[i + OWNER.len()..];
            let n = u16::from_be_bytes([*rest.first()?, *rest.get(1)?]) as usize;
            rest.get(2..2 + n)
        });
        if value == Some(NAME.as_bytes()) {
            out.push(f);
        }
    }
    Ok(out)
}

fn remove_print_jobs(spool: &Path) -> Result<(), String> {
    for control in print_jobs(spool)? {
        let documents = control.file_name().map(|n| format!("d{}-", &n.to_string_lossy()[1..])).unwrap_or_default();
        for f in entries(spool)?.into_iter().filter(|f| f.file_name().is_some_and(|n| n.as_bytes().starts_with(documents.as_bytes()))) {
            remove(&f)?;
        }
        // (last: while it is there, a cleaning that stopped in the middle finds the job again)
        remove(&control)?;
    }
    Ok(())
}

/// The documents the guest sent to print, waiting or already printed (CUPS keeps them for a day).
pub fn forget_print_jobs() -> Result<(), String> {
    const SERVICE: &str = "cups.service";
    let spool = Path::new("/var/spool/cups");
    if print_jobs(spool)?.is_empty() {
        return Ok(());
    }
    // (CUPS takes them away itself, also from the printer's queue)
    let _ = exec("timeout", &["20", "cancel", "-a", "-x", "-u", NAME]);
    if print_jobs(spool)?.is_empty() {
        return Ok(());
    }
    let running = is_active(SERVICE);
    if running {
        exec("systemctl", &["stop", SERVICE])?;
    }
    let r = remove_print_jobs(spool);
    if running {
        exec("systemctl", &["start", SERVICE])?;
    }
    r
}

// ---------------------------------------------------------------- keys in the kernel

/// Whether asking for a persistent keyring failed because this kernel has none. Anything else may leave one behind.
fn no_persistent_keyrings(errno: i32) -> bool {
    matches!(errno, libc::EOPNOTSUPP | libc::ENOSYS)
}

// (linux/keyctl.h)
const CLEAR: libc::c_long = 7;

/// Empties one of the account's own keyrings, as the account; returns the errno, or 0. (Naming one makes it if it is not
/// there, which takes quota: what was just emptied gives it back a moment later, and until then the kernel says EDQUOT, or
/// ENOKEY. The guest can also have closed one for good, with no permission left: that one stays an error.)
///
/// # Safety
/// For the child of `clear_keys`: it only makes system calls.
unsafe fn empty_ring(ring: libc::c_long) -> i32 {
    let mut tries = 50;
    loop {
        if unsafe { libc::syscall(libc::SYS_keyctl, CLEAR, ring) } == 0 {
            return 0;
        }
        let e = nix::errno::Errno::last_raw();
        tries -= 1;
        if tries == 0 || !matches!(e, libc::EDQUOT | libc::ENOKEY) {
            return e;
        }
        unsafe { libc::usleep(100_000) };
    }
}

/// Empties the keyrings the kernel keeps for a uid, also with no process of theirs: the user's, the user's session's and
/// the persistent one (Kerberos's). A child process does it, and nothing else. The persistent one goes first and as root,
/// which asks for it by uid and holds it in a keyring of its own: as the account, holding it takes room in the account's
/// quota, which the guest can have filled. Only the account itself can empty the other two: the child becomes it.
pub fn clear_keys(uid: u32, gid: u32) -> Result<(), String> {
    const GET_PERSISTENT: libc::c_long = 22;
    const PROCESS: libc::c_long = -2;
    const USER: libc::c_long = -4;
    const USER_SESSION: libc::c_long = -5;
    // SAFETY: `convidado-limpar` has one thread; the child only makes system calls, and ends with _exit
    match unsafe { nix::unistd::fork() }.map_err(|e| e.to_string())? {
        nix::unistd::ForkResult::Child => unsafe {
            let kept = libc::syscall(libc::SYS_keyctl, GET_PERSISTENT, uid as libc::c_long, PROCESS);
            let e = nix::errno::Errno::last_raw();
            if kept < 0 && !no_persistent_keyrings(e) {
                libc::_exit(e);
            }
            if kept >= 0 && libc::syscall(libc::SYS_keyctl, CLEAR, kept) != 0 {
                libc::_exit(nix::errno::Errno::last_raw());
            }
            if libc::setgroups(0, std::ptr::null()) != 0 || libc::setresgid(gid, gid, gid) != 0 || libc::setresuid(uid, uid, uid) != 0 {
                libc::_exit(nix::errno::Errno::last_raw());
            }
            libc::_exit(match empty_ring(USER) {
                0 => empty_ring(USER_SESSION),
                e => e,
            });
        },
        nix::unistd::ForkResult::Parent { child } => match nix::sys::wait::waitpid(child, None) {
            Ok(nix::sys::wait::WaitStatus::Exited(_, 0)) => Ok(()),
            // (an errno fits in an exit code)
            Ok(nix::sys::wait::WaitStatus::Exited(_, e)) => Err(format!("{}: {}", tr("keys of the guest are still in the kernel"), std::io::Error::from_raw_os_error(e))),
            _ => Err(tr("keys of the guest are still in the kernel").into()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_kernel_without_persistent_keyrings_has_none_to_empty() {
        assert!(no_persistent_keyrings(libc::EOPNOTSUPP) && no_persistent_keyrings(libc::ENOSYS));
        for e in [libc::EDQUOT, libc::ENOMEM, libc::EACCES, libc::EPERM, libc::EINVAL, libc::ENOKEY] {
            assert!(!no_persistent_keyrings(e), "{e}");
        }
    }

    fn write(p: PathBuf, b: impl AsRef<[u8]>) -> PathBuf {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, b).unwrap();
        p
    }

    #[test]
    fn a_connection_is_the_guests_only_by_its_exact_name() {
        for (list, f) in [
            ("", Fate::Stays), ("user:ana", Fate::Stays), ("user:convidado2", Fate::Stays), ("user:ana:convidado", Fate::Stays),
            ("user:convidado", Fate::Goes), ("user:convidado:;", Fate::Goes), ("user:convidado,user:convidado", Fate::Goes),
            ("user:convidado,user:ana", Fate::OnlyFor(vec!["user:ana".into()])), ("user:ana:;user:convidado:;", Fate::OnlyFor(vec!["user:ana:".into()])),
        ] {
            assert_eq!(fate(list), f, "{list}");
        }
    }

    #[test]
    fn with_networkmanager_off_the_files_are_looked_at() {
        let d = tempfile::tempdir().unwrap();
        let nm = |f: &str, p: &str| write(d.path().join("etc/NetworkManager/system-connections").join(f), format!("[connection]\nid=Rede\n{p}\n[wifi-security]\npsk=segredo\n"));
        let (guests, anas, both, all) = (nm("a", "permissions=user:convidado:;"), nm("b", "permissions=user:ana:;"), nm("c", "permissions=user:ana:;user:convidado:;"), nm("d", "type=wifi"));
        let plan = |f: &str, p: &str| write(d.path().join("etc/netplan").join(f), format!("network:\n  wifis:\n    NM-1:\n      networkmanager:\n        passthrough:\n          connection.permissions: \"{p}\"\n"));
        let (plan_guests, plan_both) = (plan("90-NM-1.yaml", "user:convidado;"), plan("90-NM-2.yaml", "user:convidado;user:ana;"));
        forget_connection_files(d.path()).unwrap();
        let read = |p: &PathBuf| std::fs::read_to_string(p).unwrap();
        assert!(!guests.exists() && !plan_guests.exists() && anas.exists() && all.exists());
        assert!(read(&both).contains("\npermissions=user:ana:;\n") && read(&both).contains("psk=segredo\n"));
        assert!(read(&plan_both).contains("connection.permissions: \"user:ana;\"\n"));
        // one written by hand cannot be taken apart here: said, not passed over
        let by_hand = plan("01-rede.yaml", "user:convidado;");
        assert!(forget_connection_files(d.path()).unwrap_err().contains("01-rede.yaml") && by_hand.exists());
    }

    #[test]
    fn the_loops_of_the_guest() {
        let d = tempfile::tempdir().unwrap();
        let me = nix::unistd::getuid().as_raw();
        let mine = write(d.path().join("minha.img"), "");
        for (n, image) in [("loop0", "/home/convidado/x.img (deleted)".to_string()), ("loop1", "/home/convidados/x.img".into()), ("loop2", "/tmp/y (deleted)".into()), ("loop3", mine.display().to_string()), ("loop4", mine.display().to_string())] {
            write(d.path().join("block").join(n).join("loop/backing_file"), format!("{image}\n"));
        }
        std::fs::create_dir_all(d.path().join("block/loop5/loop")).unwrap();
        // (loop2: the guest's by what udisks says; loop4: another person attached the guest's file)
        let mut l = loops_of(&d.path().join("block"), me, |n| match n { "loop2" => Some(me), "loop4" => Some(me + 1), _ => None });
        l.sort();
        assert_eq!(l, ["loop0", "loop2", "loop3"]);
    }

    #[test]
    fn the_account_files_and_only_the_guests() {
        let d = tempfile::tempdir().unwrap();
        for f in ["icons/convidado", "icons/convidado.novo", "icons/ana", "users/convidado", "users/ana"] {
            write(d.path().join(f), "");
        }
        assert!(remove_account_files(d.path()).unwrap());
        assert!(!remove_account_files(d.path()).unwrap());
        assert_eq!((entries(&d.path().join("icons")).unwrap().len(), entries(&d.path().join("users")).unwrap().len()), (1, 1));
    }

    #[test]
    fn the_print_jobs_of_the_guest_with_their_documents() {
        let d = tempfile::tempdir().unwrap();
        let job = |n: &str, user: &str| {
            let b = [&b"\x02\x00\x42\x00\x19job-originating-user-name"[..], &(user.len() as u16).to_be_bytes(), user.as_bytes(), b"\x42\x00\x08job-name\x00\x09convidado"].concat();
            write(d.path().join(format!("c{n}")), b);
            write(d.path().join(format!("d{n}-001")), "documento");
        };
        job("00001", "convidado");
        job("00002", "ana");
        job("00003", "convidado2");
        write(d.path().join("d00001-002"), "");
        write(d.path().join("d000012-001"), "");
        assert_eq!(print_jobs(d.path()).unwrap(), [d.path().join("c00001")]);
        remove_print_jobs(d.path()).unwrap();
        let mut left: Vec<String> = entries(d.path()).unwrap().iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, ["c00002", "c00003", "d000012-001", "d00002-001", "d00003-001"]);
        assert!(print_jobs(&d.path().join("nao-existe")).unwrap().is_empty());
    }
}
