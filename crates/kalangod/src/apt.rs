//! apt, as root, with names that came in a call. To apt-get a word it does not know is something else: a regular
//! expression (`lib+c6` installs every package that matches), or, with `-` or `+` at the end, "remove" or "install" it
//! (`x=1.0-` removes x). So a package is a name apt itself knows, whole, and a version one apt lists for it, compared as
//! text; and only a request to remove may remove (`--no-remove`).

use kalango_i18n::trf;
use serde_json::Value;

type Versions<'a> = &'a dyn Fn(&str) -> Vec<String>;

fn words<'v>(args: &'v Value, key: &str) -> Vec<&'v str> {
    args[key].as_array().into_iter().flatten().filter_map(Value::as_str).collect()
}

/// The apt-get arguments of a call. `dry_run`: only what the names look like (a kalangod that changes nothing does not
/// depend on the machine's package lists).
fn command(tool: &str, args: &Value, dry_run: bool) -> Result<Vec<String>, String> {
    let assumed = |_: &str| vec![String::new()];
    if dry_run {
        command_with(tool, args, &assumed, false)
    } else {
        command_with(tool, args, &versions_of, true)
    }
}

fn command_with(tool: &str, args: &Value, versions: Versions, listed: bool) -> Result<Vec<String>, String> {
    let (flags, list): (&[&str], Vec<&str>) = match tool {
        "pacotes.instalar" => (&["install", "-y", "-q", "--no-install-recommends", "--no-remove"], words(args, "nomes")),
        "pacotes.remover" => (&["remove", "-y", "-q"], words(args, "nomes")),
        "pacotes.versoes" => (&["install", "-y", "-q", "--allow-downgrades", "--no-install-recommends", "--no-remove"], words(args, "versoes")),
        "atualizacoes.aplicar" if words(args, "pacotes").is_empty() => (&["upgrade", "-y", "-q", "--no-remove"], vec![]),
        "atualizacoes.aplicar" => (&["install", "-y", "-q", "--only-upgrade", "--no-remove"], words(args, "pacotes")),
        _ => return Err(trf("unknown tool: {name}", &[("name", tool.to_string())])),
    };
    if list.is_empty() && tool != "atualizacoes.aplicar" {
        return Err(trf("invalid name: {v}", &[("v", "\"\"".into())]));
    }
    for v in &list {
        if tool == "pacotes.versoes" {
            let (name, version) = v.split_once('=').ok_or_else(|| trf("use package=version: {v}", &[("v", format!("{v:?}"))]))?;
            let known = package(name, versions)?;
            let looks = version.starts_with(|c: char| c.is_ascii_digit()) && version.chars().all(|c| c.is_ascii_alphanumeric() || ".+-:~".contains(c));
            // (one that really ends in `+` or `-` cannot be written for apt-get, which takes the sign for itself)
            if !looks || version.ends_with(['+', '-']) || listed && !known.iter().any(|k| k == version) {
                return Err(trf("invalid version: {v}", &[("v", format!("{v:?}"))]));
            }
        } else {
            package(v, versions)?;
        }
    }
    let mut out: Vec<String> = flags.iter().map(|f| f.to_string()).collect();
    if !list.is_empty() {
        out.push("--".into());
        out.extend(list.iter().map(|v| v.to_string()));
    }
    Ok(out)
}

/// The versions apt has of the package called exactly `v` (`name` or `name:arch`); an error when there is none, also for
/// a virtual package, which is the name of several.
fn package(v: &str, versions: Versions) -> Result<Vec<String>, String> {
    let (name, arch) = v.split_once(':').map_or((v, None), |(n, a)| (n, Some(a)));
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    let looks = v.len() < 200 && name.len() > 1 && name.starts_with(plain) && name.chars().all(|c| plain(c) || "+-.".contains(c))
        && arch.is_none_or(|a| a.starts_with(plain) && a.ends_with(plain) && a.chars().all(|c| plain(c) || c == '-'));
    let known = if looks { versions(v) } else { vec![] };
    if known.is_empty() {
        return Err(trf("invalid name: {v}", &[("v", format!("{v:?}"))]));
    }
    Ok(known)
}

fn versions_of(name: &str) -> Vec<String> {
    let native = run_program("dpkg", &["--print-architecture".into()]).unwrap_or_default();
    run_program("apt-cache", &["policy".into(), "--".into(), name.into()]).map(|o| policy_versions(&o, name, native.trim())).unwrap_or_default()
}

/// The version table of `name` in what `apt-cache policy` wrote. It also takes its argument as a pattern: only the block
/// with exactly this name counts. (It writes the native architecture's packages, and `all`, without the architecture.)
fn policy_versions(out: &str, name: &str, native: &str) -> Vec<String> {
    let name = name.split_once(':').filter(|(_, a)| *a == native || *a == "all").map_or(name, |(n, _)| n);
    let mut mine = false;
    let mut table = false;
    let mut found = Vec::new();
    for l in out.lines() {
        if !l.starts_with(' ') {
            mine = l.strip_suffix(':') == Some(name);
            table = false;
        } else if l.trim() == "Version table:" {
            table = true;
        } else if mine && table {
            if let Some(v) = l.strip_prefix(" *** ").or_else(|| l.strip_prefix("     ")).filter(|r| !r.starts_with(' ')) {
                found.extend(v.split_whitespace().next().map(str::to_string));
            }
        }
    }
    found
}

/// Runs apt-get with these arguments (from [`command`]).
fn apt_get(args: &[String]) -> Result<String, String> {
    run_program("apt-get", args)
}

fn run_program(program: &str, args: &[String]) -> Result<String, String> {
    let o = kalango_proc::command(program).args(args).env("DEBIAN_FRONTEND", "noninteractive").env("LC_ALL", "C").output().map_err(|e| format!("{program}: {e}"))?;
    if !o.status.success() {
        let verb = args.iter().find(|a| !a.starts_with('-')).map(String::as_str).unwrap_or_default();
        return Err(format!("{program} {verb}: {}", String::from_utf8_lossy(&o.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

/// Runs a tool's command.
pub fn run(tool: &str, args: &Value, dry_run: bool) -> Result<String, String> {
    let cmd = command(tool, args, dry_run)?;
    if dry_run {
        return Ok(format!("[simulado] apt-get {}", cmd.join(" ")));
    }
    apt_get(&cmd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// What apt 2.8 answers (Ubuntu 24.04), shortened.
    const POLICY: &str = "\
libc6-amd64-i386-cross:
  Installed: (none)
  Candidate: 2.39-0ubuntu8cross1
  Version table:
     2.39-0ubuntu8cross1 500
        500 http://archive.ubuntu.com/ubuntu noble/universe amd64 Packages
g++:
  Installed: 4:13.2.0-7ubuntu1
  Candidate: 4:13.2.0-7ubuntu1
  Version table:
 *** 4:13.2.0-7ubuntu1 500
        500 http://archive.ubuntu.com/ubuntu noble/main amd64 Packages
        100 /var/lib/dpkg/status
     4:13.1.0-1 500
        500 http://archive.ubuntu.com/ubuntu noble/main amd64 Packages
vim:i386:
  Installed: (none)
  Candidate: 2:9.1
  Version table:
     2:9.1 500
        500 http://archive.ubuntu.com/ubuntu noble/main i386 Packages
mail-transport-agent:
  Installed: (none)
  Candidate: (none)
  Version table:
";

    fn known(name: &str) -> Vec<String> {
        policy_versions(POLICY, name, "amd64")
    }

    #[test]
    fn only_the_block_with_the_exact_name_counts() {
        assert_eq!(known("g++"), ["4:13.2.0-7ubuntu1", "4:13.1.0-1"]);
        assert_eq!(known("g++:amd64").len(), 2);
        assert_eq!(known("g++:all").len(), 2);
        assert_eq!(known("vim:i386"), ["2:9.1"]);
        for none in ["lib+c6", "g+", "g", "vim", "vim:arm64", "g++:i386", "mail-transport-agent", "libc6"] {
            assert!(known(none).is_empty(), "{none}");
        }
    }

    #[test]
    fn a_package_is_an_exact_name_whatever_it_looks_like() {
        let ask = |n: &str| command_with("pacotes.instalar", &json!({"nomes": [n]}), &known, true);
        for good in ["g++", "g++:amd64", "vim:i386", "libc6-amd64-i386-cross"] {
            let c = ask(good).unwrap();
            assert_eq!(&c[c.len() - 2..], ["--", good]);
            assert!(c.contains(&"--no-remove".to_string()));
        }
        for bad in ["", "lib+c6", "a+b", "x.deb", "g++-", "g+++", "-y", "./x.deb", "/home/ana/x.deb", "G++", "g++=1", "g++/stable", "g++:", "g++:amd64-", "g++ vim", "mail-transport-agent"] {
            assert!(ask(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_version_is_one_apt_lists() {
        let ask = |v: &str| command_with("pacotes.versoes", &json!({"versoes": [v]}), &known, true);
        assert!(ask("g++=4:13.1.0-1").is_ok() && ask("g++:amd64=4:13.2.0-7ubuntu1").is_ok() && ask("vim:i386=2:9.1").is_ok());
        for bad in ["g++", "g++=", "g++=4:13.1.0-1-", "g++=4:13.1.0-1+", "g++=1.0", "g++=1.0-", "g++=1.0+", "g++=4:13*", "g++=--force", "lib+c6=1.0", "mail-transport-agent=1"] {
            assert!(ask(bad).is_err(), "{bad}");
        }
        // one the archive really has, ending in the sign: apt-get would read the sign as an action
        assert!(command_with("pacotes.versoes", &json!({"versoes": ["xx=1.0+"]}), &|_| vec!["1.0+".into()], true).is_err());
    }

    #[test]
    fn every_tool_has_its_command_and_only_remove_may_remove() {
        for (t, a) in [("pacotes.instalar", json!({"nomes": ["g++"]})), ("pacotes.versoes", json!({"versoes": ["g++=4:13.1.0-1"]})),
            ("atualizacoes.aplicar", json!({"pacotes": ["g++"]})), ("atualizacoes.aplicar", json!({}))] {
            assert!(command_with(t, &a, &known, true).unwrap().contains(&"--no-remove".to_string()), "{t}");
        }
        assert_eq!(command_with("pacotes.remover", &json!({"nomes": ["g++"]}), &known, true).unwrap(), ["remove", "-y", "-q", "--", "g++"]);
        assert!(command_with("pacotes.remover", &json!({"nomes": []}), &known, true).is_err());
    }
}
