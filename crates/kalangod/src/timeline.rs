//! Linha do tempo: registro só de acréscimo de cada chamada, com o inverso quando a ação é reversível.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::OpenOptions;
use std::os::unix::fs::FileExt;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub id: u64,
    pub time: u64,
    pub caller: String,
    pub uid: u32,
    pub pid: i32,
    pub tool: String,
    pub level: String,
    pub args: Value,
    /// "ok", "negado", "erro", "simulado", "aguardando", "desfeito"
    pub status: String,
    pub summary: String,
    /// Chamada que desfaz esta (ferramenta + argumentos), quando existe.
    pub inverse: Option<Value>,
    pub restore_point: Option<String>,
    /// A small picture of the screen after an action on it (`tela.*`): the file's name in the state folder's
    /// `tela/`, read back through `kalango/miniatura` by its owner only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub miniatura: Option<String>,
    /// The action changed a file that runs at the person's next login: `{"arquivos": [...], "automatico": bool}`
    /// ("automatico": the person lets these changes go ahead without asking, so the agents center tells them).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup: Option<Value>,
    /// The action went ahead because the person's "Aprovar sozinho" let it through (design page 31): `{"confianca":
    /// 94, "motivo": "trash"}` — the d1 said "safe" with that confidence, for that reason of its closed list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub d1: Option<Value>,
}

pub struct Timeline {
    path: PathBuf,
    lock: Mutex<u64>,
}

/// The record that the account in `args.uid` starts again from nothing (the guest left).
pub const STARTS_AGAIN: &str = "convidado.saiu";
/// Whose the records of an account that started again are: nobody's. Only root sees them.
const NOBODY: u32 = u32::MAX;

/// What an account did before it started again is not the next person's: not to be seen, and not to be undone.
/// (From the last record to the first, once: the accounts that started again after the record being looked at.)
fn disown(mut all: Vec<Entry>) -> Vec<Entry> {
    let mut again = std::collections::HashSet::new();
    for e in all.iter_mut().rev() {
        if e.uid == 0 {
            if e.tool == STARTS_AGAIN {
                again.extend(e.args["uid"].as_u64());
            }
        } else if again.contains(&u64::from(e.uid)) {
            e.uid = NOBODY;
        }
    }
    all
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl Timeline {
    pub fn open(dir: &Path) -> std::io::Result<Timeline> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join("linha-do-tempo.jsonl");
        let last = Self::read_all_from(&path).last().map(|e| e.id).unwrap_or(0);
        Ok(Timeline { path, lock: Mutex::new(last) })
    }

    fn read_all_from(path: &Path) -> Vec<Entry> {
        let Ok(f) = std::fs::File::open(path) else { return vec![] };
        // (by bytes: a record cut in the middle of a letter, by a power cut or a full disk, is only itself lost)
        BufReader::new(f).split(b'\n').map_while(Result::ok).filter_map(|l| serde_json::from_slice(&l).ok()).collect()
    }

    pub fn append(&self, e: Entry) -> u64 {
        self.write(e).0
    }

    /// As `append`, for a record that others depend on: says when it could not be written.
    pub fn append_checked(&self, e: Entry) -> std::io::Result<u64> {
        let (id, written) = self.write(e);
        written.map(|()| id)
    }

    fn write(&self, mut e: Entry) -> (u64, std::io::Result<()>) {
        let mut last = self.lock.lock().unwrap();
        *last += 1;
        e.id = *last;
        e.time = now();
        let line = serde_json::to_string(&e).unwrap_or_default();
        let written = OpenOptions::new().create(true).read(true).append(true).open(&self.path).and_then(|mut f| {
            let before = f.metadata()?.len();
            let mut last = [b'\n'];
            if before > 0 {
                f.read_exact_at(&mut last, before - 1)?;
            }
            // (after a record cut short, on a line of its own: together neither could be read)
            let start = if last == [b'\n'] { "" } else { "\n" };
            // (what a full disk let through is taken back)
            f.write_all(format!("{start}{line}\n").as_bytes()).inspect_err(|_| drop(f.set_len(before)))
        });
        (e.id, written)
    }

    pub fn all(&self) -> Vec<Entry> {
        let _g = self.lock.lock().unwrap();
        disown(Self::read_all_from(&self.path))
    }

    pub fn get(&self, id: u64) -> Option<Entry> {
        self.all().into_iter().find(|e| e.id == id)
    }

    /// The ids already undone (each "desfeito" record points at the one it undid).
    pub fn undone_ids(&self) -> std::collections::BTreeSet<u64> {
        self.all().iter().filter(|e| e.status == "desfeito").filter_map(|e| e.args.get("id").and_then(Value::as_u64)).collect()
    }

    pub fn is_undone(&self, id: u64) -> bool {
        self.all().iter().any(|e| e.status == "desfeito" && e.args.get("id").and_then(Value::as_u64) == Some(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Entry {
        Entry { id: 0, time: 0, caller: "x".into(), uid: 1000, pid: 1, tool: "arquivos.mover".into(), level: "usuario".into(), args: Value::Null, status: "ok".into(), summary: String::new(),
            inverse: None, restore_point: None, miniatura: None, startup: None, d1: None }
    }

    #[test]
    fn a_record_cut_short_takes_no_other_with_it() {
        let d = tempfile::tempdir().unwrap();
        let t = Timeline::open(d.path()).unwrap();
        let first = t.append(sample());
        // the power went out in the middle of a letter of the second one
        let path = d.path().join("linha-do-tempo.jsonl");
        let mut bytes = std::fs::read(&path).unwrap();
        bytes.extend_from_slice(b"{\"id\":2,\"resumo\":\"instala\xc3");
        std::fs::write(&path, bytes).unwrap();
        let t = Timeline::open(d.path()).unwrap();
        let next = t.append(sample());
        assert!(next > first);
        assert_eq!(Timeline::open(d.path()).unwrap().all().iter().map(|e| e.id).collect::<Vec<_>>(), [first, next]);
    }

    #[test]
    fn what_a_guest_did_is_not_of_the_next_one() {
        let d = tempfile::tempdir().unwrap();
        let t = Timeline::open(d.path()).unwrap();
        let add = |uid: u32, tool: &str, args: Value| {
            t.append(Entry { id: 0, time: 0, caller: "x".into(), uid, pid: 1, tool: tool.into(), level: "usuario".into(), args, status: "ok".into(), summary: String::new(),
                inverse: None, restore_point: None, miniatura: None, startup: None, d1: None })
        };
        let (first, person) = (add(997, "arquivos.mover", Value::Null), add(1000, "arquivos.mover", Value::Null));
        // (only root's record counts: a guest does not write off its own actions)
        add(997, STARTS_AGAIN, serde_json::json!({"uid": 1000}));
        assert_eq!(t.get(person).unwrap().uid, 1000);
        add(0, STARTS_AGAIN, serde_json::json!({"uid": 997}));
        let second = add(997, "arquivos.mover", Value::Null);
        let whose = |id| t.get(id).unwrap().uid;
        assert_eq!((whose(first), whose(person), whose(second)), (NOBODY, 1000, 997));
        // (and again: the second is nobody's now, the third is the account's)
        add(0, STARTS_AGAIN, serde_json::json!({"uid": 997}));
        let third = add(997, "arquivos.mover", Value::Null);
        assert_eq!((whose(first), whose(person), whose(second), whose(third)), (NOBODY, 1000, NOBODY, 997));
    }
}
