//! Every program our code starts is written in imagem/programas.txt, and nothing there is stale. The image is built from a
//! minimal Ubuntu, so a program that every developer has may not be in it, and the button that needs it does nothing:
//! imagem/construir.sh compares the same list with what the image really has.
//!
//! All our programs start others through `kalango_proc::command` (clippy refuses `Command::new`), so this follows it: the
//! name given there, or given to a function that passes its own argument on to it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn files(dir: &Path, want: &dyn Fn(&Path) -> bool, into: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            files(&p, want, into);
        } else if want(&p) {
            into.push(p);
        }
    }
}

/// `text` with the inside of strings, characters and comments turned into spaces (same length), so that brackets and names
/// found in it are code.
fn code(text: &str) -> Vec<u8> {
    let b = text.as_bytes();
    let mut out = b.to_vec();
    let mut i = 0;
    let blank = |out: &mut [u8], from: usize, to: usize| out[from..to].iter_mut().filter(|c| **c != b'\n').for_each(|c| *c = b' ');
    while i < b.len() {
        let rest = &b[i..];
        if rest.starts_with(b"//") {
            let end = rest.iter().position(|c| *c == b'\n').map_or(b.len(), |n| i + n);
            blank(&mut out, i, end);
            i = end;
        } else if rest.starts_with(b"/*") {
            let end = text[i..].find("*/").map_or(b.len(), |n| i + n + 2);
            blank(&mut out, i, end);
            i = end;
        } else if (rest[0] == b'r') && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_')) && rest[1..].iter().find(|c| **c != b'#') == Some(&b'"') {
            let hashes = rest[1..].iter().take_while(|c| **c == b'#').count();
            let start = i + 2 + hashes;
            let close = format!("\"{}", "#".repeat(hashes));
            let end = text[start..].find(&close).map_or(b.len(), |n| start + n);
            blank(&mut out, start, end);
            i = (end + close.len()).min(b.len());
        } else if rest[0] == b'"' {
            let mut j = i + 1;
            while j < b.len() && b[j] != b'"' {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            blank(&mut out, i + 1, j.min(b.len()));
            i = j + 1;
        } else if rest[0] == b'\'' {
            // (a lifetime has no closing quote right after its first character)
            let n = text[i + 1..].chars().next().map_or(1, char::len_utf8);
            if rest.get(1) == Some(&b'\\') {
                let end = rest[3..].iter().position(|c| *c == b'\'').map_or(b.len(), |k| i + 3 + k);
                blank(&mut out, i + 1, end);
                i = end + 1;
            } else if rest.get(1 + n) == Some(&b'\'') {
                blank(&mut out, i + 1, i + 1 + n);
                i += n + 2;
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    out
}

/// Where the bracket opened at `open` closes.
fn closing(code: &[u8], open: usize) -> usize {
    let mut depth = 0i32;
    for (i, c) in code.iter().enumerate().skip(open) {
        match c {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return i;
        }
    }
    code.len() - 1
}

struct Function {
    name: String,
    params: Vec<String>,
    body: (usize, usize),
}

struct Source {
    krate: String,
    path: String,
    text: String,
    code: Vec<u8>,
    functions: Vec<Function>,
}

fn word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// Where `name` is in the code as a whole word, right before `next`.
fn uses(code: &[u8], name: &str, next: u8, (from, to): (usize, usize)) -> Vec<usize> {
    let n = name.as_bytes();
    (from..to.saturating_sub(n.len())).filter(|&i| code[i..].starts_with(n) && code.get(i + n.len()) == Some(&next) && (i == 0 || name.starts_with('.') || !word(code[i - 1]))).collect()
}

/// The arguments between the bracket at `open` and its end.
fn arguments(s: &Source, open: usize) -> Vec<(usize, usize)> {
    let end = closing(&s.code, open);
    let (mut out, mut from, mut i) = (Vec::new(), open + 1, open + 1);
    while i < end {
        match s.code[i] {
            b'(' | b'[' | b'{' => i = closing(&s.code, i),
            b',' => {
                out.push((from, i));
                from = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if !s.text[from..end].trim().is_empty() {
        out.push((from, end));
    }
    out
}

impl Source {
    fn read(root: &Path, p: &Path) -> Source {
        let path = p.strip_prefix(root).unwrap().display().to_string();
        let text = std::fs::read_to_string(p).unwrap();
        let mut code = code(&text);
        // what exists only in tests is not in the image
        while let Some(at) = find(&code, b"#[cfg(test)]", 0) {
            let open = (at..code.len()).find(|&i| code[i] == b'{' || code[i] == b';').unwrap_or(code.len() - 1);
            let end = if code[open] == b'{' { closing(&code, open) } else { open };
            code[at..=end].iter_mut().filter(|c| **c != b'\n').for_each(|c| *c = b' ');
        }
        let mut s = Source { krate: path.split('/').nth(1).unwrap().into(), path, text, code, functions: Vec::new() };
        let mut i = 0;
        while let Some(at) = find(&s.code, b"fn ", i) {
            i = at + 3;
            if at > 0 && word(s.code[at - 1]) {
                continue;
            }
            let name: String = s.code[i..].iter().take_while(|c| word(**c)).map(|c| *c as char).collect();
            let Some(open) = (i + name.len()..s.code.len()).find(|&k| s.code[k] == b'(').filter(|_| !name.is_empty()) else { continue };
            let after = closing(&s.code, open);
            let Some(body) = (after..s.code.len()).find(|&k| s.code[k] == b'{' || s.code[k] == b';').filter(|&k| s.code[k] == b'{') else { continue };
            let params = arguments(&s, open).into_iter().map(|(a, b)| s.text[a..b].split(':').next().unwrap_or("").trim().trim_start_matches("mut ").to_string()).filter(|p| !p.ends_with("self")).collect();
            let end = closing(&s.code, body);
            s.functions.push(Function { name, params, body: (body, end) });
        }
        s
    }

    /// The function a place is in.
    fn around(&self, at: usize) -> Option<&Function> {
        self.functions.iter().filter(|f| f.body.0 < at && at < f.body.1).min_by_key(|f| f.body.1 - f.body.0)
    }

    /// The program names written between two places: strings that look like one.
    fn names(&self, (from, to): (usize, usize)) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut i = from;
        while let Some(a) = (i..to).find(|&k| self.code[k] == b'"') {
            let Some(b) = (a + 1..self.code.len()).find(|&k| self.code[k] == b'"') else { break };
            let name = &self.text[a + 1..b];
            let last = name.rsplit('/').next().unwrap_or("");
            let plain = !last.is_empty() && last.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "-_.+".contains(c)) && last.starts_with(|c: char| c.is_ascii_lowercase());
            let a_file = name.starts_with("/proc/") || name.starts_with("/sys/") || name.starts_with("/etc/");
            if plain && !a_file && (name == last || name.starts_with('/')) {
                out.insert(last.to_string());
            }
            i = b + 1;
        }
        out
    }
}

fn find(code: &[u8], what: &[u8], from: usize) -> Option<usize> {
    code.get(from..)?.windows(what.len()).position(|w| w == what).map(|n| n + from)
}

/// Whether the function `name` used at `at` in `s` is the one of `def`: the same file's, the module's that is written before
/// it, or one brought in by a `use`.
fn same(s: &Source, at: usize, name: &str, def: &Source) -> bool {
    if s.krate != def.krate {
        return false;
    }
    let before = &s.text[..at];
    let Some(path) = before.strip_suffix("::") else {
        let own = s.functions.iter().any(|f| f.name == name);
        let brought = s.text.lines().any(|l| l.trim_start().trim_start_matches("pub ").starts_with("use ") && l.split(|c: char| !c.is_alphanumeric() && c != '_').any(|w| w == name || w == "*"));
        return if own || before.ends_with('.') { s.path == def.path } else { brought };
    };
    let module = path.rsplit(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or("");
    match module {
        "Self" | "self" => s.path == def.path,
        "super" | "crate" => true,
        m => def.path.ends_with(&format!("/{m}.rs")) || def.path.ends_with(&format!("/{m}/mod.rs")),
    }
}

/// The names written in the functions called between two places (`nmcli()`, `agent_binary()`).
fn said(sources: &[Source], s: &Source, (from, to): (usize, usize)) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for open in (from..to).filter(|&i| s.code[i] == b'(') {
        let start = (from..open).rev().find(|&i| !word(s.code[i])).map_or(from, |i| i + 1);
        let name = &s.text[start..open];
        for t in sources.iter().filter(|t| !name.is_empty() && same(s, start, name, t)) {
            for f in t.functions.iter().filter(|f| f.name == name) {
                out.extend(t.names(f.body));
            }
        }
    }
    out
}

/// The programs started, each with a place; and the places where the name cannot be read in the code.
fn started(sources: &[Source]) -> (BTreeMap<String, String>, BTreeSet<String>) {
    // functions that start the program they are given: (file, name, which argument)
    let mut starters: BTreeSet<(String, String, usize)> = BTreeSet::new();
    let (mut programs, mut unread) = (BTreeMap::new(), BTreeSet::new());
    loop {
        let before = starters.len();
        programs.clear();
        unread.clear();
        for s in sources {
            let all = (0, s.code.len());
            let mut given: Vec<(usize, (usize, usize))> = Vec::new();
            // (the installer's own way, and the shell's two for an app, which put the program in a list of words; and the
            // installer's, inside the new system)
            for (start, n) in [("kalango_proc::command", 0), ("Command::new", 0), ("app_command", 1), ("program_command", 1), (".chroot", 0)] {
                for at in uses(&s.code, start, b'(', all).into_iter().filter(|at| !s.text[..*at].ends_with("fn ")) {
                    given.extend(arguments(s, at + start.len()).get(n).map(|a| (at, *a)));
                }
            }
            for (path, name, n) in &starters {
                let Some(def) = sources.iter().find(|d| d.path == *path && d.krate == s.krate) else { continue };
                for at in uses(&s.code, name, b'(', all).into_iter().filter(|at| !s.text[..*at].ends_with("fn ") && same(s, *at, name, def)) {
                    // (one the function was given under that name, not the one of the file)
                    if s.around(at).is_some_and(|f| f.params.contains(name)) {
                        continue;
                    }
                    given.extend(arguments(s, at + name.len()).get(*n).map(|a| (at, *a)));
                }
            }
            for (at, arg) in given {
                let text = s.text[arg.0..arg.1].trim().trim_start_matches('&').trim();
                let mut names = s.names(arg);
                if text.starts_with('[') {
                    // (a command in a list: the rest are its arguments)
                    names = s.text[arg.0..arg.1].split('"').nth(1).map(str::to_string).into_iter().collect();
                }
                let inside = s.around(at);
                let bare: String = text.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
                if let (true, Some(f)) = (names.is_empty(), inside) {
                    if let Some(n) = f.params.iter().position(|p| *p == bare).filter(|_| bare == text) {
                        starters.insert((s.path.clone(), f.name.clone(), n));
                        continue;
                    }
                    // a variable: what it was given last, in the same function
                    let given = (f.body.0..at).rev().filter(|_| !bare.is_empty()).find_map(|k| {
                        let before = &s.code[..k];
                        let next = s.code.get(k + bare.len())?;
                        if !s.code[k..].starts_with(bare.as_bytes()) {
                            return None;
                        }
                        let ends = |what: &str| before.ends_with(what.as_bytes());
                        match next {
                            b' ' if ends("for ") => Some((k, b'{')),
                            b' ' | b':' if ends("let ") || ends("let mut ") => Some((k, b';')),
                            b')' if ends("let Some(") => Some((k, b'{')),
                            _ => None,
                        }
                    });
                    if let Some((k, stop)) = given {
                        let mut end = k + bare.len() + 1;
                        while end < s.code.len() && s.code[end] != stop {
                            end = if matches!(s.code[end], b'(' | b'[' | b'{') { closing(&s.code, end) + 1 } else { end + 1 };
                        }
                        let place = (k, end.min(s.code.len()));
                        names = s.names(place);
                        if names.is_empty() {
                            names = said(sources, s, place);
                        }
                    }
                }
                if names.is_empty() {
                    names = said(sources, s, arg);
                }
                if names.is_empty() {
                    unread.insert(format!("{} {}", s.path, text.split_whitespace().collect::<Vec<_>>().join(" ")));
                }
                for n in names {
                    programs.entry(n).or_insert_with(|| format!("{}:{}", s.path, s.text[..at].matches('\n').count() + 1));
                }
            }
        }
        if starters.len() == before {
            return (programs, unread);
        }
    }
}

#[test]
fn every_program_we_start_is_in_the_list_of_the_image() {
    let root = root();
    let mut all = Vec::new();
    files(&root.join("crates"), &|p| p.extension().is_some_and(|x| x == "rs") && !p.file_stem().is_some_and(|n| n.to_string_lossy().ends_with("tests")) && p.components().any(|c| c.as_os_str() == "src"), &mut all);
    all.sort();
    let sources: Vec<Source> = all.iter().map(|p| Source::read(&root, p)).collect();
    let (programs, unread) = started(&sources);
    assert!(programs.len() > 60, "this reads almost nothing: {programs:?}");
    let list = std::fs::read_to_string(root.join("imagem/programas.txt")).unwrap();
    let lines: Vec<&str> = list.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
    let listed: BTreeSet<&str> = lines.iter().filter(|l| !l.starts_with("? ")).map(|l| l.split_whitespace().next().unwrap()).collect();
    let explained: BTreeSet<&str> = lines.iter().filter_map(|l| l.strip_prefix("? ")).map(|l| l.split(" = ").next().unwrap().trim()).collect();
    let mut wrong: Vec<String> = programs.iter().filter(|(p, _)| !listed.contains(p.as_str())).map(|(p, at)| format!("{p} (started in {at}) is not in imagem/programas.txt")).collect();
    wrong.extend(unread.iter().filter(|u| !explained.contains(u.as_str())).map(|u| format!("the program started here cannot be read in the code: ? {u} = which ones")));
    // (a program of a script, or of one of the places that cannot be read, has to say so: `= where`)
    let elsewhere: BTreeSet<&str> = lines.iter().filter(|l| l.contains(" @ ")).map(|l| l.split_whitespace().next().unwrap()).collect();
    wrong.extend(listed.iter().filter(|p| !programs.contains_key(**p) && !elsewhere.contains(**p)).map(|p| format!("{p}: nothing starts it any more")));
    wrong.extend(explained.iter().filter(|u| !unread.contains(**u)).map(|u| format!("{u}: not there any more")));
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn the_names_are_found_however_they_are_given() {
    let text = r##"
        fn a() { kalango_proc::command("one").arg("not-this"); }
        fn sh(prog: &str, args: &[&str]) { kalango_proc::command(prog).args(args); }
        fn more(x: u8, prog: &str) { sh(prog, &[]) }
        fn b() { sh("two", &["no"]); more(1, "/usr/sbin/three"); }
        fn named() -> String { std::env::var("X_FOUR").unwrap_or_else(|| "four".into()) }
        fn c() { kalango_proc::command(named()); let p = if x { "five" } else { "six" }; kalango_proc::command(&p); }
        fn h() { let p = "old"; let p = "twelve"; kalango_proc::command(p); if let Some(t) = found() { kalango_proc::command(t); } }
        fn found() -> Option<&'static str> { ["thirteen"].into_iter().find(|_| Path::new("/proc/self/exe").exists()) }
        fn g() { let bin = named(); kalango_proc::command(&bin); Command::new("ten"); c.chroot(&["fourteen", "not-this"], None); crate::apps::app_command("org.App", "eleven"); }
        fn d(v: &[String]) { for q in ["seven", "eight"] { kalango_proc::command(q); } kalango_proc::command(&v[0]); }
        // kalango_proc::command("comment")
        const S: &str = r#"kalango_proc::command("string")"#;
        #[cfg(test)]
        mod tests { fn t() { kalango_proc::command("test"); let c = '{'; } }
        fn e<'a>(s: &'a str) { let brace = '}'; kalango_proc::command("nine"); }
    "##;
    let d = std::env::temp_dir().join(format!("kalango-programs-{}", std::process::id()));
    std::fs::create_dir_all(d.join("crates/x/src")).unwrap();
    std::fs::write(d.join("crates/x/src/a.rs"), text).unwrap();
    let s = Source::read(&d, &d.join("crates/x/src/a.rs"));
    std::fs::remove_dir_all(&d).unwrap();
    let (programs, unread) = started(&[s]);
    assert_eq!(programs.keys().map(String::as_str).collect::<Vec<_>>(), ["eight", "eleven", "five", "four", "fourteen", "nine", "one", "seven", "six", "ten", "thirteen", "three", "twelve", "two"]);
    assert_eq!(unread.into_iter().collect::<Vec<_>>(), ["crates/x/src/a.rs v[0]"]);
}
