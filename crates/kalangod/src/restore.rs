//! Pontos de restauração, criados antes de toda ação do nível sistema.
//!
//! Cada ponto guarda a configuração do sistema (/etc) e a lista exata de pacotes instalados (nome e versão):
//! - raiz em btrfs: snapshot somente leitura da raiz (via snapper quando existe, senão `btrfs subvolume snapshot`);
//! - outros sistemas de arquivos (ext4…): cópia compactada do /etc.
//!
//! Restaurar um ponto devolve o /etc ao estado do ponto (inclusive apagando o que foi criado depois) e reinstala ou
//! remove pacotes até a lista bater. Antes de restaurar, um novo ponto é criado: a restauração também se desfaz.

use crate::apt::AptPlan;
use kalango_i18n::trf;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Point {
    pub id: String,
    pub time: u64,
    pub descricao: String,
    /// "btrfs", "snapper" ou "arquivos"
    pub tipo: String,
    /// Caminho do snapshot (btrfs) ou número do snapper.
    pub snapshot: Option<String>,
    pub pacotes: usize,
    pub bytes: u64,
}

pub fn root_fs() -> String {
    fs_of(Path::new("/"))
}

/// Tipo do sistema de arquivos do ponto de montagem mais específico que contém `p`.
pub fn fs_of(p: &Path) -> String {
    let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
    let mut best: Option<(usize, String)> = None;
    for l in mounts.lines() {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() < 3 {
            continue;
        }
        let mp = f[1].replace("\\040", " ");
        if crate::policy::is_within(p, Path::new(&mp)) && best.as_ref().map(|b| mp.len() >= b.0).unwrap_or(true) {
            best = Some((mp.len(), f[2].to_string()));
        }
    }
    best.map(|b| b.1).unwrap_or_default()
}

pub fn which(cmd: &str) -> bool {
    crate::trusted::variable("PATH").map(|p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file())).unwrap_or(false)
}

fn run(prog: &str, args: &[&str]) -> Result<String, String> {
    let o = kalango_proc::command(prog).args(args).env("LC_ALL", "C").output().map_err(|e| format!("{prog}: {e}"))?;
    if !o.status.success() {
        return Err(format!("{prog} {}: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

pub fn store(cfg: &crate::policy::Config) -> Store<'_> {
    Store { state_dir: &cfg.state_dir, root: &cfg.restore_root, max: cfg.pontos_max }
}

pub struct Store<'a> {
    pub state_dir: &'a Path,
    pub root: &'a Path,
    pub max: usize,
}

impl Store<'_> {
    fn dir(&self) -> PathBuf {
        self.state_dir.join("pontos")
    }

    /// Pacotes só entram quando a raiz é a raiz real do sistema (o dpkg é o do sistema).
    fn packages_enabled(&self) -> bool {
        self.root == Path::new("/") && which("dpkg-query")
    }

    pub fn list(&self) -> Vec<Point> {
        let mut v: Vec<Point> = std::fs::read_dir(self.dir()).into_iter().flatten().flatten()
            .filter_map(|e| std::fs::read_to_string(e.path().join("ponto.json")).ok())
            .filter_map(|t| serde_json::from_str(&t).ok()).collect();
        v.sort_by(|a: &Point, b: &Point| a.id.cmp(&b.id));
        v
    }

    pub fn get(&self, id: &str) -> Option<Point> {
        self.list().into_iter().find(|p| p.id == id)
    }

    /// Cria um ponto. Em simulação, só descreve o que faria. `keep`: pontos que não saem para dar lugar a ele (os que esta
    /// mesma ação vai usar).
    pub fn create(&self, descricao: &str, dry_run: bool, keep: &[&str]) -> Result<Point, String> {
        let fs = fs_of(self.root);
        let tipo = if fs == "btrfs" && self.root == Path::new("/") && which("snapper") { "snapper" } else if fs == "btrfs" { "btrfs" } else { "arquivos" };
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = format!("{}-{}-{}", crate::timeline::now(), std::process::id(), SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst));
        if dry_run {
            return Ok(Point { id: format!("{id}-simulado"), time: crate::timeline::now(), descricao: descricao.into(), tipo: tipo.into(), snapshot: None, pacotes: 0, bytes: 0 });
        }
        let d = self.dir().join(&id);
        std::fs::create_dir_all(&d).map_err(|e| format!("{}: {e}", d.display()))?;
        let res = (|| -> Result<Point, String> {
            let mut pacotes = 0;
            if self.packages_enabled() {
                let list = run("dpkg-query", &["-W", "-f", "${db:Status-Abbrev}\t${Package}:${Architecture}\t${Version}\n"])?;
                let ii: String = with_state(&list, &|s| s == b'i').iter().map(|(name, version)| format!("{name}\t{version}\n")).collect();
                pacotes = ii.lines().count();
                std::fs::write(d.join("pacotes.tsv"), ii).map_err(|e| e.to_string())?;
                std::fs::write(d.join(SAVED_OVERRIDES), overrides(Path::new(OVERRIDES))?.join(&b'\n')).map_err(|e| e.to_string())?;
            }
            let snapshot = match tipo {
                "snapper" => Some(run("snapper", &["create", "--print-number", "--cleanup-algorithm", "number", "--description", descricao])?.trim().to_string()),
                "btrfs" => {
                    let base = self.root.join(".kalango-pontos");
                    std::fs::create_dir_all(&base).map_err(|e| e.to_string())?;
                    let snap = base.join(&id);
                    run("btrfs", &["subvolume", "snapshot", "-r", &self.root.to_string_lossy(), &snap.to_string_lossy()])?;
                    Some(snap.to_string_lossy().into_owned())
                }
                _ => {
                    let tar = d.join("etc.tar.gz");
                    // --numeric-owner: donos e permissões exatamente como estavam
                    run("tar", &["--numeric-owner", "--xattrs", "-C", &self.root.to_string_lossy(), "-czpf", &tar.to_string_lossy(), "etc"])?;
                    None
                }
            };
            let bytes = std::fs::metadata(d.join("etc.tar.gz")).map(|m| m.len()).unwrap_or(0);
            Ok(Point { id: id.clone(), time: crate::timeline::now(), descricao: descricao.into(), tipo: tipo.into(), snapshot, pacotes, bytes })
        })();
        match res {
            Ok(p) => {
                std::fs::write(d.join("ponto.json"), serde_json::to_string_pretty(&p).unwrap()).map_err(|e| e.to_string())?;
                self.prune(keep);
                Ok(p)
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&d);
                Err(e)
            }
        }
    }

    /// Mantém só os `max` pontos mais recentes.
    fn prune(&self, keep: &[&str]) {
        let list = self.list();
        if list.len() <= self.max {
            return;
        }
        for p in list[..list.len() - self.max].iter().filter(|p| !keep.contains(&p.id.as_str())) {
            let _ = self.delete(p);
        }
    }

    fn delete(&self, p: &Point) -> Result<(), String> {
        match (p.tipo.as_str(), &p.snapshot) {
            ("btrfs", Some(s)) => {
                run("btrfs", &["subvolume", "delete", s])?;
            }
            ("snapper", Some(n)) => {
                run("snapper", &["delete", n])?;
            }
            _ => {}
        }
        std::fs::remove_dir_all(self.dir().join(&p.id)).map_err(|e| e.to_string())
    }

    fn etc_source(&self, p: &Point, staging: &Path) -> Result<PathBuf, String> {
        match (p.tipo.as_str(), &p.snapshot) {
            ("btrfs", Some(s)) => Ok(PathBuf::from(s).join("etc")),
            ("snapper", Some(n)) => Ok(PathBuf::from(format!("/.snapshots/{n}/snapshot/etc"))),
            _ => {
                std::fs::create_dir_all(staging).map_err(|e| e.to_string())?;
                let tar = self.dir().join(&p.id).join("etc.tar.gz");
                run("tar", &["--numeric-owner", "--xattrs", "-C", &staging.to_string_lossy(), "-xzpf", &tar.to_string_lossy()])?;
                Ok(staging.join("etc"))
            }
        }
    }

    /// O que restaurar `id` faria. O /etc do ponto fica à mão até o valor sair de cena.
    fn prepare(&self, id: &str) -> Result<Prepared, String> {
        let point = self.get(id).ok_or(kalango_i18n::trf("point {id} does not exist", &[("id", id.to_string())]))?;
        // (one folder for each: two requests about the same point do not empty each other's)
        let staging = Staging(self.state_dir.join("restaurando").join(format!("{id}-{}", crate::person_fs::random_name()?)));
        let src = self.etc_source(&point, &staging.0)?;
        let (old, new) = (tree(&src), tree(&self.root.join("etc")));
        let files = crate::apt::Files {
            erase: new.keys().filter(|k| !old.contains_key(*k)).map(|k| shown(k)).collect(),
            create: old.keys().filter(|k| !new.contains_key(*k)).map(|k| shown(k)).collect(),
            change: old.iter().filter(|(k, v)| new.get(*k).is_some_and(|n| n != *v)).map(|(k, _)| shown(k)).collect(),
        };
        let mut odd_names: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
        for k in new.keys().filter(|k| !old.contains_key(*k) && k.to_str().is_none()) {
            odd_names.entry(shown(k)).or_default().push(k.clone());
        }
        let (install, remove, extra) = self.package_diff(&point)?;
        Ok(Prepared { point, files, odd_names, install, remove, extra, src, _staging: staging })
    }

    /// What going back to `id` does, whole, for the approval: the files of /etc, and the packages as apt answers with the
    /// /etc of the point (its repositories, not today's).
    pub fn approval_plan(&self, id: &str) -> Result<AptPlan, String> {
        Ok(self.plan_of(&self.prepare(id)?).plan)
    }

    /// The whole point when that can be; else without the packages whose earlier version the package lists on this computer do
    /// not have, said on the approval, when apt can do the rest and no package stays that the point did not have; else nothing,
    /// and why. The /etc of the point is without what the installation of such a package made (users, groups, settings, links
    /// that start it), which no list of dpkg has: with it, that package breaks, and dpkg may stop for all of them. One that
    /// stays and the point had, in another version, keeps the files of /etc that dpkg says are its own.
    fn plan_of(&self, p: &Prepared) -> Planned {
        let ask = |install: &[String], remove: &[String]| AptPlan::new(crate::apt::restore_commands(install, remove), Some(&p.src), self.state_dir);
        let whole = ask(&p.install, &p.remove);
        let Some(error) = whole.error().map(str::to_string) else {
            return Planned { plan: whole.with_files(p.files.clone()), install: p.install.clone(), remove: p.remove.clone() };
        };
        let gone = crate::apt::no_longer_there(&p.install, &p.src, self.state_dir).unwrap_or_default();
        if gone.is_empty() {
            return Planned { plan: whole, install: p.install.clone(), remove: p.remove.clone() };
        }
        let install: Vec<String> = p.install.iter().filter(|w| !gone.contains(w)).cloned().collect();
        let part = ask(&install, &p.remove);
        let error = part.error().map(str::to_string).or_else(|| (!part.leaves_only_the_point(&p.extra, &install, &gone)).then_some(error)).or_else(|| self.accounts_that_leave(p));
        if let Some(error) = error {
            let why = trf("nothing was changed: the package lists on this computer do not have the earlier version of these packages, and the rest cannot go back without them: {list}. Fetching the lists again may bring it, if a repository that has it is still set up ({error})",
                &[("list", gone.join(", ")), ("error", error)]);
            return Planned { plan: part.refused(why), install: p.install.clone(), remove: p.remove.clone() };
        }
        let theirs = crate::apt::etc_files_of(&gone.iter().map(|w| w.split([':', '=']).next().unwrap_or(w).to_string()).collect());
        let files = crate::apt::Files { erase: p.files.erase.iter().filter(|f| !theirs.contains(*f)).cloned().collect(), ..p.files.clone() };
        Planned { plan: part.with_files(files).without(gone), install, remove: p.remove.clone() }
    }

    /// The users and groups made after the point, in words: they leave with /etc, and a package that stays in its present version
    /// may be the one that made them, and need them. (Which package made one is written nowhere.)
    fn accounts_that_leave(&self, p: &Prepared) -> Option<String> {
        match Accounts::of(&p.src).and_then(|then| Ok(Accounts::of(&self.root.join("etc"))?.not_in(&then))) {
            Ok(names) if names.is_empty() => None,
            Ok(names) => Some(trf("these users or groups were made after the point and would leave: {list}", &[("list", names.join(", "))])),
            Err(e) => Some(e),
        }
    }

    /// What to install (`name:arch=version`) and to remove (`name:arch`) for the packages to be the ones of the point; and all
    /// that are on the machine and the point did not have, also the ones left half installed.
    fn package_diff(&self, p: &Point) -> Result<(Vec<String>, Vec<String>, Vec<String>), String> {
        let file = self.dir().join(&p.id).join("pacotes.tsv");
        if !self.packages_enabled() || !file.exists() {
            return Ok((vec![], vec![], vec![]));
        }
        let parse = |t: &str| -> BTreeMap<String, String> { t.lines().filter_map(|l| l.split_once('\t')).map(|(a, b)| (a.to_string(), b.to_string())).collect() };
        let saved = parse(&std::fs::read_to_string(&file).map_err(|e| e.to_string())?);
        let cur_raw = run("dpkg-query", &["-W", "-f", "${db:Status-Abbrev}\t${Package}:${Architecture}\t${Version}\n"])?;
        let cur = with_state(&cur_raw, &|s| s == b'i');
        let instalar = saved.iter().filter(|(k, v)| cur.get(*k) != Some(*v)).map(|(k, v)| format!("{k}={v}")).collect();
        let remover = cur.keys().filter(|k| !saved.contains_key(*k)).cloned().collect();
        // (not `n`, not installed, nor `c`, of which only the settings are left)
        let there = with_state(&cur_raw, &|s| !matches!(s, b'n' | b'c'));
        Ok((instalar, remover, there.into_keys().filter(|k| !saved.contains_key(k)).collect()))
    }

    /// O que restaurar `id` mudaria, sem mudar nada. `simulate`: pergunta ao apt se os pacotes podem mesmo voltar.
    pub fn preview(&self, id: &str, simulate: bool) -> Result<Value, String> {
        let p = self.prepare(id)?;
        if !simulate {
            return Ok(json!({"simulado": true, "ponto": p.point, "plano": told(&p.files, &p.install, &p.remove)}));
        }
        let planned = self.plan_of(&p);
        let mut v = json!({"simulado": true, "ponto": p.point, "plano": planned.told()});
        if let Some(e) = planned.plan.error() {
            v["impossivel"] = json!(e);
        }
        if let Some(t) = planned.plan.told_not_back() {
            v["nao_volta"] = json!(t);
        }
        Ok(v)
    }

    /// Restaura o ponto `id`, se o que isso faz agora ainda é o que foi aprovado; um erro: nada mudou. Se parar no meio, o
    /// /etc volta a ser o de antes, e o resultado diz (`falhou`) o que aconteceu.
    /// `asked_by`: who is told if kalangod itself ends before the end.
    pub fn restore(&self, id: &str, approved: &AptPlan, asked_by: &Value) -> Result<Value, String> {
        let turn = crate::apt::turn();
        let p = self.prepare(id)?;
        let planned = self.plan_of(&p);
        let plan = &planned.plan;
        if let Some(e) = plan.error() {
            return Err(e.to_string());
        }
        if plan.hash() != approved.hash() {
            return Err(crate::apt::changed_since());
        }
        // a própria restauração vira desfazível: guarda o estado de agora antes
        let before = self.create(&trf("before restoring {id}", &[("id", id.to_string())]), false, &[id])?;
        let mut v = json!({"ponto": p.point, "plano": planned.told(), "ponto_anterior": before.id});
        if let Some(t) = plan.told_not_back() {
            v["nao_volta"] = json!(t);
        }
        let _under_way = UnderWay::new(self.state_dir, json!({"ponto": id, "anterior": before.id, "pedido": asked_by}))?;
        let (mut output, mut vanished, mut unlisted, mut packages_changed) = (String::new(), Vec::new(), Vec::new(), false);
        let done = self.change_etc(&p, plan.files().unwrap_or(&p.files), Some(&before)).and_then(|_| plan.commands().iter().try_for_each(|cmd| {
            let r = crate::apt::run(&turn, plan, cmd, self.state_dir)?;
            packages_changed |= !r.nothing_changed();
            output += &r.output;
            vanished.extend(r.vanished);
            unlisted.extend(r.unlisted);
            r.error.map_or(Ok(()), Err)
        }));
        if !vanished.is_empty() {
            v["sumiram"] = json!(vanished);
        }
        if !unlisted.is_empty() {
            v["fora_do_cartao"] = json!(unlisted);
        }
        v["saida_pacotes"] = json!(output);
        if let Err(e) = done {
            // (what could not be changed, such as an immutable file, could not be put back either, and is as it was)
            let back = self.prepare(&before.id).and_then(|b| self.change_etc(&b, &b.files, None).or_else(|e| self.prepare(&before.id)?.files.is_empty().then_some(()).ok_or(e)));
            v["falhou"] = json!(match back {
                Ok(()) if !packages_changed => return Err(trf("going back to the point failed, and everything is as it was: {error}", &[("error", e)])),
                Ok(()) => trf("going back to the point failed: {error}. The files of /etc are as they were, but some packages changed", &[("error", e)]),
                Err(other) => trf("going back to the point failed: {error}. The files of /etc could not be put back as they were: {other}", &[("error", e), ("other", other)]),
            });
        }
        Ok(v)
    }

    /// Makes /etc the one of the point, with dpkg's owners of files to match: a line of them with a user or group that leaves
    /// with /etc would stop dpkg for every package, so it leaves first. `undo`: the point that goes back from this, where
    /// what leaves is written down.
    fn change_etc(&self, p: &Prepared, files: &crate::apt::Files, undo: Option<&Point>) -> Result<(), String> {
        let (leave, come) = self.owners(p)?;
        if let Some(u) = undo.filter(|_| !leave.is_empty()) {
            let f = self.dir().join(&u.id).join(TAKEN_OVERRIDES);
            std::fs::write(&f, leave.join(&b'\n')).map_err(|e| format!("{}: {e}", f.display()))?;
        }
        leave.iter().try_for_each(|l| override_with("--remove", l))?;
        let done = self.put_etc(&p.src, files, &p.odd_names);
        // (also when it stopped in the middle: whoever's owner is there)
        let back = if come.is_empty() { Ok(()) } else { overrides(Path::new(OVERRIDES)).and_then(|now| to_put_back(&come, &now, &|kind, name| known(kind, name)).iter().try_for_each(|l| override_with("--add", l))) };
        done.and(back)
    }

    /// The lines of dpkg's `statoverride` that leave when /etc becomes the one of the point, and the ones that come back: those
    /// that left on the way from it, and those it had whose user or group comes back with it.
    fn owners(&self, p: &Prepared) -> Result<(Vec<Line>, Vec<Line>), String> {
        if !self.packages_enabled() {
            return Ok(Default::default());
        }
        let (then, today) = (Accounts::of(&p.src)?, Accounts::of(&self.root.join("etc"))?);
        // (one that is not in today's files, and is known, comes from elsewhere, and stays)
        let after = |kind, name: &[u8]| then.has(kind, name) || !today.has(kind, name) && known(kind, name);
        let leave = overrides(Path::new(OVERRIDES))?.into_iter().filter(|l| !owner_known(l, &after)).collect();
        let dir = self.dir().join(&p.point.id);
        let mut come = overrides(&dir.join(TAKEN_OVERRIDES))?;
        come.extend(overrides(&dir.join(SAVED_OVERRIDES))?.into_iter().filter(|l| !owner_known(l, &known)));
        Ok((leave, come))
    }

    /// Makes the files of /etc the ones of the point.
    fn put_etc(&self, src: &Path, files: &crate::apt::Files, odd_names: &BTreeMap<String, Vec<PathBuf>>) -> Result<(), String> {
        let dst = self.root.join("etc");
        // 1. apaga o que não existia no ponto (mais fundo primeiro)
        let mut erase = files.erase.clone();
        erase.sort_by_key(|k| std::cmp::Reverse(k.matches('/').count()));
        for rel in erase.iter().flat_map(|e| odd_names.get(e).cloned().unwrap_or_default().into_iter().chain([PathBuf::from(e)])) {
            let t = dst.join(rel);
            match std::fs::symlink_metadata(&t) {
                Ok(m) if m.is_dir() => std::fs::remove_dir_all(&t),
                Ok(_) => std::fs::remove_file(&t),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e),
            }.map_err(|e| format!("{}: {e}", t.display()))?;
        }
        // 2. copia o conteúdo do ponto por cima, preservando dono, modo, horários e links
        run("cp", &["-a", "--reflink=auto", "--remove-destination", "-T", &src.to_string_lossy(), &dst.to_string_lossy()]).map(|_| ())
    }
}

/// The packages (`name:arch`, version) that `dpkg-query` lists in one of these states: the second letter of what it writes
/// first. The first letter is only what somebody wants of the package: one kept from changing (`hi`) is installed too.
fn with_state(list: &str, state: &dyn Fn(u8) -> bool) -> BTreeMap<String, String> {
    let of = |l: &str| -> Option<(String, String)> {
        let mut f = l.split('\t');
        let (is, name, version) = (f.next()?, f.next()?, f.next()?);
        is.as_bytes().get(1).is_some_and(|s| state(*s)).then(|| (name.to_string(), version.to_string()))
    };
    list.lines().filter_map(of).collect()
}

/// The owners and modes of files that dpkg was told to use in place of the package's (`user group mode path`).
const OVERRIDES: &str = "/var/lib/dpkg/statoverride";
/// In a point: the ones there were, and the ones that going back to another point took away.
const SAVED_OVERRIDES: &str = "statoverride";
const TAKEN_OVERRIDES: &str = "statoverride-retiradas";

type Line = Vec<u8>;

#[derive(Clone, Copy)]
enum Kind {
    User,
    Group,
}

/// The users and groups in the files of an /etc.
struct Accounts([BTreeSet<Vec<u8>>; 2]);

impl Accounts {
    fn of(etc: &Path) -> Result<Accounts, String> {
        let names = |file: &str| -> Result<BTreeSet<Vec<u8>>, String> {
            let f = etc.join(file);
            let all = std::fs::read(&f).map_err(|e| format!("{}: {e}", f.display()))?;
            Ok(all.split(|b| *b == b'\n').filter_map(|l| l.split(|b| *b == b':').next()).filter(|n| !n.is_empty()).map(<[u8]>::to_vec).collect())
        };
        Ok(Accounts([names("passwd")?, names("group")?]))
    }

    fn has(&self, kind: Kind, name: &[u8]) -> bool {
        self.0[kind as usize].contains(name)
    }

    /// The users and groups here that `other` does not have, each name once.
    fn not_in(&self, other: &Accounts) -> Vec<String> {
        let new: BTreeSet<_> = self.0.iter().zip(&other.0).flat_map(|(a, b)| a.iter().filter(|n| !b.contains(*n))).map(|n| String::from_utf8_lossy(n).into_owned()).collect();
        new.into_iter().collect()
    }
}

/// Whether this machine knows the user or group now, from its files or from elsewhere.
fn known(kind: Kind, name: &[u8]) -> bool {
    let Ok(name) = std::str::from_utf8(name) else { return false };
    match kind {
        Kind::User => nix::unistd::User::from_name(name).is_ok_and(|u| u.is_some()),
        Kind::Group => nix::unistd::Group::from_name(name).is_ok_and(|g| g.is_some()),
    }
}

/// The lines of a `statoverride` (none when it is not there).
fn overrides(file: &Path) -> Result<Vec<Line>, String> {
    match std::fs::read(file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        r => Ok(r.map_err(|e| format!("{}: {e}", file.display()))?.split(|b| *b == b'\n').filter(|l| parts(l).is_some()).map(<[u8]>::to_vec).collect()),
    }
}

/// User, group, mode, path.
fn parts(line: &[u8]) -> Option<[&[u8]; 4]> {
    line.splitn(4, |b| *b == b' ').collect::<Vec<_>>().try_into().ok()
}

/// Whether the user and the group of a line are ones that `has` knows (a number needs nobody to know it).
fn owner_known(line: &[u8], has: &dyn Fn(Kind, &[u8]) -> bool) -> bool {
    let is = |kind, name: &[u8]| name.starts_with(b"#") || has(kind, name);
    parts(line).is_some_and(|[user, group, ..]| is(Kind::User, user) && is(Kind::Group, group))
}

/// Of the lines of `come`, the ones that dpkg can have: with an owner, and for a file that has no other line now.
fn to_put_back(come: &[Line], now: &[Line], has: &dyn Fn(Kind, &[u8]) -> bool) -> Vec<Line> {
    let mut taken: BTreeSet<&[u8]> = now.iter().filter_map(|l| parts(l)).map(|[.., path]| path).collect();
    come.iter().filter(|l| owner_known(l, has) && parts(l).is_some_and(|[.., path]| taken.insert(path))).cloned().collect()
}

/// `--remove` or `--add` of a line. (It changes what dpkg does with the file from the next time it writes it, not the file.)
fn override_with(what: &str, line: &[u8]) -> Result<(), String> {
    let Some(all) = parts(line) else { return Ok(()) };
    let args = if what == "--remove" { &all[3..] } else { &all[..] };
    let o = kalango_proc::command("dpkg-statoverride").arg(what).args(args.iter().map(|a| OsStr::from_bytes(a))).env("LC_ALL", "C").output().map_err(|e| format!("dpkg-statoverride: {e}"))?;
    if o.status.success() { Ok(()) } else { Err(format!("dpkg-statoverride {what} {}: {}", String::from_utf8_lossy(all[3]), String::from_utf8_lossy(&o.stderr).trim())) }
}

/// A restore under way, written down while it lasts: what is left of one that kalangod did not live to finish.
struct UnderWay(PathBuf);

const UNDER_WAY: &str = "restauracao-em-andamento.json";

impl UnderWay {
    fn new(state_dir: &Path, what: Value) -> Result<UnderWay, String> {
        let f = state_dir.join(UNDER_WAY);
        let io = |e: std::io::Error| format!("{}: {e}", f.display());
        std::fs::write(&f, what.to_string()).and_then(|_| std::fs::File::open(&f)?.sync_all()).map_err(io)?;
        Ok(UnderWay(f))
    }
}

impl Drop for UnderWay {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// When kalangod starts: the restore it did not finish, if any (`{ponto, anterior, pedido}`), and the copies of /etc and the
/// package folders of work that ended with it go away.
pub fn unfinished(state_dir: &Path) -> Option<Value> {
    let _ = std::fs::remove_dir_all(state_dir.join("restaurando"));
    for e in std::fs::read_dir(state_dir).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with("apt-") && e.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
    let f = UnderWay(state_dir.join(UNDER_WAY));
    let text = std::fs::read_to_string(&f.0).ok()?;
    Some(serde_json::from_str(&text).unwrap_or_default())
}

/// A restore point ready to be put back.
struct Prepared {
    point: Point,
    files: crate::apt::Files,
    /// the real names of the files to erase whose name is not text, by how they are shown
    odd_names: BTreeMap<String, Vec<PathBuf>>,
    install: Vec<String>,
    remove: Vec<String>,
    /// every package there is now and the point did not have
    extra: Vec<String>,
    src: PathBuf,
    _staging: Staging,
}

/// What going back does, and the packages it was made from.
struct Planned {
    plan: AptPlan,
    install: Vec<String>,
    remove: Vec<String>,
}

impl Planned {
    fn told(&self) -> Value {
        told(self.plan.files().unwrap_or(&crate::apt::Files::default()), &self.install, &self.remove)
    }
}

fn told(files: &crate::apt::Files, install: &[String], remove: &[String]) -> Value {
    json!({
        "etc": {"apagar": files.erase, "recriar": files.create, "trocar": files.change},
        "pacotes": {"instalar": install, "remover": remove},
    })
}

struct Staging(PathBuf);

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A file's name, for a person to read.
fn shown(name: &Path) -> String {
    name.to_string_lossy().into_owned()
}

/// Árvore de arquivos relativa a `base`, com uma "assinatura" de cada entrada (tipo, modo, dono, tamanho, conteúdo).
fn tree(base: &Path) -> BTreeMap<PathBuf, String> {
    use std::os::unix::fs::MetadataExt;
    let mut out = BTreeMap::new();
    let mut stack = vec![base.to_path_buf()];
    let mut seen = BTreeSet::new();
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let path = e.path();
            let Ok(m) = std::fs::symlink_metadata(&path) else { continue };
            let rel = path.strip_prefix(base).unwrap().to_path_buf();
            let sig = if m.file_type().is_symlink() {
                format!("l {:?}", std::fs::read_link(&path).unwrap_or_default())
            } else if m.is_dir() {
                if seen.insert(m.ino()) {
                    stack.push(path.clone());
                }
                format!("d {:o} {}:{}", m.mode(), m.uid(), m.gid())
            } else {
                let h = std::fs::read(&path).map(|b| fnv(&b)).unwrap_or(0);
                format!("f {:o} {}:{} {} {h:x}", m.mode(), m.uid(), m.gid(), m.len())
            };
            out.insert(rel, sig);
        }
    }
    out
}

fn fnv(b: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for x in b {
        h ^= *x as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_restore_that_did_not_end_is_known_at_the_next_start() {
        let d = tempfile::tempdir().unwrap();
        for f in ["restaurando/p1-x/etc", "apt-123/archives", "pontos/p1"] {
            std::fs::create_dir_all(d.path().join(f)).unwrap();
        }
        let left = || ["restaurando", "apt-123", "pontos/p1", UNDER_WAY].map(|f| d.path().join(f).exists());
        std::mem::forget(UnderWay::new(d.path(), json!({"ponto": "p1", "anterior": "p2", "pedido": {"uid": 1000}})).unwrap());
        assert_eq!(unfinished(d.path()).unwrap()["anterior"], "p2");
        assert_eq!(left(), [false, false, true, false]);
        assert!(unfinished(d.path()).is_none(), "told once");
        drop(UnderWay::new(d.path(), json!({})).unwrap());
        assert!(unfinished(d.path()).is_none(), "one that ended leaves nothing");
    }

    /// A file that cannot be deleted is an error, not an "ok" with it still there.
    #[test]
    fn a_file_that_stays_is_said() {
        use std::os::unix::fs::PermissionsExt;
        if nix::unistd::geteuid().is_root() {
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let (root, state) = (d.path().join("root"), d.path().join("state"));
        std::fs::create_dir_all(root.join("etc/closed")).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(root.join("etc/kept"), "1").unwrap();
        let store = Store { root: &root, state_dir: &state, max: 5 };
        let point = store.create("x", false, &[]).unwrap();
        std::fs::write(root.join("etc/closed/new"), "2").unwrap();
        let mode = |m: u32| std::fs::set_permissions(root.join("etc/closed"), std::fs::Permissions::from_mode(m)).unwrap();
        mode(0o555);
        let r = store.prepare(&point.id).and_then(|p| store.change_etc(&p, &p.files, None));
        mode(0o755);
        assert!(r.unwrap_err().contains("closed/new") && root.join("etc/closed/new").exists());
        store.prepare(&point.id).and_then(|p| store.change_etc(&p, &p.files, None)).unwrap();
        assert!(!root.join("etc/closed/new").exists());
    }

    #[test]
    fn a_package_kept_from_changing_is_installed_too() {
        let list = "ii \ta:amd64\t1\nhi \tkept:all\t2\nrc \tleft:all\t3\nun \tnever:\t\niF \thalf:all\t4\niHR\todd:all\t5\n";
        let names = |state: &dyn Fn(u8) -> bool| with_state(list, state).into_keys().collect::<Vec<_>>();
        assert_eq!(names(&|s| s == b'i'), ["a:amd64", "kept:all"]);
        assert_eq!(names(&|s| !matches!(s, b'n' | b'c')), ["a:amd64", "half:all", "kept:all", "odd:all"]);
        assert_eq!(with_state(list, &|s| s == b'i')["kept:all"], "2");
    }

    #[test]
    fn a_file_whose_name_is_not_text_is_erased_too() {
        let d = tempfile::tempdir().unwrap();
        let (root, state) = (d.path().join("root"), d.path().join("state"));
        std::fs::create_dir_all(root.join("etc")).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        let store = Store { root: &root, state_dir: &state, max: 5 };
        let point = store.create("x", false, &[]).unwrap();
        // (two that a person sees with the same name, a folder, and one whose name is really what is shown of the others)
        let names: [&[u8]; 4] = [b"new-\xff", b"new-\xfe", b"folder-\xff", "new-\u{fffd}".as_bytes()];
        for n in names {
            let p = root.join("etc").join(OsStr::from_bytes(n));
            if n.starts_with(b"folder") { std::fs::create_dir(&p).and_then(|_| std::fs::write(p.join("x"), "1")).unwrap() } else { std::fs::write(&p, "1").unwrap() }
        }
        let p = store.prepare(&point.id).unwrap();
        assert!(p.files.erase.contains(&"new-\u{fffd}".to_string()));
        store.change_etc(&p, &p.files, None).unwrap();
        assert_eq!(std::fs::read_dir(root.join("etc")).unwrap().count(), 0);
    }

    #[test]
    fn the_owners_that_leave_with_etc_leave_dpkg_too_and_come_back() {
        let d = tempfile::tempdir().unwrap();
        let etc = |name: &str, passwd: &str, group: &str| {
            std::fs::create_dir(d.path().join(name)).unwrap();
            std::fs::write(d.path().join(name).join("passwd"), passwd).unwrap();
            std::fs::write(d.path().join(name).join("group"), group).unwrap();
            Accounts::of(&d.path().join(name)).unwrap()
        };
        let then = etc("then", "root:x:0:0::/:/bin/sh\n", "root:x:0:\n");
        let today = etc("today", "root:x:0:0::/:/bin/sh\nmail:x:104:108::/:/bin/sh\n", "root:x:0:\ndrop:x:109:\n");
        assert!(then.has(Kind::User, b"root") && !then.has(Kind::Group, b"drop") && today.has(Kind::Group, b"drop") && !today.has(Kind::User, b"drop"));
        assert!(Accounts::of(&d.path().join("not-there")).is_err());
        assert_eq!((today.not_in(&then), then.not_in(&today)), (vec!["drop".to_string(), "mail".to_string()], vec![]));

        let file = d.path().join("statoverride");
        std::fs::write(&file, "root drop 2555 /usr/sbin/post drop\nmail root 755 /var/m\nroot root 4755 /usr/bin/x\n#104 #109 755 /var/n\n").unwrap();
        let all = overrides(&file).unwrap();
        assert_eq!((all.len(), parts(&all[0]).unwrap()), (4, [&b"root"[..], b"drop", b"2555", b"/usr/sbin/post drop"]));
        assert!(overrides(&d.path().join("none")).unwrap().is_empty());
        let has = |a: &'static str| move |_: Kind, name: &[u8]| a.split(' ').any(|n| n.as_bytes() == name);
        let leave: Vec<Line> = all.iter().filter(|l| !owner_known(l, &|k, n| then.has(k, n))).cloned().collect();
        assert_eq!(leave, all[..2]);
        assert_eq!(to_put_back(&leave, &all[2..], &has("root mail drop")), leave);
        assert_eq!(to_put_back(&leave, &all[2..], &has("root mail")), all[1..2], "one with no owner would stop dpkg");
        assert_eq!(to_put_back(&leave, &all[1..], &has("root mail drop")), all[..1], "one that dpkg has already");
        assert_eq!(to_put_back(&[leave.clone(), leave.clone()].concat(), &[], &has("root mail drop")), leave, "once each");
    }
}
