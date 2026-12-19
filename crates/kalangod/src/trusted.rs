//! What kalangod may run, or let run, as root.
//!
//! The agents run as the person, so anything in a place the person can write (`~/.local/bin`, `/tmp`) may have been put
//! there by one of them. As root, kalangod runs a program only when nobody but root could have chosen or changed it
//! ([`check`]): the file, every folder on the way to it, and every link followed. Because all of that is root's, nobody
//! else can swap the file between the check and the exec, and the answer also holds for scripts, which cannot be run from
//! a descriptor.
//!
//! Not root (a development or test session), kalangod has the caller's own rights and there is nothing to protect here.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

/// The folders programs are looked for in as root: systemd's own default for a service. [`system_path`] leaves out any
/// that others can write.
const FOLDERS: [&str; 6] = ["/usr/local/sbin", "/usr/local/bin", "/usr/sbin", "/usr/bin", "/sbin", "/bin"];

pub fn is_root() -> bool {
    nix::unistd::geteuid().is_root()
}

/// The path is a program only root could have put there. The error is the first thing on the way that is not.
pub fn check(path: &Path) -> Result<(), PathBuf> {
    let md = walk(path, Path::new("/"), 0)?;
    if md.is_file() && md.mode() & 0o111 != 0 { Ok(()) } else { Err(path.to_path_buf()) }
}

/// Follows `path` one name at a time from `top`, as the kernel does, and wants everything it goes through to be `owner`'s
/// and not writable by group or others (a POSIX ACL that lets someone write shows in the group bits). Nothing may lead out
/// of `top`. In production `top` is `/` and `owner` is root; the tests have folders of their own.
fn walk(path: &Path, top: &Path, owner: u32) -> Result<std::fs::Metadata, PathBuf> {
    let names = |p: &Path| -> Vec<OsString> {
        p.components().filter_map(|c| match c {
            Component::Normal(n) => Some(n.to_os_string()),
            Component::ParentDir => Some("..".into()),
            _ => None,
        }).collect()
    };
    let look = |p: &Path| -> Result<std::fs::Metadata, PathBuf> {
        let md = std::fs::symlink_metadata(p).map_err(|_| p.to_path_buf())?;
        // (a link's own mode says nothing: who may replace it is the folder's, already looked at)
        let closed = md.file_type().is_symlink() || md.mode() & 0o022 == 0;
        if md.uid() == owner && closed { Ok(md) } else { Err(p.to_path_buf()) }
    };
    let mut pending: VecDeque<OsString> = names(path.strip_prefix(top).map_err(|_| path.to_path_buf())?).into();
    let (mut at, mut md, mut links) = (top.to_path_buf(), look(top)?, 0);
    while let Some(name) = pending.pop_front() {
        if name == ".." {
            if at != top {
                at.pop();
            } else if top != Path::new("/") {
                return Err(path.to_path_buf());
            }
            md = look(&at)?;
            continue;
        }
        let next = at.join(&name);
        md = look(&next)?;
        if !md.file_type().is_symlink() {
            at = next;
            continue;
        }
        links += 1;
        let target = std::fs::read_link(&next).map_err(|_| next.clone())?;
        if links > 40 {
            return Err(next);
        }
        let rest = if target.is_absolute() {
            at = top.to_path_buf();
            target.strip_prefix(top).map_err(|_| next.clone())?
        } else {
            &target
        };
        for n in names(rest).into_iter().rev() {
            pending.push_front(n);
        }
    }
    Ok(md)
}

/// The search path kalangod gives itself and what it runs as root.
fn system_path() -> OsString {
    let ok = FOLDERS.iter().filter(|d| walk(Path::new(d), Path::new("/"), 0).is_ok_and(|m| m.is_dir()));
    std::env::join_paths(ok).unwrap_or_else(|_| "/usr/sbin:/usr/bin".into())
}

/// The variables of KalangoOS's own that reach kalangod as root: each is data, never a program, a folder of programs or a
/// file kalangod trusts. Every other `KALANGO*` is for development and test sessions, which are not root.
const DATA: [&str; 3] = ["KALANGOD_SOCKET", "KALANGOD_FLUXOS_SCHEMA", "KALANGOD_FLUXOS_AUTORIA"];

/// The variables the system's service keeps from whoever started it. Everything else goes: `LD_*`, `GIO_*`, `GCONV_PATH`,
/// `PYTHONPATH`, `BASH_ENV`, `PERL5LIB` and their like name code that apt, its scripts and the other programs run here
/// would load as root, and `HOME` a folder whose `.dpkg.cfg` may hold commands. As a systemd service none of them is set;
/// this is for a kalangod started from somebody's terminal.
fn kept(name: &str) -> bool {
    DATA.contains(&name) || name.starts_with("LC_")
        || ["LANG", "LANGUAGE", "TZ", "TERM", "NOTIFY_SOCKET", "INVOCATION_ID", "JOURNAL_STREAM", "RUNTIME_DIRECTORY", "STATE_DIRECTORY", "RUST_BACKTRACE"].contains(&name)
}

/// One of kalangod's own variables. The only way they are read here (`clippy.toml`): as root, one of KalangoOS's that is
/// not [`DATA`] is not there, also in the commands that do not go through [`clean_environment`].
#[allow(clippy::disallowed_methods)]
pub fn variable(name: &str) -> Option<OsString> {
    readable(name, is_root()).then(|| std::env::var_os(name)).flatten()
}

pub fn text(name: &str) -> Option<String> {
    variable(name)?.into_string().ok()
}

fn readable(name: &str, root: bool) -> bool {
    !root || !name.starts_with("KALANGO") || DATA.contains(&name)
}

/// As root, leaves only [`kept`] variables and the system's PATH, and the folder kalangod was started in: a program run
/// from the person's home may look for its own files there (Python does). Called before kalangod starts any thread.
#[allow(clippy::disallowed_methods)]
pub fn clean_environment() {
    if !is_root() {
        return;
    }
    for (k, _) in std::env::vars_os() {
        if !k.to_str().is_some_and(kept) {
            std::env::remove_var(k);
        }
    }
    std::env::set_var("PATH", system_path());
    if let Err(e) = std::env::set_current_dir("/") {
        eprintln!("kalangod: /: {e}");
        std::process::exit(1);
    }
}

/// A program named by one of kalangod's own variables (the tests' stand-ins). As root only one that passes [`check`]: no
/// variable turns the system's service into a development one.
pub fn from_variable(name: &str) -> Option<PathBuf> {
    chosen(variable(name).filter(|v| !v.is_empty()).map(PathBuf::from), is_root())
}

fn chosen(p: Option<PathBuf>, root: bool) -> Option<PathBuf> {
    p.filter(|p| if root { safe(p) } else { p.is_file() })
}

fn safe(p: &Path) -> bool {
    check(p).map_err(|why| eprintln!("kalangod: {}: not run: {} can be changed by someone other than root", p.display(), why.display())).is_ok()
}

/// What to run for a program of the system that the tests replace: without root the variable's value as it is (a name is
/// looked for on the PATH), else `program`.
pub fn stand_in(name: &str, program: &str) -> PathBuf {
    if is_root() {
        return from_variable(name).unwrap_or_else(|| program.into());
    }
    variable(name).filter(|v| !v.is_empty()).map_or_else(|| program.into(), PathBuf::from)
}

/// The first of `places` that is a file; as root it must pass [`check`] too.
pub fn first(places: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    first_as(places, is_root())
}

fn first_as(places: impl IntoIterator<Item = PathBuf>, root: bool) -> Option<PathBuf> {
    places.into_iter().find(|p| p.is_file()).filter(|p| !root || safe(p))
}

/// Where a program called `name` would be in each folder of the PATH.
pub fn on_path(name: &str) -> Vec<PathBuf> {
    variable("PATH").map(|p| std::env::split_paths(&p).map(|d| d.join(name)).collect()).unwrap_or_default()
}

/// One of KalangoOS's optional programs: `variable`, then its `system` places, then, only without root, the person's own
/// ~/.local/bin and the PATH.
///
/// These run with the caller's uid, so a planted one would not be root. It would still answer for the real one: kalangod
/// hands it the one-time proof of the call and takes its word on whether the person has to approve.
pub fn optional_program(variable: &str, system: &[&str], name: &str, home: &Path) -> Option<PathBuf> {
    from_variable(variable).or_else(|| installed(system, name, home, is_root()))
}

fn installed(system: &[&str], name: &str, home: &Path, root: bool) -> Option<PathBuf> {
    let found = system.iter().map(PathBuf::from).find(|p| p.is_file());
    if root {
        return found.filter(|p| safe(p));
    }
    found.or_else(|| Some(home.join(".local/bin").join(name)).filter(|p| p.is_file()))
        .or_else(|| on_path(name).into_iter().find(|p| p.is_file()))
}

/// The program an agent asked to run as root (`sistema.executar`), as a full path that passes [`check`]. What the person
/// approved is a name: a file in their own folder could become another between the approval and the exec.
pub fn for_root(program: &str) -> Result<PathBuf, String> {
    let refused = |p: &Path| kalango_i18n::trf("{path} does not run as administrator: the program and every folder above it must belong to root and not be writable by anyone else", &[("path", kalango_i18n::safe_text(&p.display().to_string()))]);
    let p = if program.contains('/') {
        PathBuf::from(program)
    } else {
        std::env::split_paths(&system_path()).map(|d| d.join(program)).find(|p| p.is_file()).ok_or_else(|| format!("{program}: {}", std::io::Error::from_raw_os_error(libc::ENOENT)))?
    };
    if !p.is_absolute() {
        return Err(refused(&p));
    }
    check(&p).map_err(|why| refused(&why))?;
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    fn mode(p: &Path, m: u32) {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
    }

    /// `top/a/b/prog`, all closed to others, owned by whoever runs the test.
    fn tree() -> (tempfile::TempDir, PathBuf, u32) {
        let d = tempfile::tempdir().unwrap();
        let b = d.path().join("a/b");
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(b.join("prog"), "#!/bin/sh\n").unwrap();
        for p in [d.path().to_path_buf(), d.path().join("a"), b.clone(), b.join("prog")] {
            mode(&p, 0o755);
        }
        (d, b.join("prog"), nix::unistd::getuid().as_raw())
    }

    #[test]
    fn the_file_and_every_folder_above_it_are_looked_at() {
        let (d, prog, me) = tree();
        let top = d.path();
        assert!(walk(&prog, top, me).is_ok());
        assert_eq!(walk(&prog, top, me + 1).unwrap_err(), top, "someone else's");
        for p in [prog.clone(), top.join("a/b"), top.join("a"), top.to_path_buf()] {
            for open in [0o775, 0o757, 0o1777] {
                mode(&p, open);
                assert_eq!(walk(&prog, top, me).unwrap_err(), p, "{open:o}");
            }
            mode(&p, 0o755);
        }
        assert!(walk(&prog, top, me).is_ok());
    }

    #[test]
    fn a_link_is_followed_through_folders_that_are_looked_at_too() {
        let (d, _, me) = tree();
        let top = d.path();
        std::fs::create_dir(top.join("bin")).unwrap();
        mode(&top.join("bin"), 0o755);
        symlink("../a/b/prog", top.join("bin/ok")).unwrap();
        symlink(top.join("a/b/prog"), top.join("bin/whole")).unwrap();
        assert!(walk(&top.join("bin/ok"), top, me).is_ok());
        assert!(walk(&top.join("bin/whole"), top, me).is_ok());
        // out of the system, whichever way
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("prog"), "").unwrap();
        symlink(home.path().join("prog"), top.join("bin/out")).unwrap();
        assert_eq!(walk(&top.join("bin/out"), top, me).unwrap_err(), top.join("bin/out"));
        symlink("../../x", top.join("bin/up")).unwrap();
        assert!(walk(&top.join("bin/up"), top, me).is_err());
        // a link's target in a folder others can write
        mode(&top.join("a"), 0o777);
        assert_eq!(walk(&top.join("bin/ok"), top, me).unwrap_err(), top.join("a"));
        mode(&top.join("a"), 0o755);
        symlink("round", top.join("bin/round")).unwrap();
        assert!(walk(&top.join("bin/round"), top, me).is_err(), "a loop ends");
    }

    #[test]
    fn the_system_s_programs_pass_and_the_person_s_do_not() {
        assert_eq!(check(Path::new("/usr/bin/true")), Ok(()));
        assert_eq!(check(Path::new("/bin/sh")), Ok(()), "through links");
        assert!(check(Path::new("/usr/bin")).is_err(), "a folder is not a program");
        let (_d, prog, _) = tree();
        assert!(check(&prog).is_err());
    }

    /// As root: neither the person's ~/.local/bin, nor the PATH, nor a variable naming a file of theirs.
    #[test]
    fn root_does_not_look_in_the_person_s_folders() {
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join(".local/bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("kalango-x"), "#!/bin/sh\n").unwrap();
        mode(&bin.join("kalango-x"), 0o755);
        let none = ["/usr/lib/kalango/kalango-x"];
        assert_eq!(installed(&none, "kalango-x", home.path(), true), None);
        assert_eq!(installed(&none, "kalango-x", home.path(), false), Some(bin.join("kalango-x")), "a development session");
        assert_eq!(installed(&none, "true", home.path(), true), None, "nor the PATH");
        assert_eq!(installed(&["/usr/bin/true"], "true", home.path(), true), Some("/usr/bin/true".into()));
        assert_eq!(chosen(Some(bin.join("kalango-x")), true), None);
        assert_eq!(chosen(Some(bin.join("kalango-x")), false), Some(bin.join("kalango-x")));
        assert_eq!(chosen(Some("/usr/bin/true".into()), true), Some("/usr/bin/true".into()));
    }

    /// Found next to kalangod or on the PATH: the same rule (`navegador::moli`).
    #[test]
    fn the_first_one_found_must_be_root_s_too() {
        let (_d, prog, _) = tree();
        let places = || vec!["/nao/existe".into(), prog.clone(), "/usr/bin/true".into()];
        assert_eq!(first_as(places(), false), Some(prog.clone()));
        assert_eq!(first_as(places(), true), None, "not the next one: something is wrong there");
        assert_eq!(first_as(vec!["/usr/bin/true".into()], true), Some("/usr/bin/true".into()));
    }

    /// No file of kalangod but this one reads a variable or takes a program from one. (`clippy.toml` refuses the calls;
    /// this one also sees a program built from what [`variable`] gives.)
    #[test]
    fn no_other_file_takes_a_program_from_a_variable() {
        fn files(d: &Path, out: &mut Vec<PathBuf>) {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() { files(&p, out) } else if p.extension().is_some_and(|x| x == "rs") { out.push(p) }
            }
        }
        let (mut all, mut wrong) = (Vec::new(), Vec::new());
        files(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut all);
        assert!(all.len() > 30, "{}", all.len());
        for f in all.iter().filter(|f| !f.ends_with("trusted.rs")) {
            let text = std::fs::read_to_string(f).unwrap();
            let lines: Vec<&str> = text.lines().collect();
            for (i, l) in lines.iter().enumerate() {
                let reads = (l.contains("env::var(") || l.contains("env::var_os(") || l.contains("env::vars")) && !(i > 0 && lines[i - 1].contains("allow(clippy::disallowed_methods)"));
                let runs = l.contains("command(") && (l.contains("trusted::variable(") || l.contains("trusted::text("));
                if reads || runs {
                    wrong.push(format!("{}:{}: {}", f.display(), i + 1, l.trim()));
                }
            }
        }
        assert!(wrong.is_empty(), "use trusted::from_variable, stand_in or optional_program:\n{}", wrong.join("\n"));
    }

    #[test]
    fn what_an_agent_runs_as_root_is_a_program_of_the_system() {
        assert!(for_root("sh").unwrap().is_absolute());
        assert_eq!(for_root("/usr/bin/true").unwrap(), Path::new("/usr/bin/true"));
        let (_d, prog, _) = tree();
        assert!(for_root(prog.to_str().unwrap()).unwrap_err().contains("administrator"));
        for bad in ["./true", "../usr/bin/true", "kalango-nao-existe", ""] {
            assert!(for_root(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn variables_that_name_code_are_not_kept() {
        for bad in ["LD_PRELOAD", "LD_LIBRARY_PATH", "LD_AUDIT", "GI_TYPELIB_PATH", "GIO_EXTRA_MODULES", "GCONV_PATH", "PYTHONPATH", "PERL5LIB", "BASH_ENV", "ENV",
            "HOME", "PATH", "XDG_CONFIG_HOME", "DBUS_SYSTEM_BUS_ADDRESS", "APT_CONFIG", "DPKG_ROOT"] {
            assert!(!kept(bad), "{bad}");
        }
        for bad in ["KALANGO_FLATPAK", "KALANGOD_MOLI", "KALANGO_VIRTUALDESK", "KALANGO_FLUXOSD", "KALANGO_REMOTE", "KALANGO_GPGV", "KALANGO_CRAFT_CATALOGO",
            "KALANGO_POWER_SUPPLY", "KALANGOD_IMPORTAR_RAIZ", "KALANGOD_RUNTIME_BASE", "KALANGO_QUALQUER"] {
            assert!(!kept(bad) && !readable(bad, true) && readable(bad, false), "{bad}");
        }
        for good in ["LANG", "LC_ALL", "KALANGOD_SOCKET", "NOTIFY_SOCKET"] {
            assert!(kept(good), "{good}");
        }
        let path = system_path();
        assert!(std::env::split_paths(&path).all(|d| FOLDERS.iter().any(|f| d == Path::new(f))), "{path:?}");
        assert!(std::env::split_paths(&path).any(|d| d == Path::new("/usr/bin")), "{path:?}");
    }
}
