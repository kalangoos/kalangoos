//! Pontos de restauração, criados antes de toda ação do nível sistema.
//!
//! Cada ponto guarda a configuração do sistema (/etc) e a lista exata de pacotes instalados (nome e versão):
//! - raiz em btrfs: snapshot somente leitura da raiz (via snapper quando existe, senão `btrfs subvolume snapshot`);
//! - outros sistemas de arquivos (ext4…): cópia compactada do /etc.
//!
//! Restaurar um ponto devolve o /etc ao estado do ponto (inclusive apagando o que foi criado depois) e reinstala ou
//! remove pacotes até a lista bater. Antes de restaurar, um novo ponto é criado: a restauração também se desfaz.

use crate::apt::{AptPlan, NotBack};
use kalango_i18n::trf;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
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
                let ii: String = list.lines().filter(|l| l.starts_with("ii")).map(|l| format!("{}\n", l.split_once('\t').map(|x| x.1).unwrap_or(""))).collect();
                pacotes = ii.lines().count();
                std::fs::write(d.join("pacotes.tsv"), ii).map_err(|e| e.to_string())?;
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
            erase: new.keys().filter(|k| !old.contains_key(*k)).cloned().collect(),
            create: old.keys().filter(|k| !new.contains_key(*k)).cloned().collect(),
            change: old.iter().filter(|(k, v)| new.get(*k).is_some_and(|n| n != *v)).map(|(k, _)| k.clone()).collect(),
        };
        let (install, remove) = self.package_diff(&point)?;
        Ok(Prepared { point, files, install, remove, src, _staging: staging })
    }

    /// What going back to `id` does, whole, for the approval: the files of /etc, and the packages as apt answers with the
    /// /etc of the point (its repositories, not today's).
    pub fn approval_plan(&self, id: &str) -> Result<AptPlan, String> {
        Ok(self.plan_of(&self.prepare(id)?).plan)
    }

    /// The whole point when that can be; else what can, with the rest said: without the packages whose earlier version no
    /// repository has any more, or with the files of /etc alone. A package that stays keeps its own files in /etc.
    fn plan_of(&self, p: &Prepared) -> Planned {
        let ask = |install: &[String], remove: &[String]| AptPlan::new(crate::apt::restore_commands(install, remove), Some(&p.src), self.state_dir);
        let whole = ask(&p.install, &p.remove);
        let Some(error) = whole.error().map(str::to_string) else {
            return Planned { plan: whole.with_files(p.files.clone()), install: p.install.clone(), remove: p.remove.clone() };
        };
        let name = |w: &String| w.split([':', '=']).next().unwrap_or(w).to_string();
        let files = |stay: &BTreeSet<String>| {
            let theirs = crate::apt::etc_files_of(stay);
            crate::apt::Files { erase: p.files.erase.iter().filter(|f| !theirs.contains(*f)).cloned().collect(), ..p.files.clone() }
        };
        let gone = crate::apt::no_longer_there(&p.install, &p.src, self.state_dir).unwrap_or_default();
        if !gone.is_empty() {
            let install: Vec<String> = p.install.iter().filter(|w| !gone.contains(w)).cloned().collect();
            let (part, stay) = (ask(&install, &p.remove), gone.iter().map(name).collect());
            if part.error().is_none() && !part.removes(&stay) {
                return Planned { plan: part.with_files(files(&stay)).without(NotBack::Versions(gone)), install, remove: p.remove.clone() };
            }
        }
        let files = files(&p.install.iter().chain(&p.remove).map(name).collect());
        if files.is_empty() {
            return Planned { plan: whole, install: p.install.clone(), remove: p.remove.clone() };
        }
        Planned { plan: AptPlan::default().with_files(files).without(NotBack::Packages(error)), install: vec![], remove: vec![] }
    }

    fn package_diff(&self, p: &Point) -> Result<(Vec<String>, Vec<String>), String> {
        let file = self.dir().join(&p.id).join("pacotes.tsv");
        if !self.packages_enabled() || !file.exists() {
            return Ok((vec![], vec![]));
        }
        let parse = |t: &str| -> BTreeMap<String, String> { t.lines().filter_map(|l| l.split_once('\t')).map(|(a, b)| (a.to_string(), b.to_string())).collect() };
        let saved = parse(&std::fs::read_to_string(&file).map_err(|e| e.to_string())?);
        let cur_raw = run("dpkg-query", &["-W", "-f", "${db:Status-Abbrev}\t${Package}:${Architecture}\t${Version}\n"])?;
        let cur = parse(&cur_raw.lines().filter(|l| l.starts_with("ii")).filter_map(|l| l.split_once('\t').map(|x| x.1)).collect::<Vec<_>>().join("\n"));
        let instalar = saved.iter().filter(|(k, v)| cur.get(*k) != Some(*v)).map(|(k, v)| format!("{k}={v}")).collect();
        let remover = cur.keys().filter(|k| !saved.contains_key(*k)).cloned().collect();
        Ok((instalar, remover))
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
        let done = self.put_etc(&p.src, plan.files().unwrap_or(&p.files)).and_then(|_| plan.commands().iter().try_for_each(|cmd| {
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
            let back = self.prepare(&before.id).and_then(|b| self.put_etc(&b.src, &b.files).or_else(|e| self.prepare(&before.id)?.files.is_empty().then_some(()).ok_or(e)));
            v["falhou"] = json!(match back {
                Ok(()) if !packages_changed => return Err(trf("going back to the point failed, and everything is as it was: {error}", &[("error", e)])),
                Ok(()) => trf("going back to the point failed: {error}. The files of /etc are as they were, but some packages changed", &[("error", e)]),
                Err(other) => trf("going back to the point failed: {error}. The files of /etc could not be put back as they were: {other}", &[("error", e), ("other", other)]),
            });
        }
        Ok(v)
    }

    /// Makes /etc the one of the point.
    fn put_etc(&self, src: &Path, files: &crate::apt::Files) -> Result<(), String> {
        let dst = self.root.join("etc");
        // 1. apaga o que não existia no ponto (mais fundo primeiro)
        let mut erase = files.erase.clone();
        erase.sort_by_key(|k| std::cmp::Reverse(k.matches('/').count()));
        for rel in &erase {
            let t = dst.join(rel);
            match std::fs::symlink_metadata(&t) {
                Ok(m) if m.is_dir() => std::fs::remove_dir_all(&t),
                Ok(_) => std::fs::remove_file(&t),
                Err(_) => Ok(()),
            }.map_err(|e| format!("{}: {e}", t.display()))?;
        }
        // 2. copia o conteúdo do ponto por cima, preservando dono, modo, horários e links
        run("cp", &["-a", "--reflink=auto", "--remove-destination", "-T", &src.to_string_lossy(), &dst.to_string_lossy()]).map(|_| ())
    }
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
    install: Vec<String>,
    remove: Vec<String>,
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

/// Árvore de arquivos relativa a `base`, com uma "assinatura" de cada entrada (tipo, modo, dono, tamanho, conteúdo).
fn tree(base: &Path) -> BTreeMap<String, String> {
    use std::os::unix::fs::MetadataExt;
    let mut out = BTreeMap::new();
    let mut stack = vec![base.to_path_buf()];
    let mut seen = BTreeSet::new();
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let path = e.path();
            let Ok(m) = std::fs::symlink_metadata(&path) else { continue };
            let rel = path.strip_prefix(base).unwrap().to_string_lossy().into_owned();
            let sig = if m.file_type().is_symlink() {
                format!("l {}", std::fs::read_link(&path).map(|l| l.to_string_lossy().into_owned()).unwrap_or_default())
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
        let r = store.prepare(&point.id).and_then(|p| store.put_etc(&p.src, &p.files));
        mode(0o755);
        assert!(r.unwrap_err().contains("closed/new") && root.join("etc/closed/new").exists());
        store.prepare(&point.id).and_then(|p| store.put_etc(&p.src, &p.files)).unwrap();
        assert!(!root.join("etc/closed/new").exists());
    }
}
