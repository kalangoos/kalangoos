//! apt, as root, with names that came in a call. To apt-get a word it does not know is something else: a regular
//! expression (`lib+c6` installs every package that matches), or, with `-` or `+` at the end, "remove" or "install" it
//! (`x=1.0-` removes x). So a package is a name apt itself knows, whole, and a version one apt lists for it, compared as
//! text; and only a request to remove may remove (`--no-remove`).
//!
//! What was asked for is not yet what apt does: it brings and takes away other packages. So there is one [`AptPlan`], made
//! by apt's own simulation: the approval shows it, the approval is of it, and [`run`], the only place that changes packages,
//! asks apt again right before and refuses anything else.

use kalango_i18n::{tr, trf};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use crate::deb822::{paragraphs, Paragraph};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The tools whose arguments become apt's.
pub const TOOLS: [&str; 6] = ["pacotes.instalar", "pacotes.remover", "pacotes.versoes", "atualizacoes.aplicar", "driver.nvidia_instalar", "driver.nvidia_remover"];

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
    if tool == "driver.nvidia_instalar" {
        let series = args["serie"].as_str().filter(|s| s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit())).ok_or_else(|| trf("invalid version: {v}", &[("v", args["serie"].to_string())]))?;
        // (the module's source by name: without it apt may choose modules built for another kernel. And pahole: our
        // kernel has BTF, the build of any module calls it, and no package of the driver asks for it)
        let names = [format!("nvidia-driver-{series}-open"), format!("nvidia-dkms-{series}-open"), "pahole".into()];
        return command_with("pacotes.instalar", &json!({"nomes": names}), versions, listed);
    }
    let (flags, list): (&[&str], Vec<&str>) = match tool {
        "pacotes.instalar" => (&["install", "-y", "-q", "--no-install-recommends", "--no-remove"], words(args, "nomes")),
        "pacotes.remover" => (&["remove", "-y", "-q"], words(args, "nomes")),
        // (with their settings: the one that keeps nouveau away is among them)
        "driver.nvidia_remover" => (&["purge", "-y", "-q"], words(args, "nomes")),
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
    let native = run_program("dpkg", &["--print-architecture".into()], &[]).unwrap_or_default();
    run_program("apt-cache", &["policy".into(), "--".into(), name.into()], &[]).map(|o| policy_versions(&o, name, native.trim())).unwrap_or_default()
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

/// The apt-get commands of a call, in order: one, but for `pacotes.versoes` with packages to remove first.
pub fn commands(tool: &str, args: &Value, dry_run: bool) -> Vec<Result<Vec<String>, String>> {
    let mut out = Vec::new();
    if tool == "pacotes.versoes" && !words(args, "remover").is_empty() {
        out.push(command("pacotes.remover", &json!({"nomes": args["remover"]}), dry_run));
        if words(args, "versoes").is_empty() {
            return out;
        }
    }
    out.push(command(tool, args, dry_run));
    out
}

/// One package in a step: from which version to which (None: not there). The same version on both sides: a package left
/// half installed before, that apt finishes setting up now (its scripts run as root).
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Change {
    pub name: String,
    pub old: Option<String>,
    pub new: Option<String>,
    /// where the new version comes from (`archive.ubuntu.com/ubuntu`), and what its file has to be (apt's checksum)
    pub source: Option<String>,
    pub sum: Option<String>,
}

impl Change {
    fn installs(&self) -> bool {
        self.new.is_some() && self.new != self.old
    }
}

/// One apt-get command, with everything apt says it changes.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Step {
    args: Vec<String>,
    changes: Vec<Change>,
    /// whether it touches packages that were not named in what was asked
    others: bool,
    /// installed packages that a new one says it takes the place of: dpkg makes one disappear, without apt saying it, when
    /// all of its files are the new one's
    replaced: Vec<String>,
    /// installed packages it was found to take files of, by looking in the package (the repository did not say so)
    takes: Vec<String>,
    /// packages it brings that were found to have files that cannot be told
    unreadable: Vec<String>,
    /// why apt, or kalangod, will not do it
    error: Option<String>,
}

/// The files of /etc that going back to a restore point changes (names under /etc).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Files {
    pub erase: Vec<String>,
    pub change: Vec<String>,
    pub create: Vec<String>,
}

impl Files {
    pub fn is_empty(&self) -> bool {
        self.erase.is_empty() && self.change.is_empty() && self.create.is_empty()
    }
}

/// What a call does to the machine's packages, whole: the commands in the order they run, each simulated on what the ones
/// before it leave; and, for a restore point, what it does to /etc.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct AptPlan {
    steps: Vec<Step>,
    files: Option<Files>,
    /// the packages of a restore point (`name:arch=version`) that stay as they are now: the package lists on this computer do
    /// not have that version
    not_back: Vec<String>,
    /// an "always" given before answers for the person, who sees nothing this time
    #[serde(skip)]
    unseen: bool,
}

impl AptPlan {
    /// Asks apt, changing nothing. `scratch`: a folder only root writes in. `etc`: the /etc these commands will find, when
    /// it is not today's (the repositories are in it).
    pub fn new(commands: Vec<Result<Vec<String>, String>>, etc: Option<&Path>, scratch: &Path) -> AptPlan {
        let failed = |error: String| AptPlan { steps: vec![Step { error: Some(error), ..Step::default() }], ..AptPlan::default() };
        if commands.is_empty() {
            return AptPlan::default();
        }
        let mut machine = match Machine::new(scratch, etc) {
            Ok(m) => m,
            Err(e) => return failed(e),
        };
        let mut steps = Vec::new();
        let last = commands.len() - 1;
        for (i, command) in commands.into_iter().enumerate() {
            let step = match command {
                Ok(args) => machine.step(args),
                Err(e) => Step { error: Some(e), ..Step::default() },
            };
            if i < last && !step.changes.is_empty() {
                if let Err(e) = machine.status().and_then(|now| machine.set_status(status_after(&now, &step.changes, &native(), &|n, v| machine.stanza(n, v)))) {
                    return failed(e);
                }
            }
            steps.push(step);
        }
        AptPlan { steps, ..AptPlan::default() }
    }

    pub fn with_files(self, files: Files) -> AptPlan {
        AptPlan { files: Some(files), ..self }
    }

    pub fn without(self, not_back: Vec<String>) -> AptPlan {
        AptPlan { not_back, ..self }
    }

    /// The same, that will not be done, and why.
    pub fn refused(self, error: String) -> AptPlan {
        AptPlan { steps: vec![Step { error: Some(error), ..Step::default() }], ..self }
    }

    pub fn files(&self) -> Option<&Files> {
        self.files.as_ref()
    }

    /// What does not come back, for a person to read.
    pub fn told_not_back(&self) -> Option<String> {
        (!self.not_back.is_empty()).then(|| trf(kalango_i18n::NOT_IN_THE_LISTS, &[("list", self.not_back.join(", "))]))
    }

    /// Whether it leaves only packages that a restore point had. `extra`: the ones there now that it had not; `back`: the ones
    /// it puts back; `stay`: the ones that are to be as they are now. (All as dpkg writes them, `back` and `stay` with a version.)
    pub fn leaves_only_the_point(&self, extra: &[String], back: &[String], stay: &[String]) -> bool {
        self.leaves_only(extra, back, stay, &native())
    }

    fn leaves_only(&self, extra: &[String], back: &[String], stay: &[String], native: &str) -> bool {
        let changes: Vec<&Change> = self.steps.iter().flat_map(|s| &s.changes).collect();
        let is_in = |c: &Change, list: &[String]| list.iter().any(|w| same_package(w.split('=').next().unwrap_or(w), &c.name, native));
        let leaves = |name: &String| {
            let mut its = changes.iter().filter(|c| same_package(name, &c.name, native)).peekable();
            its.peek().is_some() && its.all(|c| c.new.is_none())
        };
        extra.iter().all(leaves) && changes.iter().all(|c| !is_in(c, stay) && (c.new.is_none() || c.old.is_some() || is_in(c, back)))
    }

    pub fn unseen(self) -> AptPlan {
        AptPlan { unseen: true, ..self }
    }

    /// The repository each new version comes from (`ubuntu`: any of Ubuntu's own).
    pub fn sources(&self) -> BTreeMap<String, String> {
        let new = self.steps.iter().flat_map(|s| &s.changes).filter(|c| c.installs());
        new.map(|c| (c.name.clone(), c.source.clone().filter(|s| !from_ubuntu(s)).unwrap_or_else(|| "ubuntu".into()))).collect()
    }

    /// The first reason why part of it will not be done.
    pub fn error(&self) -> Option<&str> {
        self.steps.iter().find_map(|s| s.error.as_deref())
    }

    /// The commands, as they were asked for.
    pub fn commands(&self) -> Vec<Vec<String>> {
        self.steps.iter().map(|s| s.args.clone()).collect()
    }

    /// Whether a standing "always" does not cover it: it takes packages away (what goes with them changes), touches others
    /// besides the ones named in the request, changes files of /etc, or part of it cannot be told now.
    pub fn always_asks(&self) -> bool {
        self.files.is_some() || self.steps.iter().any(|s| s.error.is_some() || s.others || !s.replaced.is_empty() || !s.takes.is_empty() || !s.unreadable.is_empty() || s.changes.iter().any(|c| c.new.is_none()))
    }

    /// Names this plan and no other (arguments, packages, versions, where they come from, files, errors).
    pub fn hash(&self) -> String {
        use sha2::{Digest, Sha256};
        Sha256::digest(serde_json::to_vec(self).unwrap_or_default()).iter().map(|b| format!("{b:02x}")).collect()
    }

    /// What the approval shows (`kalango_i18n::package_changes` writes it).
    pub fn card(&self) -> Value {
        let list = |f: &dyn Fn(&Change) -> Option<String>| self.steps.iter().flat_map(|s| &s.changes).filter_map(f).collect::<Vec<_>>();
        let files = |f: &dyn Fn(&Files) -> &Vec<String>, whole| self.files.as_ref().map(|all| shortened(f(all), whole)).unwrap_or_default();
        json!({
            "tipo": "pacotes",
            "plano": self.hash(),
            "remove": list(&|c| c.new.is_none().then(|| format!("{} {}", c.name, c.old.as_deref().unwrap_or("")).trim().to_string())),
            "substitui": self.steps.iter().flat_map(|s| s.replaced.clone()).collect::<Vec<_>>(),
            "toma": self.steps.iter().flat_map(|s| s.takes.clone()).collect::<Vec<_>>(),
            "ilegivel": self.steps.iter().flat_map(|s| s.unreadable.clone()).collect::<Vec<_>>(),
            "ficam": self.not_back,
            "instala": list(&|c| match (&c.old, &c.new) { (None, Some(new)) => Some(format!("{} {new}", c.name)), _ => None }),
            "muda": list(&|c| match (&c.old, &c.new) { (Some(old), Some(new)) if old != new => Some(format!("{} {old} → {new}", c.name)), _ => None }),
            "termina": list(&|c| (c.new.is_some() && c.new == c.old).then(|| format!("{} {}", c.name, c.new.as_deref().unwrap_or("")))),
            "fontes": self.sources(),
            "de_fora": list(&|c| c.source.as_deref().filter(|s| c.installs() && !from_ubuntu(s)).map(|s| format!("{} ({s})", c.name))),
            "etc": {"apaga": files(&|f| &f.erase, true), "troca": files(&|f| &f.change, false), "recria": files(&|f| &f.create, false)},
            "erros": self.steps.iter().filter_map(|s| s.error.clone()).collect::<Vec<_>>(),
        })
    }
}

/// How the names start (under `/etc`) of what decides who can do what on this machine, what runs by itself, and where the
/// network leads: always file by file, and first. It only orders the list: a name missing here is still on the approval, by
/// itself or by its folder.
const SENSITIVE: &[&str] = &[
    // us (`/etc/kalango/kalangod.toml`)
    "kalango",
    // who is who, and who may what
    "sudo", "doas", "ssh", "pam", "passwd", "shadow", "group", "gshadow", "subuid", "subgid", "login", "shells", "securetty", "security", "polkit-1", "dbus-1",
    "apparmor", "selinux", "audit", "krb5", "ldap", "sssd", "greetd", "gdm3", "lightdm", "sddm",
    // what runs by itself, or in everybody's programs
    "systemd", "init", "rc", "cron", "anacrontab", "at.", "ld.so", "profile", "bash", "zsh", "environment", "xdg/autostart", "X11/Xsession", "udev", "modprobe.d",
    "modules", "kernel", "default/grub", "grub.d", "sysctl", "tmpfiles.d", "sysusers.d", "binfmt.d", "logrotate", "update-motd.d", "alternatives",
    "fstab", "crypttab",
    // where packages come from, and which sites are who they say
    "apt", "dpkg", "ca-certificates", "ssl", "gnutls", "crypto-policies", "flatpak", "snap",
    // the network, and what it may reach
    "host", "nsswitch.conf", "resolv", "gai.conf", "NetworkManager", "network", "netplan", "wpa_supplicant", "wireguard", "openvpn", "ppp", "ufw", "iptables",
    "nftables", "firewalld", "fail2ban", "docker", "containers",
];

/// A list of files a person can read on the approval: past some hundreds, the rest is said by folder, with how many files.
/// `whole_folders`: a folder of the list says everything inside it (true when it is erased; a folder that changes says
/// nothing of the files in it).
fn shortened(files: &[String], whole_folders: bool) -> Vec<String> {
    const SHOWN: usize = 300;
    let all: BTreeSet<&str> = files.iter().map(String::as_str).collect();
    let inside = |f: &str| f.match_indices('/').any(|(i, _)| all.contains(&f[..i]));
    let (first, rest): (Vec<&str>, Vec<&str>) =
        all.iter().filter(|f| !(whole_folders && inside(f))).partition(|f| SENSITIVE.iter().any(|s| f.starts_with(s)));
    let (shown, more) = rest.split_at(rest.len().min(SHOWN.saturating_sub(first.len())));
    let mut folders: BTreeMap<&str, usize> = BTreeMap::new();
    for f in more {
        *folders.entry(f.split('/').next().unwrap_or(f)).or_default() += 1;
    }
    let alone = |f: &str| more.contains(&f);
    let by_folder = folders.iter().map(|(f, n)| if *n == 1 && alone(f) { format!("/etc/{f}") } else { format!("/etc/{f}/… ({n})") });
    first.iter().chain(shown).map(|f| format!("/etc/{f}")).chain(by_folder).collect()
}

const DPKG_STATUS: &str = "/var/lib/dpkg/status";

pub fn changed_since() -> String {
    tr("the packages this would change are no longer the ones approved: ask again").to_string()
}

/// What apt answers questions about: this machine, or as it will be (`etc`, the packages of `set_status`), in a folder of
/// its own that only root enters and that goes away with it.
struct Machine {
    scratch: PathBuf,
    dir: PathBuf,
    other_etc: bool,
    other_status: bool,
}

impl Machine {
    fn new(scratch: &Path, etc: Option<&Path>) -> Result<Machine, String> {
        use std::os::unix::fs::DirBuilderExt;
        let dir = scratch.join(format!("apt-{}", crate::person_fs::random_name()?));
        let io = |e: std::io::Error| format!("{}: {e}", dir.display());
        std::fs::DirBuilder::new().mode(0o700).recursive(true).create(dir.join("archives/partial")).map_err(io)?;
        let m = Machine { scratch: scratch.to_path_buf(), dir: dir.clone(), other_etc: etc.is_some(), other_status: false };
        if let Some(etc) = etc {
            // (read before the settings, which then come from that /etc and not from today's)
            std::fs::write(dir.join("apt.conf"), format!("Dir::Etc \"{}\";\n", etc.join("apt").display())).map_err(io)?;
        }
        Ok(m)
    }

    fn set_status(&mut self, text: String) -> Result<(), String> {
        std::fs::write(self.dir.join("status"), text).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        self.other_status = true;
        Ok(())
    }

    fn status(&self) -> Result<String, String> {
        let f = if self.other_status { self.dir.join("status") } else { PathBuf::from(DPKG_STATUS) };
        std::fs::read_to_string(&f).map_err(|e| format!("{}: {e}", f.display()))
    }

    /// Runs apt-get or apt-cache on it, to ask.
    fn ask(&self, program: &str, args: &[String]) -> Result<String, String> {
        let mut all: Vec<String> = Vec::new();
        let mut option = |v: String| all.extend(["-o".to_string(), v]);
        // (as if nothing had been downloaded, or apt leaves out of its list what it already has)
        option(format!("Dir::Cache::archives={}/", self.dir.join("archives").display()));
        if self.other_status {
            option(format!("Dir::State::status={}", self.dir.join("status").display()));
        }
        if self.other_status || self.other_etc {
            // (no package cache: apt would keep the one of a machine that does not exist)
            option("Dir::Cache::pkgcache=".into());
            option("Dir::Cache::srcpkgcache=".into());
        }
        all.extend(args.iter().cloned());
        let conf = self.other_etc.then(|| ("APT_CONFIG".to_string(), self.dir.join("apt.conf").display().to_string()));
        run_program(program, &all, conf.as_slice())
    }

    fn stanza(&self, name: &str, version: &str) -> Option<Paragraph> {
        let all = self.ask("apt-cache", &["show".into(), "--".into(), format!("{name}={version}")]).ok()?;
        paragraphs(&all).into_iter().next()
    }

    /// What apt-get says `args` changes. A command that may not remove (`--no-remove`) and would have to is refused naming
    /// what it would remove.
    fn changes(&self, args: &[String]) -> Result<Vec<Change>, String> {
        let mut all = vec!["-s".to_string()];
        all.extend(args.iter().filter(|a| *a != "--no-remove").cloned());
        let mut changes = parse(&self.ask("apt-get", &all)?);
        let gone: Vec<&str> = changes.iter().filter(|c| c.new.is_none()).map(|c| c.name.as_str()).collect();
        if args.iter().any(|a| a == "--no-remove") && !gone.is_empty() {
            return Err(trf("refused: it would remove {packages}; ask to remove them first", &[("packages", gone.join(", "))]));
        }
        if changes.iter().any(Change::installs) {
            all[0] = "--print-uris".into();
            add_sources(&mut changes, &self.ask("apt-get", &all)?);
        }
        Ok(changes)
    }

    fn step(&self, args: Vec<String>) -> Step {
        let known = found_out(&self.scratch);
        let told = self.changes(&args).and_then(|changes| {
            // (what will run is the same with every version written: asked too, so that it does not fail after the approval)
            let exact = exact(&args, &changes)?;
            let again = if exact == args { changes.clone() } else { self.changes(&exact)? };
            if again != changes {
                eprintln!("kalangod: apt-get {args:?} and {exact:?} differ: {changes:?} and {again:?}");
                return Err(tr("apt cannot do exactly what it says it would: ask for fewer packages at a time").into());
            }
            let status = paragraphs(&self.status()?);
            let is_there = |n: &str| status.iter().any(|p| p.get("Package") == n && on_the_machine(p));
            Ok((self.replaced(&changes)?, known_to_take(&known, &changes, &is_there), known_unreadable(&known, &changes), changes))
        });
        match told {
            Ok((replaced, takes, unreadable, changes)) => Step { others: others(&args, &changes, &native()), args, changes, replaced, takes, unreadable, error: None },
            Err(e) => Step { args, error: Some(e), ..Step::default() },
        }
    }

    /// The installed packages whose files a new one may take whole: it says it replaces them, in the version they will have.
    fn replaced(&self, changes: &[Change]) -> Result<Vec<String>, String> {
        let new: Vec<String> = changes.iter().filter(|c| c.installs()).map(|c| format!("{}={}", c.name, c.new.as_deref().unwrap_or(""))).collect();
        if new.is_empty() {
            return Ok(vec![]);
        }
        let about = self.ask("apt-cache", &[&["show".to_string(), "--".to_string()][..], &new].concat())?;
        let satisfied = |v: &str, op: &str, than: &str| run_program("dpkg", &["--compare-versions".into(), v.into(), op.into(), than.into()], &[]).is_ok();
        Ok(replaced_by(&about, &self.status()?, changes, &native(), &satisfied))
    }
}

impl Machine {
    fn debs(&self) -> PathBuf {
        self.dir.join("debs")
    }

    /// Downloads what `args` installs and looks, in the packages themselves and not in what is said of them, whether one
    /// has a file of an installed package that this command does not touch. Where an "always" answers for the person.
    fn takes_nothing(&self, args: &[String], changes: &[Change]) -> Result<(), String> {
        let wanted: Vec<String> = changes.iter().filter(|c| c.installs()).map(|c| plain(&c.name)).collect();
        if wanted.is_empty() {
            return Ok(());
        }
        let debs = self.debs();
        std::fs::create_dir_all(debs.join("partial")).map_err(|e| format!("{}: {e}", debs.display()))?;
        let here = format!("Dir::Cache::archives={}/", debs.display());
        let with = |flag: &str| [&["-o".to_string(), here.clone(), flag.to_string()][..], args].concat();
        // (what is in a folder of this machine is used where it is)
        let local: Vec<PathBuf> = run_program("apt-get", &with("--print-uris"), &[])?.lines().filter_map(|l| Some(PathBuf::from(l.strip_prefix("'file:")?.split_once('\'')?.0))).collect();
        run_program("apt-get", &with("--download-only"), &[])?;
        let came = std::fs::read_dir(&debs).map_err(|e| format!("{}: {e}", debs.display()))?.flatten().map(|e| e.path());
        let all: Vec<PathBuf> = came.filter(|p| p.extension().is_some_and(|x| x == "deb")).chain(local).collect();
        // (a package whose files cannot all be told is one whose files may be anybody's)
        let (mut new, mut unreadable, mut why) = (Vec::new(), BTreeSet::new(), Vec::new());
        for deb in &all {
            let name = match run_program("dpkg-deb", &["-f".into(), deb.display().to_string(), "Package".into()], &[]) {
                Ok(n) => n.trim().to_string(),
                Err(e) => {
                    why.push(e);
                    continue;
                }
            };
            match files_of(deb) {
                Ok(files) => new.push((name, files)),
                Err(e) => {
                    why.push(e);
                    unreadable.insert(name);
                }
            }
        }
        unreadable.extend(wanted.iter().filter(|w| !new.iter().any(|(n, _)| n == *w)).cloned());
        unreadable.extend(crate::deb_files::under_another(&new, Path::new("/")));
        let change_too = changes.iter().map(|c| plain(&c.name)).collect();
        let taken = crate::deb_files::taken(&new, Path::new(DPKG), Path::new("/"), &change_too).unwrap_or_else(|e| {
            why.push(e);
            unreadable.extend(wanted.iter().cloned());
            BTreeMap::new()
        });
        if all.len() < wanted.len() || !taken.is_empty() || !unreadable.is_empty() {
            find_out(&self.scratch, &taken, &unreadable, changes)?;
            let said = always_not_enough(&taken.into_values().flatten().collect());
            return Err(if why.is_empty() { said } else { format!("{said} ({})", why.join("; ")) });
        }
        Ok(())
    }
}

const DPKG: &str = "/var/lib/dpkg";

/// Why an "always" does not cover what it was given for.
fn always_not_enough(taken: &BTreeSet<String>) -> String {
    let start = tr("“always” does not cover this: ask again, and the person decides");
    if taken.is_empty() {
        return start.into();
    }
    format!("{start} ({})", trf("it takes files of {packages}", &[("packages", taken.iter().cloned().collect::<Vec<_>>().join(", "))]))
}

/// Whether this error is [`always_not_enough`].
pub fn needs_the_person(error: &str) -> bool {
    error.starts_with(&always_not_enough(&BTreeSet::new()))
}

/// What [`Machine::takes_nothing`] found out about a package's file (by its checksum), so that the next approval says it: the
/// repository did not. Kept in the state folder, the last ones.
#[derive(Serialize, Deserialize)]
struct Takes {
    package: String,
    sum: Option<String>,
    from: BTreeSet<String>,
    /// its files could not all be told
    #[serde(default)]
    unreadable: bool,
}

impl Takes {
    fn is_of(&self, c: &Change) -> bool {
        c.installs() && self.package == plain(&c.name) && self.sum == c.sum
    }
}

const FOUND_OUT: &str = "apt-arquivos-tomados.json";

fn found_out(state_dir: &Path) -> Vec<Takes> {
    std::fs::read(state_dir.join(FOUND_OUT)).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default()
}

fn find_out(state_dir: &Path, taken: &BTreeMap<String, BTreeSet<String>>, unreadable: &BTreeSet<String>, changes: &[Change]) -> Result<(), String> {
    const KEPT: usize = 200;
    let mut all = found_out(state_dir);
    for c in changes.iter().filter(|c| c.installs()) {
        let package = plain(&c.name);
        let (from, unreadable) = (taken.get(&package).cloned().unwrap_or_default(), unreadable.contains(&package));
        if unreadable || !from.is_empty() {
            all.retain(|t| !t.is_of(c));
            all.push(Takes { package, sum: c.sum.clone(), from, unreadable });
        }
    }
    let start = all.len().saturating_sub(KEPT);
    let (f, new) = (state_dir.join(FOUND_OUT), state_dir.join(format!("{FOUND_OUT}.novo")));
    std::fs::write(&new, serde_json::to_vec(&all[start..]).map_err(|e| e.to_string())?).and_then(|()| std::fs::rename(&new, &f)).map_err(|e| format!("{}: {e}", f.display()))
}

/// The installed packages that these changes are known to take files of (and that do not change themselves).
fn known_to_take(known: &[Takes], changes: &[Change], installed: &dyn Fn(&str) -> bool) -> Vec<String> {
    let all: BTreeSet<String> = known.iter().filter(|t| changes.iter().any(|c| t.is_of(c))).flat_map(|t| t.from.iter().cloned()).collect();
    all.into_iter().filter(|n| !changes.iter().any(|c| plain(&c.name) == *n) && installed(n)).collect()
}

/// The packages these changes bring that are known to have files that cannot be told.
fn known_unreadable(known: &[Takes], changes: &[Change]) -> Vec<String> {
    changes.iter().filter(|c| known.iter().any(|t| t.unreadable && t.is_of(c))).map(|c| c.name.clone()).collect()
}

/// The name without the architecture.
fn plain(name: &str) -> String {
    name.split(':').next().unwrap_or(name).to_string()
}

/// The files of a package, as it has them.
pub(crate) fn files_of(deb: &Path) -> Result<Vec<Vec<u8>>, String> {
    let mut child = kalango_proc::command("dpkg-deb").arg("--fsys-tarfile").arg(deb).stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn().map_err(|e| format!("dpkg-deb: {e}"))?;
    let mut out = std::io::BufReader::with_capacity(1 << 16, child.stdout.take().ok_or("stdout")?);
    let files = crate::deb_files::in_tar(&mut out);
    // (to the end, or dpkg-deb would be cut short and say it failed)
    let rest = std::io::copy(&mut out, &mut std::io::sink());
    drop(out);
    let status = child.wait().map_err(|e| format!("dpkg-deb: {e}"))?;
    match (files, rest) {
        (Ok(f), Ok(_)) if status.success() => Ok(f),
        (Err(e), _) => Err(format!("{}: {e}", deb.display())),
        _ => Err(format!("dpkg-deb: {}", deb.display())),
    }
}

/// Of these (`name:arch=version`), the ones whose version apt does not have, with the repositories of `etc` and the package lists
/// there are on this computer (one that was never fetched, or was thrown away, is not in them).
pub fn no_longer_there(wanted: &[String], etc: &Path, scratch: &Path) -> Result<Vec<String>, String> {
    let (machine, native) = (Machine::new(scratch, Some(etc))?, native());
    let mut gone = Vec::new();
    for some in wanted.chunks(300) {
        let names = some.iter().map(|w| w.split('=').next().unwrap_or(w).to_string());
        let out = machine.ask("apt-cache", &["policy".to_string(), "--".to_string()].into_iter().chain(names).collect::<Vec<_>>())?;
        gone.extend(some.iter().filter(|w| w.split_once('=').is_some_and(|(n, v)| !policy_versions(&out, n, &native).iter().any(|k| k == v))).cloned());
    }
    Ok(gone)
}

/// The files of /etc (names under it) that dpkg says are of these packages.
pub fn etc_files_of(packages: &BTreeSet<String>) -> BTreeSet<String> {
    let lists = std::fs::read_dir(Path::new(DPKG).join("info")).into_iter().flatten().flatten().map(|e| e.path());
    let theirs = lists.filter(|p| p.extension().is_some_and(|x| x == "list") && p.file_stem().and_then(|n| n.to_str()).is_some_and(|n| packages.contains(&plain(n))));
    theirs.filter_map(|p| std::fs::read(p).ok()).flat_map(|t| String::from_utf8_lossy(&t).lines().filter_map(|l| l.strip_prefix("/etc/").map(str::to_string)).collect::<Vec<_>>()).collect()
}

impl Drop for Machine {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Whether apt's `name` (without the architecture when it is this machine's) is the package of this description.
fn describes(package: &Paragraph, name: &str, native: &str) -> bool {
    let (name, arch) = name.split_once(':').map_or((name, None), |(n, a)| (n, Some(a)));
    let of = package.get("Architecture");
    package.get("Package") == name && arch.map_or(of == native || of == "all", |a| of == a)
}

fn on_the_machine(p: &Paragraph) -> bool {
    !matches!(p.get("Status").rsplit(' ').next(), None | Some("" | "not-installed" | "config-files"))
}

fn replaced_by(about: &str, status: &str, changes: &[Change], native: &str, satisfied: &dyn Fn(&str, &str, &str) -> bool) -> Vec<String> {
    let mut installed = paragraphs(status);
    installed.retain(on_the_machine);
    let mut found = Vec::new();
    for new in paragraphs(about) {
        let by = new.get("Package");
        for relation in new.relations("Replaces") {
            let name = &relation.name;
            for old in installed.iter().filter(|p| p.get("Package") == *name && *name != by) {
                // (the version it will have: an update often takes files that its other half has just let go of)
                let will_be = changes.iter().find(|c| describes(old, &c.name, native)).map_or(Some(old.get("Version")), |c| c.new.clone());
                if let Some(v) = will_be.filter(|v| relation.version.as_ref().is_none_or(|(op, than)| satisfied(v, op, than))) {
                    found.push(format!("{name} {v} ({by})"));
                }
            }
        }
    }
    found.sort();
    found.dedup();
    found
}

/// Whether `changes` touches packages besides the ones named in `args`; when none is named (update everything), whether it
/// brings new ones.
fn others(args: &[String], changes: &[Change], native: &str) -> bool {
    let asked: Vec<&str> = args.iter().skip_while(|a| *a != "--").skip(1).map(|a| a.split('=').next().unwrap_or(a)).collect();
    if asked.is_empty() {
        return changes.iter().any(|c| c.old.is_none());
    }
    changes.iter().any(|c| !asked.iter().any(|a| same_package(a, &c.name, native)))
}

/// Whether `asked` (`name` or `name:arch`) is the package apt calls `name` (without the architecture when it is this machine's).
fn same_package(asked: &str, name: &str, native: &str) -> bool {
    asked == name || asked.split_once(':').is_some_and(|(n, arch)| n == name && (arch == native || arch == "all"))
}

/// The command that does exactly `changes` and nothing else: what is asked for, with every version written, also those of
/// the packages that come along. A package list refreshed in between, by us or by another program, then changes nothing.
fn exact(args: &[String], changes: &[Change]) -> Result<Vec<String>, String> {
    let new: Vec<String> = changes.iter().filter(|c| c.installs()).map(|c| format!("{}={}", c.name, c.new.as_deref().unwrap_or(""))).collect();
    let gone = changes.iter().filter(|c| c.new.is_none());
    if let Some(v) = new.iter().find(|v| v.ends_with(['+', '-'])) {
        return Err(trf("invalid version: {v}", &[("v", format!("{v:?}"))]));
    }
    let mut out: Vec<String> = if !new.is_empty() {
        let kept = args.iter().skip(1).take_while(|a| *a != "--").filter(|a| *a != "--only-upgrade" && *a != "--no-install-recommends");
        ["install".to_string(), "--no-install-recommends".into()].into_iter().chain(kept.cloned()).collect()
    } else if changes.iter().any(|c| c.new.is_none()) {
        ["remove", "-y", "-q"].map(String::from).to_vec()
    } else {
        return Ok(args.to_vec());
    };
    out.push("--".into());
    // (in an installation, the sign at the end is how apt-get is told to remove one)
    let sign = if new.is_empty() { "" } else { "-" };
    out.extend(gone.map(|c| format!("{}{sign}", c.name)));
    out.extend(new);
    Ok(out)
}

fn parse(out: &str) -> Vec<Change> {
    let mut found: Vec<Change> = Vec::new();
    let mut set_up = Vec::new();
    for l in out.lines() {
        let mut w = l.split_whitespace();
        let (Some(what), Some(name)) = (w.next(), w.next()) else { continue };
        let rest: Vec<&str> = w.collect();
        let old = rest.first().and_then(|o| o.strip_prefix('[')).map(|o| o.trim_end_matches(']').to_string());
        let version = || Some(rest.iter().find_map(|n| n.strip_prefix('(')).unwrap_or("?").trim_end_matches(')').to_string());
        let new = match what {
            "Inst" => version(),
            "Remv" | "Purg" => None,
            "Conf" => {
                set_up.push(Change { name: name.into(), old: version(), new: version(), ..Change::default() });
                continue;
            }
            _ => continue,
        };
        found.push(Change { name: name.into(), old, new, ..Change::default() });
    }
    // (what is installed now is also set up now; the rest was left half done by someone before)
    set_up.retain(|c| !found.iter().any(|f| f.name == c.name && f.new.is_some()));
    found.extend(set_up);
    // (the order is not part of what is approved; and one that leaves and comes back is told twice)
    found.sort();
    found.dedup();
    found
}

/// Where each new version comes from, as `apt-get --print-uris` says: `'URI' name_version_arch.deb size checksum`.
fn add_sources(changes: &mut [Change], uris: &str) {
    for l in uris.lines() {
        let Some((uri, rest)) = l.strip_prefix('\'').and_then(|l| l.split_once('\'')) else { continue };
        let mut w = rest.split_whitespace();
        let (Some(file), _, sum) = (w.next(), w.next(), w.next()) else { continue };
        let mut part = file.trim_end_matches(".deb").split('_');
        let (Some(name), Some(version), Some(arch)) = (part.next(), part.next(), part.next()) else { continue };
        let version = version.replace("%3a", ":").replace("%3A", ":");
        for c in changes.iter_mut().filter(|c| c.installs() && c.new.as_deref() == Some(&version)) {
            let (n, a) = c.name.split_once(':').map_or((c.name.as_str(), None), |(n, a)| (n, Some(a)));
            if n == name && a.is_none_or(|a| a == arch) {
                c.source = Some(repository(uri));
                c.sum = sum.map(str::to_string);
            }
        }
    }
    for c in changes.iter_mut().filter(|c| c.installs() && c.source.is_none()) {
        c.source = Some("?".into());
    }
}

/// The repository of a package's address, for a person to read: no protocol, no password, no path inside it.
fn repository(uri: &str) -> String {
    let rest = uri.split_once("://").map_or_else(|| uri.split_once(':').map_or(uri, |(_, r)| r), |(_, r)| r);
    let rest = match rest.split_once('/') {
        Some((host, path)) => format!("{}/{path}", host.rsplit('@').next().unwrap_or(host)),
        None => rest.to_string(),
    };
    let end = rest.find("/pool/").or_else(|| rest.rfind('/')).unwrap_or(rest.len());
    rest[..end].trim_end_matches("/.").to_string()
}

fn from_ubuntu(source: &str) -> bool {
    let host = source.split('/').next().unwrap_or("");
    host == "ubuntu.com" || host.ends_with(".ubuntu.com")
}

/// dpkg's status file as it would be after `changes`. `stanza`: the description of a package at a version.
fn status_after(status: &str, changes: &[Change], native: &str, stanza: &dyn Fn(&str, &str) -> Option<Paragraph>) -> String {
    let stay = paragraphs(status).into_iter().filter(|p| !changes.iter().any(|c| describes(p, &c.name, native))).map(|p| p.written());
    let new = changes.iter().filter_map(|c| stanza(&c.name, c.new.as_deref()?)).map(|p| p.with("Status", "install ok installed"));
    stay.chain(new).map(|p| p + "\n\n").collect()
}

fn native() -> String {
    run_program("dpkg", &["--print-architecture".into()], &[]).unwrap_or_default().trim().to_string()
}

fn run_program(program: &str, args: &[String], env: &[(String, String)]) -> Result<String, String> {
    let o = kalango_proc::command(program).args(args).env("DEBIAN_FRONTEND", "noninteractive").env("LC_ALL", "C").envs(env.iter().cloned()).output().map_err(|e| format!("{program}: {e}"))?;
    if !o.status.success() {
        let verb = args.iter().find(|a| ["install", "remove", "upgrade", "update", "policy", "show"].contains(&a.as_str())).map(String::as_str).unwrap_or_default();
        let why = [String::from_utf8_lossy(&o.stderr).trim().to_string(), in_the_way(&String::from_utf8_lossy(&o.stdout))];
        return Err(format!("{program} {verb}: {}", why.into_iter().filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")));
    }
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

/// The packages apt-get says are in the way when it refuses: it names them where it writes what it does, and in the error
/// only that there are some.
fn in_the_way(out: &str) -> String {
    let mut found = Vec::new();
    let mut inside = false;
    for l in out.lines() {
        if l.starts_with("This should NOT be done") {
            continue;
        }
        if !l.starts_with(' ') {
            inside = ["unmet dependencies:", "nsatisfied dependencies:", "held packages will be changed:", "essential packages will be removed."].iter().any(|h| l.trim_end().ends_with(h));
        } else if inside {
            found.push(l.split_whitespace().collect::<Vec<_>>().join(" "));
        }
    }
    if found.is_empty() { String::new() } else { format!("({})", found.join("; ")) }
}

/// Our turn with the machine's packages and package lists: whoever holds it knows that nothing else of kalangod changes
/// them meanwhile.
pub struct Turn(#[allow(dead_code)] MutexGuard<'static, ()>);

/// How many wait for their turn: what can be done again later gives way to them.
static WAITING: AtomicUsize = AtomicUsize::new(0);

pub fn turn() -> Turn {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    WAITING.fetch_add(1, Ordering::SeqCst);
    let guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    WAITING.fetch_sub(1, Ordering::SeqCst);
    Turn(guard)
}

/// The packages on the machine (`name:arch`), also the half installed ones, and their versions.
type Installed = BTreeMap<String, String>;

fn installed() -> Installed {
    let all = run_program("dpkg-query", &["-W".into(), "-f".into(), "${db:Status-Status}\t${Package}:${Architecture}\t${Version}\n".into()], &[]).unwrap_or_default();
    all.lines().filter_map(|l| {
        let mut f = l.split('\t');
        let (status, name, version) = (f.next()?, f.next()?, f.next()?);
        (!matches!(status, "not-installed" | "config-files")).then(|| (name.to_string(), version.to_string()))
    }).collect()
}

/// What commands did: what dpkg had before and has after, whatever apt said.
#[derive(Debug, Default)]
pub struct Ran {
    pub output: String,
    /// why it stopped, with part of it maybe done
    pub error: Option<String>,
    /// what left the machine without being among the removals approved (a package another one took the place of)
    pub vanished: Vec<String>,
    /// of these, what the approval did not show either
    pub unlisted: Vec<String>,
    simulated: bool,
    before: Installed,
    after: Installed,
}

impl Ran {
    /// The packages of `asked` that were not there before and are now.
    pub fn came(&self, asked: &[String]) -> Vec<String> {
        let name = |k: &str| k.split(':').next().unwrap_or(k).to_string();
        let came: Vec<&String> = self.after.keys().filter(|k| !self.before.contains_key(*k)).collect();
        asked.iter().filter(|a| self.simulated || came.iter().any(|k| k == a || name(k) == **a)).cloned().collect()
    }

    /// What left: `name:arch=version`.
    pub fn gone(&self) -> Vec<String> {
        self.before.iter().filter(|(k, _)| !self.after.contains_key(*k)).map(|(k, v)| format!("{k}={v}")).collect()
    }

    /// What was not there before, asked for or not: `name:arch`.
    pub fn arrived(&self) -> Vec<String> {
        self.after.keys().filter(|k| !self.before.contains_key(*k)).cloned().collect()
    }

    /// The call that puts everything back as it was, versions too; None when nothing changed.
    pub fn back(&self) -> Option<Value> {
        let versions: Vec<String> = self.gone().into_iter().chain(self.changed().into_iter().map(|(k, old, _)| format!("{k}={old}"))).collect();
        let arguments = match (versions.is_empty(), self.arrived()) {
            (true, a) if a.is_empty() => return None,
            (true, a) => return Some(json!({"ferramenta": "pacotes.remover", "argumentos": {"nomes": a}})),
            (false, a) if a.is_empty() => json!({"versoes": versions}),
            (false, a) => json!({"versoes": versions, "remover": a}),
        };
        Some(json!({"ferramenta": "pacotes.versoes", "argumentos": arguments}))
    }

    /// Whether a package that was there before is another version now, or is gone.
    pub fn changed_or_gone(&self) -> bool {
        !self.changed().is_empty() || !self.gone().is_empty()
    }

    /// Whether it did something else than what was asked for: it stopped in the middle, or a package vanished.
    pub fn odd(&self) -> bool {
        self.error.is_some() || !self.vanished.is_empty()
    }

    /// Adds to a tool's result what the person has to know about it.
    pub fn tell(&self, value: &mut Value) {
        if !self.vanished.is_empty() {
            value["sumiram"] = json!(self.vanished);
        }
        if !self.unlisted.is_empty() {
            value["fora_do_cartao"] = json!(self.unlisted);
        }
        if let Some(e) = &self.error {
            value["falhou"] = json!(e);
        }
    }

    /// What is there in another version: name, before, now.
    pub fn changed(&self) -> Vec<(&str, &str, &str)> {
        self.before.iter().filter_map(|(k, old)| self.after.get(k).filter(|n| *n != old).map(|n| (k.as_str(), old.as_str(), n.as_str()))).collect()
    }

    pub fn nothing_changed(&self) -> bool {
        self.before == self.after
    }

    fn then(mut self, next: Ran) -> Ran {
        self.output += &next.output;
        self.error = next.error;
        self.vanished.extend(next.vanished);
        self.unlisted.extend(next.unlisted);
        self.after = next.after;
        self
    }
}

/// Changes the machine's packages: the only place that does. Right before, with no other change of ours in the way, apt
/// says again what this command does; unless it is exactly what `approved` holds, nothing runs. An error: nothing ran.
pub fn run(_turn: &Turn, approved: &AptPlan, args: &[String], scratch: &Path) -> Result<Ran, String> {
    let machine = Machine::new(scratch, None)?;
    run_with(approved, args, &|a| machine.changes(a), &|a, step| {
        let mut own = Vec::new();
        if approved.unseen {
            machine.takes_nothing(a, &step.changes)?;
            // (what was looked at is what is installed)
            own = vec!["-o".to_string(), format!("Dir::Cache::archives={}/", machine.debs().display())];
            std::fs::create_dir_all(machine.debs().join("partial")).map_err(|e| e.to_string())?;
        }
        let before = installed();
        let marks = run_program("apt-mark", &["showauto".into()], &[]).unwrap_or_default();
        // (a settings file the person changed stays as it is: asking about it, with nobody to answer, would leave the
        // package half installed)
        let keep = ["-o", "Dpkg::Options::=--force-confdef", "-o", "Dpkg::Options::=--force-confold"].map(String::from);
        let r = run_program("apt-get", &[&own[..], &keep, a].concat(), &[]);
        let auto = came_along(&step.changes, args, &marks);
        if !auto.is_empty() {
            let _ = run_program("apt-mark", &[&["auto".to_string(), "--".to_string()][..], &auto].concat(), &[]);
        }
        let after = installed();
        let planned = |name: &str| step.changes.iter().any(|c| c.new.is_none() && (c.name == name || name.split(':').next() == Some(&c.name)));
        let vanished: Vec<String> = before.iter().filter(|(k, _)| !after.contains_key(*k) && !planned(k)).map(|(k, v)| format!("{k} {v}")).collect();
        let shown = |gone: &str| step.takes.iter().any(|t| *t == plain(gone)) || step.replaced.iter().any(|r| r.split(' ').next() == gone.split(':').next());
        let unlisted = vanished.iter().filter(|v| !shown(v)).cloned().collect();
        let (output, error) = r.map_or_else(|e| (String::new(), Some(e)), |o| (o, None));
        Ok(Ran { output, error, vanished, unlisted, simulated: false, before, after })
    })?
}

/// The check of [`run`]: `ask` says what a command changes now, `act` runs it.
fn run_with<T>(approved: &AptPlan, args: &[String], ask: &dyn Fn(&[String]) -> Result<Vec<Change>, String>, act: &dyn Fn(&[String], &Step) -> T) -> Result<T, String> {
    for step in approved.steps.iter().filter(|s| s.error.is_none() && s.args == args) {
        let exact = exact(args, &step.changes)?;
        if ask(&exact)? == step.changes {
            return Ok(act(&exact, step));
        }
    }
    Err(changed_since())
}

/// The packages apt has to go on knowing as "came along with another" (it takes them away when nothing needs them), though
/// the command named them: those that were so, and the new ones nobody asked for.
fn came_along(changes: &[Change], args: &[String], marks: &str) -> Vec<String> {
    let asked_for = args.first().is_some_and(|a| a == "install") && !args.iter().any(|a| a == "--only-upgrade" || a == "--allow-downgrades");
    let named = |c: &Change| args.iter().skip_while(|a| *a != "--").skip(1).any(|a| a.split(['=', ':']).next() == c.name.split(':').next());
    let was = |c: &Change| marks.lines().any(|m| m == c.name);
    changes.iter().filter(|c| c.new.is_some()).filter(|c| if c.old.is_some() { was(c) && !(asked_for && named(c)) } else { !named(c) }).map(|c| c.name.clone()).collect()
}

/// Runs a tool's commands, as approved.
pub fn run_tool(c: &crate::tools::Ctx, tool: &str, args: &Value) -> Result<Ran, String> {
    let all = commands(tool, args, c.cfg.dry_run).into_iter().collect::<Result<Vec<_>, _>>()?;
    if c.cfg.dry_run {
        let output = all.iter().map(|cmd| format!("[simulado] apt-get {}", cmd.join(" "))).collect::<Vec<_>>().join("\n");
        return Ok(Ran { output, simulated: true, ..Ran::default() });
    }
    let turn = turn();
    let approved = c.apt.ok_or_else(changed_since)?;
    let mut done: Option<Ran> = None;
    for cmd in &all {
        done = Some(match (done.take(), run(&turn, approved, cmd, &c.cfg.state_dir)) {
            (None, r) => r?,
            (Some(d), Ok(next)) => d.then(next),
            (Some(d), Err(e)) => Ran { error: Some(e), ..d },
        });
        if done.as_ref().is_some_and(|d| d.error.is_some()) {
            break;
        }
    }
    match done.ok_or_else(changed_since)? {
        Ran { error: Some(e), before, after, .. } if before == after => Err(e),
        r => Ok(r),
    }
}

/// Fetches the package lists: no package changes, but what a plan says may (so it waits for its turn).
pub fn refresh(dry_run: bool) -> Result<String, String> {
    if dry_run {
        return Ok("[simulado] apt-get update -q".into());
    }
    let _turn = turn();
    let mut c = kalango_proc::command("apt-get");
    c.args(["update", "-q", "-o", "Acquire::http::Timeout=30", "-o", "Acquire::https::Timeout=30", "-o", "Acquire::Retries=0"]).env("LC_ALL", "C");
    // (a mirror that drips a byte now and then never times out: whoever waits for the packages would wait with it)
    give_way(&mut c, Duration::from_secs(300), Duration::from_secs(10), &|| WAITING.load(Ordering::SeqCst) > 0)
}

/// The series of NVIDIA's driver with open modules that Ubuntu offers and that know every card of `devices`, newest first.
pub fn nvidia_series(devices: &[u16]) -> Vec<String> {
    let ask = |args: &[&str]| run_program("apt-cache", &args.iter().map(|a| a.to_string()).collect::<Vec<_>>(), &[]).unwrap_or_default();
    let names: Vec<String> = ask(&["search", "--names-only", "^nvidia-driver-[0-9]+-open$"]).lines().filter_map(|l| l.split_whitespace().next().map(str::to_string)).collect();
    if names.is_empty() {
        return vec![];
    }
    series_for(&ask(&[&["show", "--no-all-versions", "--"][..], &names.iter().map(String::as_str).collect::<Vec<_>>()].concat()), devices)
}

fn series_for(about: &str, devices: &[u16]) -> Vec<String> {
    let mut found: Vec<String> = paragraphs(about).iter().filter(|p| {
        let known = p.get("Modaliases").to_ascii_uppercase();
        devices.iter().all(|d| known.contains(&format!("V000010DED0000{d:04X}SV")))
    }).filter_map(|p| Some(p.get("Package").strip_prefix("nvidia-driver-")?.strip_suffix("-open")?.to_string())).collect();
    found.sort();
    found.dedup();
    found.reverse();
    found
}

/// The packages of NVIDIA's driver that are installed.
pub fn nvidia_installed() -> Vec<String> {
    installed().into_iter().filter(|(k, _)| k.starts_with("nvidia-driver-") || k.starts_with("nvidia-dkms-")).map(|(k, v)| format!("{k} {v}")).collect()
}

/// Takes out packages that a command of this same approval had just brought, and only them.
pub fn take_out(names: &[String], scratch: &Path) -> Result<(), String> {
    if names.is_empty() {
        return Ok(());
    }
    let turn = turn();
    let command = command("driver.nvidia_remover", &json!({"nomes": names}), false)?;
    let plan = AptPlan::new(vec![Ok(command.clone())], None, scratch);
    if let Some(e) = plan.error() {
        return Err(e.to_string());
    }
    let mine = |n: &str| names.iter().any(|m| m.split(':').next() == n.split(':').next());
    if let Some(c) = plan.steps.iter().flat_map(|s| &s.changes).find(|c| c.installs() || !mine(&c.name)) {
        return Err(trf("it would also change {package}", &[("package", c.name.clone())]));
    }
    match run(&turn, &plan, &command, scratch)?.error {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// Runs a command that may be stopped: after `limit`, or after `grace` when someone waits. (apt puts each list in its place
/// only when it is whole: stopped, it leaves the ones it had.)
fn give_way(c: &mut std::process::Command, limit: Duration, grace: Duration, waited_for: &dyn Fn() -> bool) -> Result<String, String> {
    use std::io::Read;
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;
    let program = c.get_program().to_string_lossy().into_owned();
    let mut child = c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0).spawn().map_err(|e| format!("{program}: {e}"))?;
    let read = |mut from: Box<dyn Read + Send>| std::thread::spawn(move || {
        let mut all = Vec::new();
        let _ = from.read_to_end(&mut all);
        String::from_utf8_lossy(&all).into_owned()
    });
    let (out, err) = (read(Box::new(child.stdout.take().ok_or("stdout")?)), read(Box::new(child.stderr.take().ok_or("stderr")?)));
    let start = Instant::now();
    let mut stopped = None;
    let status = loop {
        match child.try_wait().map_err(|e| format!("{program}: {e}"))? {
            Some(status) => break status,
            None if stopped.is_none() => {
                stopped = match start.elapsed() {
                    t if t > limit => Some(tr("the package lists took too long to arrive: the ones that were here stay")),
                    t if t > grace && waited_for() => Some(tr("the search for updates gave way to a change that was waiting: try again in a moment")),
                    _ => None,
                };
                if stopped.is_some() {
                    let _ = nix::sys::signal::killpg(nix::unistd::Pid::from_raw(child.id() as i32), nix::sys::signal::Signal::SIGKILL);
                }
            }
            None => {}
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let (out, err) = (out.join().unwrap_or_default(), err.join().unwrap_or_default());
    match stopped {
        Some(why) => Err(why.into()),
        None if status.success() => Ok(out),
        None => Err(format!("{program} update: {}", err.trim())),
    }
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
        Change { name: name.into(), old: old.map(str::to_string), new: new.map(str::to_string), ..Change::default() }
    }

    fn step(args: &[&str], changes: Vec<Change>, error: Option<&str>) -> Step {
        Step { args: args.iter().map(|a| a.to_string()).collect(), changes, error: error.map(str::to_string), ..Step::default() }
    }

    fn plan(steps: Vec<Step>) -> AptPlan {
        AptPlan { steps, ..AptPlan::default() }
    }

    #[test]
    fn the_plan_is_what_apt_says() {
        let p = parse("NOTE: This is only a simulation!\nReading package lists...\nRemv nano [7.2-2]\nInst sl (5.02-1 Ubuntu:24.04/noble [amd64])\n\
            Inst vim [2:9.1-1] (2:9.1-2 Ubuntu:24.04/noble [amd64]) []\nConf sl (5.02-1 Ubuntu:24.04/noble [amd64])\nPurg x:i386 [1]\n");
        assert_eq!(p, [change("nano", Some("7.2-2"), None), change("sl", None, Some("5.02-1")), change("vim", Some("2:9.1-1"), Some("2:9.1-2")), change("x:i386", Some("1"), None)]);
        let card = plan(vec![step(&["remove"], p, None)]).card();
        assert_eq!((&card["remove"], &card["instala"], &card["muda"], &card["erros"]), (&json!(["nano 7.2-2", "x:i386 1"]), &json!(["sl 5.02-1"]), &json!(["vim 2:9.1-1 → 2:9.1-2"]), &json!([])));
    }

    #[test]
    fn only_the_approved_command_with_the_approved_changes_runs() {
        let args: Vec<String> = ["install", "-y", "--", "a"].map(String::from).to_vec();
        let a = Change { source: Some("archive.ubuntu.com/ubuntu".into()), sum: Some("SHA256:1".into()), ..change("a", None, Some("1")) };
        let approved = plan(vec![step(&["remove", "--", "b"], vec![change("b", Some("1"), None)], None), step(&["install", "-y", "--", "a"], vec![a.clone()], None)]);
        let ran = std::cell::RefCell::new(Vec::new());
        let go = |p: &AptPlan, args: &[String], now: Vec<Change>| run_with(p, args, &|_| Ok(now.clone()), &|a, _| ran.borrow_mut().push(a.join(" ")));
        go(&approved, &args, vec![a.clone()]).unwrap();
        assert_eq!(ran.take(), ["install --no-install-recommends -y -- a=1"], "with the version written");
        // (apt answers something else now: the final comparison, right before the command, is what refuses)
        for now in [vec![], vec![change("a", None, Some("1"))], vec![Change { new: Some("2".into()), ..a.clone() }], vec![Change { sum: Some("SHA256:2".into()), ..a.clone() }],
            vec![Change { source: Some("example.invalid".into()), ..a.clone() }], vec![a.clone(), change("c", None, Some("1"))], vec![a.clone(), change("b", Some("1"), None)]] {
            assert_eq!(go(&approved, &args, now.clone()).unwrap_err(), changed_since(), "{now:?}");
        }
        go(&approved, &["install".into(), "--".into(), "c".into()], vec![a.clone()]).expect_err("another command");
        go(&plan(vec![step(&["install", "-y", "--", "a"], vec![], Some("no"))]), &args, vec![]).expect_err("a step apt refused in the plan never runs");
        go(&AptPlan::default(), &args, vec![]).expect_err("without a plan");
        assert!(ran.take().is_empty());
        assert!(run_with(&approved, &args, &|_| Err("no".into()), &|_, _| ()).is_err());
    }

    #[test]
    fn what_runs_has_every_version_written() {
        let l = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let changes = [change("lib", Some("1"), Some("2")), change("old", Some("1"), None), change("x", None, Some("3")), change("half", Some("1"), Some("1"))];
        assert_eq!(exact(&l(&["upgrade", "-y", "--no-remove"]), &changes[..1]).unwrap(), l(&["install", "--no-install-recommends", "-y", "--no-remove", "--", "lib=2"]));
        assert_eq!(exact(&l(&["install", "-y", "--only-upgrade", "--", "x"]), &changes).unwrap(), l(&["install", "--no-install-recommends", "-y", "--", "old-", "lib=2", "x=3"]));
        assert_eq!(exact(&l(&["remove", "-y", "-q", "--", "old"]), &changes[1..2]).unwrap(), l(&["remove", "-y", "-q", "--", "old"]));
        assert_eq!(exact(&l(&["upgrade", "-y"]), &changes[3..]).unwrap(), l(&["upgrade", "-y"]), "only left to set up");
        assert!(exact(&l(&["install", "--", "x"]), &[change("x", None, Some("1+"))]).is_err(), "apt-get would take the sign for itself");
    }

    #[test]
    fn a_package_left_half_installed_is_told() {
        let p = parse("Inst sl (5.02-1 Ubuntu:24.04/noble [amd64])\nConf half (2 Ubuntu:24.04/noble [amd64])\nConf sl (5.02-1 Ubuntu:24.04/noble [amd64])\n");
        assert_eq!(p, [change("half", Some("2"), Some("2")), change("sl", None, Some("5.02-1"))]);
        assert_eq!(plan(vec![step(&["install"], p, None)]).card()["termina"], json!(["half 2"]));
    }

    #[test]
    fn the_card_says_where_a_version_comes_from_when_it_is_not_ubuntu() {
        let mut c = vec![change("sl", None, Some("5.02-1")), change("tool", None, Some("1:2.0-1")), change("gone", Some("1"), None), change("odd", None, Some("9"))];
        add_sources(&mut c, "'http://br.archive.ubuntu.com/ubuntu/pool/universe/s/sl/sl_5.02-1_amd64.deb' sl_5.02-1_amd64.deb 12 SHA256:aa\n\
            'https://ana:pw@repo.example.invalid/deb/pool/main/t/tool_2.0-1_amd64.deb' tool_1%3a2.0-1_amd64.deb 12 SHA256:bb\nnot a package\n");
        assert_eq!(c.iter().map(|c| c.source.as_deref()).collect::<Vec<_>>(), [Some("br.archive.ubuntu.com/ubuntu"), Some("repo.example.invalid/deb"), None, Some("?")]);
        assert_eq!(c[0].sum.as_deref(), Some("SHA256:aa"));
        assert_eq!(plan(vec![step(&["install"], c, None)]).card()["de_fora"], json!(["tool (repo.example.invalid/deb)", "odd (?)"]), "no password on the screen");
        assert_eq!(repository("file:/srv/debs/./x_1_all.deb"), "/srv/debs");
        assert!(from_ubuntu("ubuntu.com") && !from_ubuntu("ubuntu.com.example.invalid/x") && !from_ubuntu("notubuntu.com"));
    }

    #[test]
    fn what_a_new_package_takes_the_place_of_is_a_removal() {
        let status = "Package: old\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1\n\nPackage: left\nStatus: deinstall ok config-files\nArchitecture: amd64\nVersion: 1\n\n\
            Package: half\nStatus: install ok unpacked\nArchitecture: amd64\nVersion: 5\n\n";
        let older = |v: &str, op: &str, than: &str| if op == "<<" { v < than } else { v <= than };
        let by = |r: &str, changes: &[Change]| replaced_by(&format!("Package: new\nVersion: 2\nReplaces: {r}\n\n"), status, changes, "amd64", &older);
        for r in ["other, old, left", "other,\n old,\n left", "\n other\n , old (<<\n  2)\n", "other,\r\n\told\r", "other\nreplaces: old", "other,\n# x\n old"] {
            assert_eq!(by(r, &[]), ["old 1 (new)"], "{r:?}");
        }
        assert_eq!(by("old (<< 2), half (<< 4)", &[]), ["old 1 (new)"]);
        assert!(by("old (<< 2)", &[change("old", Some("1"), Some("3"))]).is_empty(), "its new version no longer has them");
        assert!(by("old", &[change("old", Some("1"), None)]).is_empty(), "already among the removals");
        assert!(by("new", &[]).is_empty());
        let p = plan(vec![Step { replaced: vec!["old 1 (new)".into()], ..step(&["install", "--", "new"], vec![change("new", None, Some("2"))], None) }]);
        assert!(p.always_asks() && p.card()["substitui"] == json!(["old 1 (new)"]));
    }

    #[test]
    fn an_always_is_for_the_packages_named_and_no_others() {
        let l = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let a = change("a", None, Some("1"));
        assert!(!others(&l(&["install", "--", "a"]), std::slice::from_ref(&a), "amd64") && !others(&l(&["install", "--", "a:amd64=1"]), std::slice::from_ref(&a), "amd64"));
        assert!(others(&l(&["install", "--", "a"]), &[a.clone(), change("dep", None, Some("1"))], "amd64"));
        assert!(others(&l(&["install", "--", "a:i386"]), std::slice::from_ref(&a), "amd64"));
        assert!(!others(&l(&["upgrade", "-y"]), &[change("a", Some("1"), Some("2"))], "amd64") && others(&l(&["upgrade", "-y"]), &[a], "amd64"));
    }

    #[test]
    fn the_mark_of_what_came_along_stays() {
        let l = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let changes = [change("app", None, Some("1")), change("dep", None, Some("1")), change("lib", Some("1"), Some("2")), change("mine", Some("1"), Some("2"))];
        assert_eq!(came_along(&changes, &l(&["install", "--", "app"]), "lib\nzzz\n"), ["dep", "lib"]);
        assert_eq!(came_along(&changes[2..], &l(&["upgrade", "-y"]), "lib\n"), ["lib"]);
        assert!(came_along(&changes[2..3], &l(&["install", "--", "lib"]), "lib\n").is_empty(), "asked for by name: it is hers now");
    }

    #[test]
    fn what_was_done_and_how_to_put_it_back() {
        let has = |v: &[(&str, &str)]| v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Installed>();
        let r = Ran { before: has(&[("a:amd64", "1"), ("b:all", "1")]), after: has(&[("a:amd64", "2"), ("n:amd64", "1")]), ..Ran::default() };
        assert_eq!(r.back().unwrap(), json!({"ferramenta": "pacotes.versoes", "argumentos": {"versoes": ["b:all=1", "a:amd64=1"], "remover": ["n:amd64"]}}));
        assert_eq!((r.came(&["n".into(), "a".into()]), r.gone()), (vec!["n".to_string()], vec!["b:all=1".to_string()]));
        let same = Ran { before: has(&[("a:amd64", "1")]), after: has(&[("a:amd64", "1")]), ..Ran::default() };
        assert!(same.back().is_none() && same.nothing_changed() && !same.odd());
        let arrived = Ran { after: has(&[("n:amd64", "1")]), vanished: vec!["b:all 1".into()], error: Some("x".into()), ..Ran::default() };
        assert_eq!(arrived.back().unwrap(), json!({"ferramenta": "pacotes.remover", "argumentos": {"nomes": ["n:amd64"]}}));
        let mut v = json!({});
        arrived.tell(&mut v);
        assert!(arrived.odd() && v == json!({"sumiram": ["b:all 1"], "falhou": "x"}));
    }

    #[test]
    fn a_long_list_of_files_stays_readable() {
        let f = |v: &[&str], whole| shortened(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>(), whole);
        assert_eq!(f(&["a", "a/b", "a/b/c", "ab", "x/y"], true), ["/etc/a", "/etc/ab", "/etc/x/y"]);
        // (a folder that changes, or comes back, does not say which files in it do)
        assert_eq!(f(&["a", "sudoers.d", "sudoers.d/x"], false), ["/etc/sudoers.d", "/etc/sudoers.d/x", "/etc/a"]);
        let many: Vec<String> = (0..500).map(|n| format!("d/f{n:03}")).collect();
        let s = shortened(&many, true);
        assert!(s.len() == 301 && s[300] == "/etc/d/… (200)", "{:?}", s.last());
        // past the cut every folder is still named, and what is sensitive is there file by file, however long the list
        let s = shortened(&[many.clone(), vec!["sudoers.d/x".into(), "x/y".into(), "z".into()]].concat(), false);
        assert_eq!((s[0].as_str(), &s[300..]), ("/etc/sudoers.d/x", &["/etc/d/… (201)".to_string(), "/etc/x/… (1)".into(), "/etc/z".into()][..]));
        let units: Vec<String> = (0..400).map(|n| format!("systemd/u{n:03}")).collect();
        let s = shortened(&[many, units].concat(), false);
        assert!(s.len() == 401 && s[399] == "/etc/systemd/u399" && s[400] == "/etc/d/… (500)", "{:?}", s.last());
        // every one that decides power or the network, behind 400 files that do not
        let before: Vec<String> = (0..400).map(|n| format!("a-many/{n:03}")).collect();
        for one in ["kalango/kalangod.toml", "hosts", "hosts.allow", "ufw/user.rules", "sysctl.conf", "sysctl.d/x.conf", "ssl/openssl.cnf", "sudoers", "pam.d/su", "ssh/sshd_config",
            "polkit-1/rules.d/x", "apt/sources.list", "crontab", "cron.d/x", "systemd/system/x.service", "ld.so.preload", "profile.d/x.sh", "environment", "environment.d/x",
            "NetworkManager/system-connections/x", "resolv.conf", "nsswitch.conf", "security/limits.conf", "apparmor.d/x", "udev/rules.d/x", "modprobe.d/x", "init.d/x", "rc2.d/S01x",
            "xdg/autostart/x.desktop", "netplan/x.yaml", "nftables.conf", "default/grub"] {
            let s = shortened(&[before.clone(), vec![one.into()]].concat(), false);
            assert_eq!((s[0].as_str(), s.len()), (format!("/etc/{one}").as_str(), 301), "{one}");
        }
        let files = Files { change: vec!["sudoers.d".into(), "sudoers.d/x".into()], create: vec!["pam.d".into(), "pam.d/y".into()], ..Files::default() };
        let card = AptPlan::default().with_files(files).card();
        assert_eq!(card["etc"]["troca"], json!(["/etc/sudoers.d", "/etc/sudoers.d/x"]));
        assert_eq!(card["etc"]["recria"], json!(["/etc/pam.d", "/etc/pam.d/y"]));
    }

    #[test]
    fn the_hash_is_of_everything_and_a_removal_or_an_error_always_asks() {
        let of = |s: Step| plan(vec![s]);
        let base = of(step(&["install", "--", "a"], vec![change("a", None, Some("1"))], None));
        assert!(!base.always_asks() && base.hash().len() == 64 && base.hash() == base.clone().hash() && base.card()["plano"] == json!(base.hash()));
        let removes = of(step(&["install", "--", "a"], vec![change("a", Some("1"), None)], None));
        let fails = of(step(&["install", "--", "a"], vec![change("a", None, Some("1"))], Some("no")));
        let later = of(step(&["install", "--", "a"], vec![change("a", None, Some("2"))], None));
        let wider = of(step(&["install", "--allow-downgrades", "--", "a"], vec![change("a", None, Some("1"))], None));
        assert!(removes.always_asks() && fails.always_asks() && !later.always_asks());
        let files = base.clone().with_files(Files { erase: vec!["x".into()], ..Files::default() });
        assert!(files.always_asks() && files.hash() != base.hash() && files.card()["etc"]["apaga"] == json!(["/etc/x"]));
        for p in [&removes, &fails, &later, &wider, &AptPlan::default()] {
            assert_ne!(p.hash(), base.hash());
        }
    }

    #[test]
    fn each_step_is_simulated_on_what_the_one_before_leaves() {
        let status = "Package: a\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1\n\nPackage: a\nStatus: install ok installed\nArchitecture: i386\nVersion: 1\n\n\
            Package: b\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n";
        let after = status_after(status, &[change("a", Some("1"), None), change("b", Some("1"), Some("2"))], "amd64", &|n, v| paragraphs(&format!("Package: {n}\nArchitecture: all\nVersion: {v}\nDescription: x\n  y\n")).pop());
        assert_eq!(after, "Package: a\nStatus: install ok installed\nArchitecture: i386\nVersion: 1\n\nPackage: b\nStatus: install ok installed\nArchitecture: all\nVersion: 2\nDescription: x\n  y\n\n");
        assert!(!status_after(status, &[change("a:i386", Some("1"), None)], "amd64", &|_, _| None).contains("i386"));
    }

    #[test]
    fn what_was_found_in_a_package_is_on_the_next_approval_with_no_always() {
        let d = tempfile::tempdir().unwrap();
        let new = |sum: &str| Change { sum: Some(sum.into()), source: Some("ubuntu.com/x".into()), ..change("new", None, Some("1")) };
        let taken: BTreeMap<String, BTreeSet<String>> = [("new".to_string(), ["old".to_string(), "gone".to_string()].into())].into();
        find_out(d.path(), &taken, &BTreeSet::new(), &[new("SHA256:a")]).unwrap();
        let known = found_out(d.path());
        assert!(known_unreadable(&known, &[new("SHA256:a")]).is_empty());
        let there = |n: &str| n != "gone";
        assert_eq!(known_to_take(&known, &[new("SHA256:a")], &there), ["old"]);
        assert!(known_to_take(&known, &[new("SHA256:b")], &there).is_empty(), "another file");
        assert!(known_to_take(&known, &[new("SHA256:a"), change("old", Some("1"), Some("2"))], &there).is_empty());
        let p = plan(vec![Step { takes: vec!["old".into()], ..step(&["install", "--", "new"], vec![new("SHA256:a")], None) }]);
        assert!(p.always_asks() && p.card()["toma"] == json!(["old"]));
        // one that could not be read is no more for an "always" the second time than the first
        find_out(d.path(), &BTreeMap::new(), &["new".to_string()].into(), &[new("SHA256:c")]).unwrap();
        let known = found_out(d.path());
        assert_eq!((known_unreadable(&known, &[new("SHA256:c")]), known_to_take(&known, &[new("SHA256:a")], &there)), (vec!["new".to_string()], vec!["old".to_string()]));
        assert!(known_unreadable(&known, &[new("SHA256:b")]).is_empty());
        let p = plan(vec![Step { unreadable: vec!["new".into()], ..step(&["install", "--", "new"], vec![new("SHA256:c")], None) }]);
        assert!(p.always_asks() && p.card()["ilegivel"] == json!(["new"]));
        let e = always_not_enough(&["old".to_string()].into());
        assert!(needs_the_person(&e) && e.contains("old") && needs_the_person(&always_not_enough(&BTreeSet::new())) && !needs_the_person("apt-get: no"));
    }

    #[test]
    fn what_does_not_come_back_is_part_of_what_is_approved() {
        let whole = plan(vec![]).with_files(Files::default());
        let part = whole.clone().without(vec!["x:amd64=1".into()]);
        assert!(whole.hash() != part.hash() && part.always_asks() && part.card()["ficam"] == json!(["x:amd64=1"]) && part.told_not_back().unwrap().contains("x:amd64=1"));
        assert!(whole.told_not_back().is_none());
        assert_eq!(part.refused("no".into()).error(), Some("no"));
    }

    /// Going back in part is only for when nothing stays that the point did not have: /etc loses its users and its settings.
    #[test]
    fn going_back_in_part_leaves_no_package_the_point_did_not_have() {
        let l = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let of = |changes: &[Change], extra: &[&str]| plan(vec![step(&["x"], changes.to_vec(), None)]).leaves_only(&l(extra), &l(&["back:amd64=1"]), &l(&["meta:all=1"]), "amd64");
        let (mail, back) = (change("mail", Some("1"), None), change("back", Some("2"), Some("1")));
        assert!(of(&[mail.clone(), back.clone()], &["mail:amd64"]) && of(&[], &[]) && of(&[change("back", None, Some("1"))], &[]));
        assert!(of(&[change("mail:i386", Some("1"), None)], &["mail:i386"]) && !of(&[change("mail:i386", Some("1"), None)], &["mail:amd64"]));
        assert!(!of(std::slice::from_ref(&back), &["mail:amd64"]), "it stays");
        assert!(!of(&[mail.clone(), change("mail", None, Some("2"))], &["mail:amd64"]), "it comes back with another");
        assert!(!of(&[change("dep", None, Some("1"))], &[]), "one that comes along, and was not there");
        assert!(!of(&[mail, change("meta", Some("2"), None)], &["mail:amd64"]), "one that was to stay as it is");
    }

    #[test]
    fn what_is_in_the_way_is_named() {
        let out = "Reading package lists...\nThe following packages have unmet dependencies:\n meta : Depends: dep (= 2)\n        Depends: other\nThe following held packages will be changed:\n  kept two\n\
            WARNING: The following essential packages will be removed.\nThis should NOT be done unless you know exactly what you are doing!\n  base\n0 upgraded\n  no\n";
        assert_eq!(in_the_way(out), "(meta : Depends: dep (= 2); Depends: other; kept two; base)");
        assert_eq!(in_the_way("Reading package lists...\n"), "");
    }

    #[test]
    fn the_driver_for_the_card() {
        let about = "Package: nvidia-driver-620-open\nModaliases: nvidia(pci:v000010DEd00002204sv*sd*bc03sc*i*,\n pci:v000010DEd000028A0sv*sd*bc03sc*i*)\n\n\
            Package: nvidia-driver-595-open\nModaliases: nvidia(pci:v000010DEd00002204sv*sd*bc03sc*i*)\n\nPackage: nvidia-driver-700-open\nVersion: 1\n";
        assert_eq!(series_for(about, &[0x2204]), ["620", "595"]);
        assert_eq!(series_for(about, &[0x28a0, 0x2204]), ["620"]);
        assert!(series_for(about, &[0x0fff]).is_empty());
        let known = |_: &str| vec!["1".to_string()];
        assert_eq!(command_with("driver.nvidia_instalar", &json!({"serie": "620"}), &known, true).unwrap(),
            ["install", "-y", "-q", "--no-install-recommends", "--no-remove", "--", "nvidia-driver-620-open", "nvidia-dkms-620-open", "pahole"]);
        for bad in [json!("62"), json!("62a"), json!("620 x"), json!(620), json!(null)] {
            assert!(command_with("driver.nvidia_instalar", &json!({"serie": bad}), &known, true).is_err());
        }
        assert_eq!(command_with("driver.nvidia_remover", &json!({"nomes": ["dkms"]}), &known, true).unwrap(), ["purge", "-y", "-q", "--", "dkms"]);
    }

    #[test]
    fn a_search_that_drips_gives_way() {
        let sh = |script: &str| {
            let mut c = kalango_proc::command("sh");
            c.args(["-c", script]);
            c
        };
        let (long, short) = (Duration::from_secs(60), Duration::from_millis(200));
        let start = Instant::now();
        assert_eq!(give_way(&mut sh("echo done"), long, Duration::ZERO, &|| false).unwrap(), "done\n");
        assert!(give_way(&mut sh("echo no >&2; exit 3"), long, long, &|| true).unwrap_err().contains("no"));
        // (its children too: apt downloads in other processes)
        assert!(give_way(&mut sh("sleep 50 & sleep 50"), short, long, &|| false).is_err());
        assert!(give_way(&mut sh("sleep 50 & sleep 50"), long, short, &|| true).is_err());
        assert!(start.elapsed() < Duration::from_secs(20), "{:?}", start.elapsed());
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
