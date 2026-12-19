//! apt, as root, with names that came in a call. To apt-get a word it does not know is something else: a regular
//! expression (`lib+c6` installs every package that matches), or, with `-` or `+` at the end, "remove" or "install" it
//! (`x=1.0-` removes x). So a package is a name apt itself knows, whole, and a version one apt lists for it, compared as
//! text; and only a request to remove may remove (`--no-remove`).
//!
//! What was asked for is not yet what apt does: it brings and takes away other packages. So there is one [`AptPlan`], made
//! by apt's own simulation: the approval shows it, the approval is of it, and [`run`], the only place that changes packages,
//! asks apt again right before and refuses anything else.

use kalango_i18n::{tr, trf};
use serde::Serialize;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Mutex;

/// The tools whose arguments become apt's.
pub const TOOLS: [&str; 4] = ["pacotes.instalar", "pacotes.remover", "pacotes.versoes", "atualizacoes.aplicar"];

type Versions<'a> = &'a dyn Fn(&str) -> Vec<String>;

fn words<'v>(args: &'v Value, key: &str) -> Vec<&'v str> {
    args[key].as_array().into_iter().flatten().filter_map(Value::as_str).collect()
}

/// The apt-get arguments of a call. `dry_run`: only what the names look like (a kalangod that changes nothing does not
/// depend on the machine's package lists).
pub fn command(tool: &str, args: &Value, dry_run: bool) -> Result<Vec<String>, String> {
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

/// The two commands that put packages back as a restore point had them (`name:arch=version`, `name:arch`, as dpkg wrote
/// them when the point was made): first what came after the point leaves, so the rest never needs to remove.
pub fn restore_commands(install: &[String], remove: &[String]) -> Vec<Result<Vec<String>, String>> {
    let cmd = |flags: &[&str], list: &[String]| -> Vec<String> { flags.iter().map(|f| f.to_string()).chain(list.iter().cloned()).collect() };
    let mut out = Vec::new();
    if !remove.is_empty() {
        out.push(Ok(cmd(&["remove", "-y", "-q", "--"], remove)));
    }
    if let Some(v) = install.iter().find(|v| v.ends_with(['+', '-'])) {
        out.push(Err(trf("invalid version: {v}", &[("v", format!("{v:?}"))])));
    } else if !install.is_empty() {
        out.push(Ok(cmd(&["install", "-y", "-q", "--allow-downgrades", "--no-install-recommends", "--no-remove", "--"], install)));
    }
    out
}

/// One package in a step: from which version to which (None: not there).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Change {
    pub name: String,
    pub old: Option<String>,
    pub new: Option<String>,
}

/// One apt-get command, with everything apt says it changes.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Step {
    args: Vec<String>,
    changes: Vec<Change>,
    /// why apt, or kalangod, will not do it
    error: Option<String>,
}

/// What a call does to the machine's packages, whole: the commands in the order they run, each simulated on what the ones
/// before it leave.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct AptPlan {
    steps: Vec<Step>,
}

impl AptPlan {
    /// Asks apt, changing nothing. `scratch`: a folder only root writes in.
    pub fn new(commands: Vec<Result<Vec<String>, String>>, scratch: &Path) -> AptPlan {
        let mut status: Option<String> = None;
        let mut steps = Vec::new();
        let last = commands.len().saturating_sub(1);
        for (i, command) in commands.into_iter().enumerate() {
            let step = match command {
                Ok(args) => match simulate(&args, status.as_deref(), scratch) {
                    Ok(changes) => Step { args, changes, error: None },
                    Err(e) => Step { args, changes: vec![], error: Some(e) },
                },
                Err(e) => Step { error: Some(e), ..Step::default() },
            };
            if i < last && !step.changes.is_empty() {
                let now = match status.take() {
                    Some(s) => Ok(s),
                    None => std::fs::read_to_string(DPKG_STATUS).map_err(|e| format!("{DPKG_STATUS}: {e}")),
                };
                match now {
                    Ok(now) => status = Some(status_after(&now, &step.changes, &native(), &stanza)),
                    Err(e) => return AptPlan { steps: vec![Step { error: Some(e), ..step }] },
                }
            }
            steps.push(step);
        }
        AptPlan { steps }
    }

    /// The first reason why part of it will not be done.
    pub fn error(&self) -> Option<&str> {
        self.steps.iter().find_map(|s| s.error.as_deref())
    }

    /// Whether a standing "always" does not cover it: it takes packages away (what goes with them changes), or part of it
    /// cannot be told now.
    pub fn always_asks(&self) -> bool {
        self.error().is_some() || self.steps.iter().flat_map(|s| &s.changes).any(|c| c.new.is_none())
    }

    /// Names this plan and no other (arguments, packages, versions, errors).
    pub fn hash(&self) -> String {
        use sha2::{Digest, Sha256};
        Sha256::digest(serde_json::to_vec(self).unwrap_or_default()).iter().map(|b| format!("{b:02x}")).collect()
    }

    /// What the approval shows (`kalango_i18n::package_changes` writes it).
    pub fn card(&self) -> Value {
        let list = |f: &dyn Fn(&Change) -> Option<String>| self.steps.iter().flat_map(|s| &s.changes).filter_map(f).collect::<Vec<_>>();
        json!({
            "tipo": "pacotes",
            "plano": self.hash(),
            "remove": list(&|c| c.new.is_none().then(|| format!("{} {}", c.name, c.old.as_deref().unwrap_or("")).trim().to_string())),
            "instala": list(&|c| match (&c.old, &c.new) { (None, Some(new)) => Some(format!("{} {new}", c.name)), _ => None }),
            "muda": list(&|c| match (&c.old, &c.new) { (Some(old), Some(new)) => Some(format!("{} {old} → {new}", c.name)), _ => None }),
            "erros": self.steps.iter().filter_map(|s| s.error.clone()).collect::<Vec<_>>(),
        })
    }

    /// Whether this very command, changing exactly this, is in the plan.
    fn covers(&self, args: &[String], changes: &[Change]) -> bool {
        self.steps.iter().any(|s| s.error.is_none() && s.args == args && s.changes == changes)
    }
}

const DPKG_STATUS: &str = "/var/lib/dpkg/status";

pub fn changed_since() -> String {
    tr("the packages this would change are no longer the ones approved: ask again").to_string()
}

/// What apt-get says `args` changes, on this machine or on the packages of `status`. A command that may not remove
/// (`--no-remove`) and would have to is refused naming what it would remove.
fn simulate(args: &[String], status: Option<&str>, scratch: &Path) -> Result<Vec<Change>, String> {
    let mut all = vec!["-s".to_string()];
    let mut file = None;
    if let Some(s) = status {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let f = scratch.join(format!("apt-{}-{}.status", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
        std::fs::write(&f, s).map_err(|e| format!("{}: {e}", f.display()))?;
        // (no package cache: apt would keep the one of a state that does not exist)
        all.extend(["-o".into(), format!("Dir::State::status={}", f.display()), "-o".into(), "Dir::Cache::pkgcache=".into()]);
        file = Some(f);
    }
    all.extend(args.iter().filter(|a| *a != "--no-remove").cloned());
    let out = run_program("apt-get", &all);
    if let Some(f) = file {
        let _ = std::fs::remove_file(f);
    }
    let changes = parse(&out?);
    let gone: Vec<&str> = changes.iter().filter(|c| c.new.is_none()).map(|c| c.name.as_str()).collect();
    if args.iter().any(|a| a == "--no-remove") && !gone.is_empty() {
        return Err(trf("refused: it would remove {packages}; ask to remove them first", &[("packages", gone.join(", "))]));
    }
    Ok(changes)
}

fn parse(out: &str) -> Vec<Change> {
    let mut found = Vec::new();
    for l in out.lines() {
        let mut w = l.split_whitespace();
        let (Some(what), Some(name)) = (w.next(), w.next()) else { continue };
        let rest: Vec<&str> = w.collect();
        let old = rest.first().and_then(|o| o.strip_prefix('[')).map(|o| o.trim_end_matches(']').to_string());
        let new = match what {
            "Inst" => Some(rest.iter().find_map(|n| n.strip_prefix('(')).unwrap_or("?").trim_end_matches(')').to_string()),
            "Remv" | "Purg" => None,
            _ => continue,
        };
        found.push(Change { name: name.into(), old, new });
    }
    // (the order is not part of what is approved; and one that leaves and comes back is told twice)
    found.sort();
    found.dedup();
    found
}

/// dpkg's status file as it would be after `changes`. `stanza`: the description of a package at a version.
fn status_after(status: &str, changes: &[Change], native: &str, stanza: &dyn Fn(&str, &str) -> Option<String>) -> String {
    let same = |block: &str, c: &Change| {
        let field = |k: &str| block.lines().find_map(|l| l.strip_prefix(k)).map(str::trim).unwrap_or("");
        let (name, arch) = c.name.split_once(':').map_or((c.name.as_str(), None), |(n, a)| (n, Some(a)));
        let of = field("Architecture:");
        field("Package:") == name && arch.map_or(of == native || of == "all", |a| of == a)
    };
    let mut blocks: Vec<String> = status.split("\n\n").map(str::trim).filter(|b| !b.is_empty() && !changes.iter().any(|c| same(b, c))).map(str::to_string).collect();
    blocks.extend(changes.iter().filter_map(|c| stanza(&c.name, c.new.as_deref()?)).map(|b| {
        let rest: Vec<&str> = b.trim().lines().filter(|l| !l.starts_with("Status:")).collect();
        let (first, rest) = rest.split_first().map(|(f, r)| (*f, r.join("\n"))).unwrap_or_default();
        format!("{first}\nStatus: install ok installed\n{rest}")
    }));
    blocks.join("\n\n") + "\n\n"
}

fn stanza(name: &str, version: &str) -> Option<String> {
    let all = run_program("apt-cache", &["show".into(), "--".into(), format!("{name}={version}")]).ok()?;
    all.split("\n\n").find(|b| !b.trim().is_empty()).map(str::to_string)
}

fn native() -> String {
    run_program("dpkg", &["--print-architecture".into()]).unwrap_or_default().trim().to_string()
}

fn run_program(program: &str, args: &[String]) -> Result<String, String> {
    let o = kalango_proc::command(program).args(args).env("DEBIAN_FRONTEND", "noninteractive").env("LC_ALL", "C").output().map_err(|e| format!("{program}: {e}"))?;
    if !o.status.success() {
        let verb = args.iter().find(|a| ["install", "remove", "upgrade", "update", "policy", "show"].contains(&a.as_str())).map(String::as_str).unwrap_or_default();
        return Err(format!("{program} {verb}: {}", String::from_utf8_lossy(&o.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

/// Changes the machine's packages: the only place that does. Right before, with no other change of ours in the way, apt
/// says again what this command does; unless it is exactly what `approved` holds, nothing runs.
pub fn run(approved: Option<&AptPlan>, args: &[String], scratch: &Path) -> Result<String, String> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    if !approved.is_some_and(|p| p.steps.iter().any(|s| s.args == args)) {
        return Err(changed_since());
    }
    let now = simulate(args, None, scratch)?;
    if !approved.is_some_and(|p| p.covers(args, &now)) {
        return Err(changed_since());
    }
    run_program("apt-get", args)
}

/// Runs a tool's command, as approved.
pub fn run_tool(c: &crate::tools::Ctx, tool: &str, args: &Value) -> Result<String, String> {
    let cmd = command(tool, args, c.cfg.dry_run)?;
    if c.cfg.dry_run {
        return Ok(format!("[simulado] apt-get {}", cmd.join(" ")));
    }
    run(c.apt, &cmd, &c.cfg.state_dir)
}

/// Fetches the package lists: no package changes.
pub fn refresh(dry_run: bool) -> Result<String, String> {
    if dry_run {
        return Ok("[simulado] apt-get update -q".into());
    }
    run_program("apt-get", &["update".into(), "-q".into()])
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn change(name: &str, old: Option<&str>, new: Option<&str>) -> Change {
        Change { name: name.into(), old: old.map(str::to_string), new: new.map(str::to_string) }
    }

    fn step(args: &[&str], changes: Vec<Change>, error: Option<&str>) -> Step {
        Step { args: args.iter().map(|a| a.to_string()).collect(), changes, error: error.map(str::to_string) }
    }

    #[test]
    fn the_plan_is_what_apt_says() {
        let p = parse("NOTE: This is only a simulation!\nReading package lists...\nRemv nano [7.2-2]\nInst sl (5.02-1 Ubuntu:24.04/noble [amd64])\n\
            Inst vim [2:9.1-1] (2:9.1-2 Ubuntu:24.04/noble [amd64]) []\nConf sl (5.02-1 Ubuntu:24.04/noble [amd64])\nPurg x:i386 [1]\n");
        assert_eq!(p, [change("nano", Some("7.2-2"), None), change("sl", None, Some("5.02-1")), change("vim", Some("2:9.1-1"), Some("2:9.1-2")), change("x:i386", Some("1"), None)]);
        let card = AptPlan { steps: vec![step(&["remove"], p, None)] }.card();
        assert_eq!((&card["remove"], &card["instala"], &card["muda"], &card["erros"]), (&json!(["nano 7.2-2", "x:i386 1"]), &json!(["sl 5.02-1"]), &json!(["vim 2:9.1-1 → 2:9.1-2"]), &json!([])));
    }

    #[test]
    fn only_the_approved_command_with_the_approved_changes_runs() {
        let args: Vec<String> = ["install", "--", "a"].map(String::from).to_vec();
        let a = change("a", None, Some("1"));
        let plan = AptPlan { steps: vec![step(&["remove", "--", "b"], vec![change("b", Some("1"), None)], None), step(&["install", "--", "a"], vec![a.clone()], None)] };
        assert!(plan.covers(&args, std::slice::from_ref(&a)));
        for other in [vec![], vec![change("a", None, Some("2"))], vec![a.clone(), change("c", None, Some("1"))], vec![a.clone(), change("b", Some("1"), None)]] {
            assert!(!plan.covers(&args, &other), "{other:?}");
        }
        assert!(!plan.covers(&["install".into(), "--".into(), "c".into()], std::slice::from_ref(&a)), "another command");
        let refused = AptPlan { steps: vec![step(&["install", "--", "a"], vec![], Some("no"))] };
        assert!(!refused.covers(&args, &[]), "a step apt refused in the plan never runs");
        // (neither without a plan: this is before any apt)
        assert_eq!(run(None, &args, Path::new("/nonexistent")).unwrap_err(), changed_since());
        assert_eq!(run(Some(&AptPlan::default()), &args, Path::new("/nonexistent")).unwrap_err(), changed_since());
    }

    #[test]
    fn the_hash_is_of_everything_and_a_removal_or_an_error_always_asks() {
        let of = |s: Step| AptPlan { steps: vec![s] };
        let base = of(step(&["install", "--", "a"], vec![change("a", None, Some("1"))], None));
        assert!(!base.always_asks() && base.hash().len() == 64 && base.hash() == base.clone().hash() && base.card()["plano"] == json!(base.hash()));
        let removes = of(step(&["install", "--", "a"], vec![change("a", Some("1"), None)], None));
        let fails = of(step(&["install", "--", "a"], vec![change("a", None, Some("1"))], Some("no")));
        let later = of(step(&["install", "--", "a"], vec![change("a", None, Some("2"))], None));
        let wider = of(step(&["install", "--allow-downgrades", "--", "a"], vec![change("a", None, Some("1"))], None));
        assert!(removes.always_asks() && fails.always_asks() && !later.always_asks());
        for p in [&removes, &fails, &later, &wider, &AptPlan::default()] {
            assert_ne!(p.hash(), base.hash());
        }
    }

    #[test]
    fn each_step_is_simulated_on_what_the_one_before_leaves() {
        let status = "Package: a\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1\n\nPackage: a\nStatus: install ok installed\nArchitecture: i386\nVersion: 1\n\n\
            Package: b\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n";
        let after = status_after(status, &[change("a", Some("1"), None), change("b", Some("1"), Some("2"))], "amd64", &|n, v| Some(format!("Package: {n}\nArchitecture: all\nVersion: {v}\nDescription: x\n  y\n")));
        assert_eq!(after, "Package: a\nStatus: install ok installed\nArchitecture: i386\nVersion: 1\n\nPackage: b\nStatus: install ok installed\nArchitecture: all\nVersion: 2\nDescription: x\n  y\n\n");
        assert!(!status_after(status, &[change("a:i386", Some("1"), None)], "amd64", &|_, _| None).contains("i386"));
    }

    #[test]
    fn going_back_to_a_point_removes_first_and_never_while_installing() {
        let l = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let c = restore_commands(&l(&["a:amd64=1"]), &l(&["b:all"]));
        assert_eq!(c[0].as_ref().unwrap(), &l(&["remove", "-y", "-q", "--", "b:all"]));
        assert!(c[1].as_ref().unwrap().contains(&"--no-remove".to_string()) && c[1].as_ref().unwrap().ends_with(&l(&["--", "a:amd64=1"])));
        assert!(restore_commands(&[], &[]).is_empty());
        assert!(restore_commands(&l(&["a:amd64=1-"]), &[])[0].is_err(), "apt-get would take the sign for itself");
    }

    /// Packages change in [`run`] and nowhere else.
    #[test]
    fn no_other_file_calls_apt() {
        assert!(TOOLS.iter().all(|t| crate::tools::find(t).is_some()));
        let mut dirs = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
        let mut seen = 0;
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    dirs.push(p);
                    continue;
                }
                if p.extension().is_none_or(|x| x != "rs") || p.ends_with("src/apt.rs") {
                    continue;
                }
                seen += 1;
                let text = std::fs::read_to_string(&p).unwrap();
                for (n, l) in text.lines().enumerate() {
                    let reads = l.contains("exec(\"apt\", &[\"list\", \"--upgradable\"])") || p.ends_with("suporte_remoto_allowlist.rs");
                    for program in ["\"apt-get\"", "\"apt\"", "\"aptitude\"", "\"dpkg\"", "bin/apt", "bin/dpkg\""] {
                        assert!(!l.contains(program) || reads, "{}:{}: {program} outside apt.rs", p.display(), n + 1);
                    }
                }
            }
        }
        assert!(seen > 30, "{seen}");
    }
}
