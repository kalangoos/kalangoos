//! Organising a folder of the person: the files directly in it go into subfolders by kind, in one go.
//!
//! The agent says the folder (and, if it wants, the subfolders and their extensions); kalangod reads the folder and works
//! out the list of moves itself. The person sees that exact list on one card, and what was approved is that list: each
//! file is known by its identity (device, inode, size, time of the last change) as it was when she was asked, and a file
//! that changed or appeared since is not touched. Nothing leaves the folder, nothing is overwritten, and one undo puts
//! everything back.

use super::*;
use crate::sandbox::{check_change_path, check_path, resolve_existing, Grant};
use std::path::{Component, Path, PathBuf};

pub const ORGANIZE: &str = "arquivos.organizar";
/// The undo of one organising: every file back to where it was (only kalangod's undo calls it).
pub const PUT_BACK: &str = "arquivos.desorganizar";

/// The most files of one card, and the most their names may weigh: past it nobody reviews a list, and the request would be
/// refused as too large (`approval::MAX_REVIEW_BYTES`). The rest is told, for another request.
const MOST_FILES: usize = 300;
const MOST_NAME_BYTES: usize = 24 * 1024;

/// The subfolders by kind when the agent names none, with their extensions.
const KINDS: &[(&str, &[&str])] = &[
    (n_("PDFs"), &["pdf"]),
    (n_("Images"), &["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "tif", "tiff", "heic", "avif"]),
    (n_("Videos"), &["mp4", "mkv", "webm", "mov", "avi", "m4v"]),
    (n_("Music"), &["mp3", "flac", "ogg", "opus", "wav", "m4a", "aac"]),
    (n_("Documents"), &["txt", "md", "doc", "docx", "odt", "rtf", "xls", "xlsx", "ods", "csv", "ppt", "pptx", "odp", "epub"]),
    (n_("Installers"), &["deb", "rpm", "appimage", "flatpak", "flatpakref", "snap", "exe", "msi", "iso", "img"]),
    (n_("Archives"), &["zip", "tar", "gz", "tgz", "xz", "bz2", "zst", "7z", "rar"]),
];

pub fn tools() -> Vec<Tool> {
    vec![
        Tool { name: ORGANIZE, description: n_("Organises a folder: moves all its files into subfolders by kind at once (PDFs, Images, Documents…), after the person approves the list"), level: Level::Usuario, effect: Effect::Escreve, reversible: true,
            schema: || obj(json!({
                "caminho": {"type": "string", "description": "the folder, absolute or starting with ~"},
                "grupos": {"type": "array", "description": "only to choose the subfolders yourself; leave out for the usual kinds", "items": obj(json!({
                    "pasta": {"type": "string", "description": "name of the subfolder"},
                    "extensoes": {"type": "array", "items": {"type": "string"}, "description": "for example [\"pdf\"]"}}), &["pasta", "extensoes"])},
            }), &["caminho"]), run: |_, _| Err(tr("this action only runs after the person approves its list").into()) },
        Tool { name: PUT_BACK, description: n_("Puts back the files of an organised folder (used by undo)"), level: Level::Usuario, effect: Effect::Escreve, reversible: false,
            schema: || obj(json!({
                "caminho": {"type": "string"}, "identidade": {"type": "array", "items": {"type": "integer"}},
                "itens": {"type": "array", "items": obj(json!({"de": {"type": "string"}, "para": {"type": "string"}, "id": {"type": "array", "items": {"type": "integer"}}}), &["de", "para", "id"])},
                "criadas": {"type": "array", "items": {"type": "string"}}}), &["caminho", "identidade", "itens", "criadas"]), run: put_back },
    ]
}

/// One move: from the folder itself (`name`) into its subfolder `folder`, for the file with this identity.
#[derive(Debug, Clone, PartialEq)]
pub struct Move {
    pub name: String,
    pub folder: String,
    id: Value,
}

/// What an organising would do: the list the person approves, and what stays with its reason.
#[derive(Debug)]
pub struct Plan {
    /// the folder as asked, and the real one (links followed)
    pub shown: PathBuf,
    real: PathBuf,
    folder_id: Value,
    pub moves: Vec<Move>,
    /// (the file, why it stays)
    pub stay: Vec<(String, String)>,
    /// files past the limit of one card
    pub later: usize,
}

fn extension(name: &str) -> Option<String> {
    Path::new(name).extension().map(|e| e.to_string_lossy().to_lowercase())
}

/// The subfolders and their extensions: the agent's, or the usual kinds. A subfolder is one plain name: no path, not
/// hidden, nothing in it that reads differently from what it is.
fn groups(args: &Value) -> Result<Vec<(String, Vec<String>)>, String> {
    let Some(list) = args.get("grupos").and_then(Value::as_array).filter(|l| !l.is_empty()) else {
        return Ok(KINDS.iter().map(|(n, e)| (tr(n).to_string(), e.iter().map(|x| x.to_string()).collect())).collect());
    };
    list.iter()
        .map(|g| {
            let name = g["pasta"].as_str().unwrap_or("").trim().trim_end_matches('/').to_string();
            let plain = !name.is_empty() && name.len() <= 80 && !name.starts_with('.') && !name.contains('/') && kalango_i18n::safe_text(&name) == name;
            if !plain {
                return Err(trf("invalid name: {v}", &[("v", format!("{name:?}"))]));
            }
            let ext = strings(g, "extensoes").iter().map(|e| e.trim().trim_start_matches("*.").trim_start_matches('.').to_lowercase()).filter(|e| !e.is_empty()).collect();
            Ok((name, ext))
        })
        .collect()
}

/// Which files go where, from what the folder holds (`entries`: name, kind of entry, identity). `stays` says why a file that
/// has a subfolder may not be moved (a protected or startup path). Pure, so the rules are tested without a folder.
#[allow(clippy::type_complexity)]
fn choose(entries: &[Value], groups: &[(String, Vec<String>)], stays: &dyn Fn(&str, &str) -> Option<String>) -> (Vec<Move>, Vec<(String, String)>, usize) {
    let (mut moves, mut stay, mut later, mut bytes) = (Vec::new(), Vec::new(), 0, 0);
    let is_dir = |n: &str| entries.iter().find(|e| e["nome"] == n).map(|e| e["tipo"] == "pasta");
    for e in entries {
        let name = e["nome"].as_str().unwrap_or("");
        // (hidden files belong to programs; folders stay as they are)
        if name.is_empty() || name.starts_with('.') || e["tipo"] == "pasta" {
            continue;
        }
        if e["tipo"] != "arquivo" {
            stay.push((name.to_string(), tr("it is a link or not a regular file").to_string()));
            continue;
        }
        let ext = extension(name);
        let Some((folder, _)) = groups.iter().find(|(_, x)| ext.as_ref().is_some_and(|e| x.contains(e))) else {
            stay.push((name.to_string(), tr("no subfolder for its kind").to_string()));
            continue;
        };
        if is_dir(folder) == Some(false) {
            stay.push((name.to_string(), trf("there is already a file called {name}", &[("name", folder.clone())])));
            continue;
        }
        if let Some(why) = stays(name, folder) {
            stay.push((name.to_string(), why));
            continue;
        }
        bytes += name.len() + folder.len();
        if moves.len() >= MOST_FILES || bytes > MOST_NAME_BYTES {
            later += 1;
            continue;
        }
        moves.push(Move { name: name.to_string(), folder: folder.clone(), id: e["id"].clone() });
    }
    (moves, stay, later)
}

/// Reads the folder as the person and works out the moves. Nothing is changed.
pub fn plan(c: &Ctx, args: &Value) -> Result<Plan, String> {
    let groups = groups(args)?;
    let (rule, cfg) = (c.rule, c.cfg);
    let shown = check_path(s(args, "caminho")?, c.peer, &rule.allowed_paths, &cfg.protected_paths)?;
    let real = resolve_existing(&shown);
    // (reached through a link: the card and the timeline name the folder that changes, not the link)
    let shown = if crate::policy::normalize(&shown) == real { shown } else { check_path(&real.display().to_string(), c.peer, &rule.allowed_paths, &cfg.protected_paths)? };
    // (as for any change outside the folders agents work in, which has a card of its own: not one line in this one)
    if let Some(st) = c.state {
        let work = crate::allowlist::candidates(st, c.peer);
        if !work.iter().any(|w| crate::policy::is_within(&real, w)) {
            let home = crate::allowlist::real_home(&c.peer.home);
            let folders = work.iter().map(|w| crate::startup::tilde(w, &home)).collect::<Vec<_>>().join(", ");
            return Err(trf("{path} is outside this agent's folders ({folders})", &[("path", crate::startup::tilde(&real, &home)), ("folders", folders)]));
        }
    }
    let rules = crate::sandbox::file_rules(c.peer, cfg, &rule.allowed_paths, &[], &[], &[]);
    let subs: Vec<&String> = groups.iter().map(|(n, _)| n).collect();
    let v = crate::sandbox::run_with_rules(c.peer, rules, json!({"tipo": "identidades", "caminho": real, "dentro": subs}))?;
    let entries = v["itens"].as_array().cloned().unwrap_or_default();
    let taken: std::collections::HashSet<String> = strings(&v, "dentro").into_iter().collect();
    let (moves, stay, later) = choose(&entries, &groups, &|name, folder| {
        for p in [real.join(name), real.join(folder).join(name)] {
            let raw = p.display().to_string();
            if let Err(e) = check_change_path(&raw, c.peer, &rule.allowed_paths, &cfg.protected_paths) {
                return Some(e);
            }
            // (a file that runs at login, or one with another name that may be one, is changed on its own card, with its warning)
            if crate::startup::startup_base(&raw, c.peer, cfg).is_some() {
                return Some(tr("it may run when you log in").to_string());
            }
        }
        taken.contains(&format!("{folder}/{name}")).then(|| trf("{folder} already has a file with this name", &[("folder", folder.to_string())]))
    });
    Ok(Plan { shown, real, folder_id: v["identidade"].clone(), moves, stay, later })
}

impl Plan {
    /// How many subfolders get something.
    fn folders(&self) -> usize {
        self.moves.iter().map(|m| &m.folder).collect::<std::collections::BTreeSet<_>>().len()
    }

    /// What the approval card shows: the folder, how many, and every move.
    pub fn card(&self, home: &Path) -> Value {
        json!({"tipo": "organizar", "caminho": crate::startup::tilde(&self.shown, home), "pastas": self.folders(), "ficam": self.stay.len(), "depois": self.later,
            "arquivos": self.moves.iter().map(|m| json!([m.name, format!("{}/", m.folder)])).collect::<Vec<_>>()})
    }

    /// The request in one line (the terminal's approval, the log).
    pub fn reason(&self, home: &Path) -> String {
        trf("organise {folder}: move {n} files into {m} subfolders", &[("folder", kalango_i18n::safe_text(&crate::startup::tilde(&self.shown, home))), ("n", self.moves.len().to_string()), ("m", self.folders().to_string())])
    }

    /// Why nothing is asked: there is nothing to move.
    pub fn nothing(&self) -> Option<(Value, String)> {
        self.moves.is_empty().then(|| {
            let text = trf("nothing to organise in {path}", &[("path", self.shown.display().to_string())]);
            (json!({"caminho": self.shown, "movidos": 0, "ficaram": told(&self.stay)}), text)
        })
    }
}

/// The files that stayed, for the answer: the first ones with their reason and how many more (the model reads this).
fn told(stay: &[(String, String)]) -> Value {
    const SHOWN: usize = 15;
    let mut v: Vec<Value> = stay.iter().take(SHOWN).map(|(n, w)| json!({"arquivo": n, "motivo": w})).collect();
    if stay.len() > SHOWN {
        v.push(json!(trf("and {n} more", &[("n", (stay.len() - SHOWN).to_string())])));
    }
    json!(v)
}

/// What the helper says of a file it did not move, in words.
fn reason_text(code: &str) -> String {
    match code {
        "mudou" => tr("it changed after the list was approved").into(),
        "existe" => tr("a file with this name is already there").into(),
        "sumiu" => tr("it is not there anymore").into(),
        other => other.to_string(),
    }
}

/// What a list of moves did: the ones done, the ones that stayed with their reason, the folders made.
struct Done {
    done: Vec<usize>,
    stayed: Vec<(usize, String)>,
    made: Vec<String>,
}

/// Runs a list of moves inside one folder in the confined helper.
fn run_list(c: &Ctx, real: &Path, folder_id: &Value, items: &[Value], clean: &[String]) -> Result<Done, String> {
    let t = [(real.to_path_buf(), Grant::Create), (real.to_path_buf(), Grant::Remove)];
    let rules = crate::sandbox::file_rules(c.peer, c.cfg, &c.rule.allowed_paths, &t, &c.startup_ok, &[]);
    let v = crate::sandbox::run_with_rules(c.peer, rules, json!({"tipo": "mover_lista", "pasta": real, "identidade": folder_id, "itens": items, "limpar": clean}))?;
    Ok(Done {
        done: v["feitos"].as_array().into_iter().flatten().filter_map(Value::as_u64).map(|n| n as usize).collect(),
        stayed: v["ficaram"].as_array().into_iter().flatten().filter_map(|x| Some((x[0].as_u64()? as usize, reason_text(x[1].as_str()?)))).collect(),
        made: strings(&v, "criadas"),
    })
}

/// Does the approved list. The moves are the plan's: nothing is read again to decide what moves.
pub fn run(c: &Ctx, p: &Plan) -> Result<Out, String> {
    let items: Vec<Value> = p.moves.iter().map(|m| json!({"de": m.name, "para": format!("{}/{}", m.folder, m.name), "id": m.id})).collect();
    let r = run_list(c, &p.real, &p.folder_id, &items, &[])?;
    let mut stay: Vec<(String, String)> = r.stayed.into_iter().filter_map(|(i, w)| p.moves.get(i).map(|m| (m.name.clone(), w))).collect();
    stay.extend(p.stay.iter().cloned());
    let moved: Vec<&Move> = r.done.iter().filter_map(|i| p.moves.get(*i)).collect();
    let mut folders: std::collections::BTreeMap<&str, usize> = Default::default();
    for m in &moved {
        *folders.entry(m.folder.as_str()).or_default() += 1;
    }
    let (path, n) = (p.shown.display().to_string(), moved.len().to_string());
    let summary = if stay.is_empty() && p.later == 0 {
        trf("organised {path}: {n} files moved", &[("path", path), ("n", n)])
    } else {
        trf("organised {path}: {n} files moved, {m} stayed", &[("path", path), ("n", n), ("m", (stay.len() + p.later).to_string())])
    };
    let mut value = json!({"caminho": p.shown, "movidos": moved.len(), "por_pasta": folders, "ficaram": told(&stay)});
    if p.later > 0 {
        value["para_outro_pedido"] = json!(p.later);
    }
    let inverse = (!moved.is_empty()).then(|| {
        json!({"ferramenta": PUT_BACK, "argumentos": {"caminho": p.shown, "identidade": p.folder_id, "criadas": r.made,
            "itens": moved.iter().map(|m| json!({"de": format!("{}/{}", m.folder, m.name), "para": m.name, "id": m.id})).collect::<Vec<_>>()}})
    });
    Ok(Out { value, summary, inverse })
}

/// A place inside the folder: one or two plain names, never a way out of it.
fn inside(raw: &str) -> bool {
    let p = Path::new(raw);
    (1..=2).contains(&p.components().count()) && p.components().all(|c| matches!(c, Component::Normal(_)))
}

/// The places an undo changes (`startup::changed_paths`: the gate looks at them as for any change).
pub fn changed(args: &Value) -> Vec<String> {
    let folder = PathBuf::from(args["caminho"].as_str().unwrap_or(""));
    // (the subfolders it takes away too)
    let made = args["criadas"].as_array().into_iter().flatten();
    args["itens"].as_array().into_iter().flatten().flat_map(|i| [&i["de"], &i["para"]]).chain(made).filter_map(Value::as_str).map(|x| folder.join(x).display().to_string()).collect()
}

fn put_back(c: &Ctx, a: &Value) -> Result<Out, String> {
    let shown = check_path(s(a, "caminho")?, c.peer, &c.rule.allowed_paths, &c.cfg.protected_paths)?;
    let real = resolve_existing(&shown);
    let items = a["itens"].as_array().cloned().unwrap_or_default();
    let made = strings(a, "criadas");
    for raw in items.iter().flat_map(|i| [i["de"].as_str(), i["para"].as_str()]).flatten().chain(made.iter().map(String::as_str)) {
        if !inside(raw) {
            return Err(trf("invalid name: {v}", &[("v", format!("{raw:?}"))]));
        }
        check_change_path(&real.join(raw).display().to_string(), c.peer, &c.rule.allowed_paths, &c.cfg.protected_paths)?;
    }
    let r = run_list(c, &real, &a["identidade"], &items, &made)?;
    let name = |i: usize| items.get(i).and_then(|x| x["para"].as_str()).unwrap_or("").to_string();
    let stay: Vec<(String, String)> = r.stayed.into_iter().map(|(i, w)| (name(i), w)).collect();
    if r.done.is_empty() && !stay.is_empty() {
        return Err(trf("no file could be put back: {why}", &[("why", stay[0].1.clone())]));
    }
    let (path, n) = (shown.display().to_string(), r.done.len().to_string());
    let summary = if stay.is_empty() {
        trf("put {n} files back in {path}", &[("n", n), ("path", path)])
    } else {
        trf("put {n} files back in {path}, {m} stayed", &[("n", n), ("path", path), ("m", stay.len().to_string())])
    };
    Ok(Out::read(json!({"caminho": shown, "voltaram": r.done.len(), "ficaram": told(&stay)}), summary))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str) -> Value {
        json!({"nome": name, "tipo": "arquivo", "id": [1, 2, 3, 4, 5]})
    }

    #[test]
    fn each_file_goes_by_its_kind_and_what_stays_says_why() {
        let g = vec![("PDFs".to_string(), vec!["pdf".to_string()]), ("Imagens".to_string(), vec!["png".to_string()])];
        let entries = [file("a.PDF"), file("b.png"), file("sem-tipo"), file(".escondido.pdf"), json!({"nome": "pasta.pdf", "tipo": "pasta"}),
            json!({"nome": "atalho.pdf", "tipo": "outro"}), json!({"nome": "Imagens", "tipo": "arquivo"}), file("protegido.pdf")];
        let (m, stay, later) = choose(&entries, &g, &|n, _| (n == "protegido.pdf").then(|| "protegido".to_string()));
        assert_eq!(m.iter().map(|m| (m.name.as_str(), m.folder.as_str())).collect::<Vec<_>>(), [("a.PDF", "PDFs")]);
        assert_eq!(stay.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["b.png", "sem-tipo", "atalho.pdf", "Imagens", "protegido.pdf"]);
        assert_eq!(later, 0);
    }

    #[test]
    fn a_list_nobody_reviews_is_cut_and_the_rest_counted() {
        let g = vec![("PDFs".to_string(), vec!["pdf".to_string()])];
        let entries: Vec<Value> = (0..MOST_FILES + 7).map(|i| file(&format!("{i}.pdf"))).collect();
        let (m, _, later) = choose(&entries, &g, &|_, _| None);
        assert_eq!((m.len(), later), (MOST_FILES, 7));
        let long: Vec<Value> = (0..200).map(|i| file(&format!("{i}{}.pdf", "x".repeat(240)))).collect();
        let (m, _, later) = choose(&long, &g, &|_, _| None);
        assert!(m.len() < 110 && m.len() + later == 200, "{} {later}", m.len());
    }

    #[test]
    fn a_subfolder_is_one_plain_name() {
        for bad in ["../fora", "a/b", "/tmp", ".config", "", "..", "x\u{202e}y"] {
            assert!(groups(&json!({"grupos": [{"pasta": bad, "extensoes": ["pdf"]}]})).is_err(), "{bad:?}");
        }
        assert_eq!(groups(&json!({"grupos": [{"pasta": "Contas/", "extensoes": ["*.PDF", ".csv"]}]})).unwrap(), [("Contas".to_string(), vec!["pdf".to_string(), "csv".to_string()])]);
        assert!(groups(&json!({})).unwrap().len() == KINDS.len());
    }

    #[test]
    fn an_undo_never_names_a_place_outside_the_folder() {
        assert!(inside("a.pdf") && inside("PDFs/a.pdf"));
        assert!(!inside("../a.pdf") && !inside("/etc/a") && !inside("a/b/c") && !inside("") && !inside("PDFs/../../a"));
    }
}
