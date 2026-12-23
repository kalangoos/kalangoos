//! Every program our code starts is written in imagem/programas.txt, and nothing there is stale. The image is built from a
//! minimal Ubuntu, so a program that every developer has may not be in it, and the button that needs it does nothing:
//! imagem/construir.sh compares the same list with what the image really has.
//!
//! This reads the source of every crate and follows the name to where it is written: through variables (every value they
//! are given), constants, the functions that return it, `if` and `match` (every branch), lists of words, and the functions
//! that pass their own argument on. It starts from everything that starts a program:
//!   - `kalango_proc::command` and `Command::new`, by any name a `use` gives them, and `exec…`;
//!   - `gio::Subprocess`, the terminal's and GLib's `spawn_async`, `gio::AppInfo::create_from_commandline`;
//!   - what is typed in a tab of our Terminal (`terminal::run`), and a `"command"` written in JSON (a shortcut of the
//!     person's): lines for a shell;
//!   - the program inside another: `sh -c`, `sudo`, `pkexec`, `timeout`, `env`, `systemd-run`… ([`WRAPPERS`]).
//!
//! And the scripts, the units and the desktop entries of `sessao/dist` and `crates/*/dist`.
//!
//! What it cannot read fails, and asks for a `?` line that says which programs those are. What it does NOT see, so a review
//! has to:
//!   - what a `?` line says: nobody checks that the programs it names are the ones, nor that they are in the list;
//!   - an environment variable that replaces a program (`KALANGO_LPSTAT`): the tests' and the developer's, it is left out;
//!   - a program started by another one that is not in [`WRAPPERS`] (`xdg-open` and the app it picks, `git` and its helpers),
//!     by a library, or by a service asked over D-Bus;
//!   - commands written by the person, by a connector or by the model (`tarefas.executar`, an MCP server's `npx`);
//!   - code made by a macro of ours, and what a closure of `map` changes in each word of a list (taken as the same word);
//!   - a text with a command that goes anywhere but the places above (a unit or a script written by the code, the binds of
//!     the compositor), and the files imagem/construir.sh writes by itself.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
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

/// A piece of a source: from, to.
type Span = (usize, usize);

struct Function {
    name: String,
    /// without `self`
    params: Vec<String>,
    method: bool,
    body: Span,
}

struct Source {
    krate: String,
    path: String,
    text: String,
    code: Vec<u8>,
    functions: Vec<Function>,
    /// where each word is
    words: HashMap<String, Vec<usize>>,
    /// what `use` brings: the name here, and its whole path
    uses: Vec<(String, String)>,
    /// where the `use`s are
    use_spans: Vec<Span>,
}

fn word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// The first place from `i` that is not a space.
fn skip(code: &[u8], i: usize) -> usize {
    (i..code.len()).find(|&k| !code[k].is_ascii_whitespace()).unwrap_or(code.len())
}

/// The first place from `i` that is neither a space nor an attribute.
fn after_attributes(code: &[u8], i: usize) -> usize {
    let mut i = skip(code, i);
    while code.get(i..).is_some_and(|c| c.starts_with(b"#[")) {
        i = skip(code, closing(code, i + 1) + 1);
    }
    i
}

/// The end of what comes before `i`, spaces aside.
fn back(code: &[u8], i: usize) -> usize {
    (0..i).rev().find(|&k| !code[k].is_ascii_whitespace()).map_or(0, |k| k + 1)
}

/// Whether the word `w` ends at `end`.
fn ends(code: &[u8], end: usize, w: &str) -> bool {
    code[..end].ends_with(w.as_bytes()) && (end == w.len() || !word(code[end - w.len() - 1]))
}

/// Whether the word `w` is at `i`.
fn starts(code: &[u8], i: usize, w: &str) -> bool {
    code.get(i..).is_some_and(|c| c.starts_with(w.as_bytes())) && code.get(i + w.len()).is_none_or(|c| !word(*c))
}

/// From `from`, the first place outside brackets where `stop` says so, or `to`.
fn until(code: &[u8], from: usize, to: usize, stop: impl Fn(usize) -> bool) -> usize {
    let mut i = from;
    while i < to {
        if stop(i) {
            return i;
        }
        i = if matches!(code[i], b'(' | b'[' | b'{') { closing(code, i) + 1 } else { i + 1 };
    }
    to
}

/// What the commas separate between two places (a closure's parameters are part of it; `<…>` is a bracket in types).
fn split(code: &[u8], (from, to): Span, types: bool) -> Vec<Span> {
    let (mut out, mut start, mut i, mut angle) = (Vec::new(), from, from, 0);
    while i < to {
        match code[i] {
            b'(' | b'[' | b'{' => i = closing(code, i),
            b'<' if types => angle += 1,
            b'>' if types && code[i - 1] != b'-' && code[i - 1] != b'=' => angle -= 1,
            b'|' if !types && (back(code, i) <= start || ends(code, back(code, i), "move")) => i = (i + 1..to).find(|&k| code[k] == b'|').unwrap_or(i),
            b',' if angle == 0 => {
                out.push((start, i));
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if skip(code, start) < to {
        out.push((start, to));
    }
    out
}

/// The name and the path of each thing a `use` brings (`a::{b, c as d}`).
fn used(tree: &str, prefix: &str, out: &mut Vec<(String, String)>) {
    let tree = tree.trim();
    let join = |p: &str| if prefix.is_empty() { p.trim().to_string() } else { format!("{prefix}::{}", p.trim()) };
    if let Some(open) = tree.find('{') {
        let inside = &tree[open + 1..tree.rfind('}').unwrap_or(tree.len())];
        let base = join(tree[..open].trim_end_matches("::"));
        let (mut depth, mut start) = (0, 0);
        for (i, c) in inside.char_indices().chain([(inside.len(), ',')]) {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                ',' if depth == 0 => {
                    if !inside[start..i].trim().is_empty() {
                        used(&inside[start..i], &base, out);
                    }
                    start = i + 1;
                }
                _ => {}
            }
        }
        return;
    }
    let (path, name) = tree.split_once(" as ").unwrap_or((tree, tree.rsplit("::").next().unwrap_or("")));
    if path == "self" {
        out.push((prefix.rsplit("::").next().unwrap_or("").into(), prefix.into()));
    } else {
        out.push((name.trim().into(), join(path)));
    }
}

fn find(code: &[u8], what: &[u8], from: usize) -> Option<usize> {
    code.get(from..)?.windows(what.len()).position(|w| w == what).map(|n| n + from)
}

impl Source {
    fn read(root: &Path, p: &Path) -> Source {
        Source::new(p.strip_prefix(root).unwrap().display().to_string(), std::fs::read_to_string(p).unwrap())
    }

    fn new(path: String, text: String) -> Source {
        let mut code = code(&text);
        // what exists only in tests is not in the image
        while let Some(at) = find(&code, b"#[cfg(test)]", 0) {
            let open = (at..code.len()).find(|&i| code[i] == b'{' || code[i] == b';').unwrap_or(code.len() - 1);
            let end = if code[open] == b'{' { closing(&code, open) } else { open };
            code[at..=end].iter_mut().filter(|c| **c != b'\n').for_each(|c| *c = b' ');
        }
        let krate = path.split('/').nth(1).unwrap_or("").into();
        let mut s = Source { krate, path, text, code, functions: Vec::new(), words: HashMap::new(), uses: Vec::new(), use_spans: Vec::new() };
        let mut i = 0;
        while i < s.code.len() {
            let n = s.code[i..].iter().take_while(|c| word(**c)).count();
            if n > 0 {
                s.words.entry(s.text[i..i + n].to_string()).or_default().push(i);
            }
            i += n.max(1);
        }
        for at in s.at("fn") {
            let i = skip(&s.code, at + 2);
            let name = s.word_at(i);
            let Some(open) = (i + name.len()..s.code.len()).find(|&k| s.code[k] == b'(').filter(|_| !name.is_empty()) else { continue };
            let after = closing(&s.code, open);
            let Some(body) = (after..s.code.len()).find(|&k| s.code[k] == b'{' || s.code[k] == b';').filter(|&k| s.code[k] == b'{') else { continue };
            let named = |(a, b): Span| s.text[a..b].split(':').next().unwrap_or("").trim().trim_start_matches("mut ").to_string();
            let mut params: Vec<String> = split(&s.code, (open + 1, after), true).into_iter().map(named).collect();
            let method = params.first().is_some_and(|p| p.ends_with("self"));
            if method {
                params.remove(0);
            }
            let end = closing(&s.code, body);
            s.functions.push(Function { name, params, method, body: (body, end) });
        }
        for at in s.at("use") {
            let end = (at..s.code.len()).find(|&k| s.code[k] == b';').unwrap_or(at + 3);
            let plain = String::from_utf8_lossy(&s.code[at + 3..end]).split_whitespace().collect::<Vec<_>>().join(" ");
            used(&plain, "", &mut s.uses);
            s.use_spans.push((at, end));
        }
        s
    }

    fn at(&self, w: &str) -> Vec<usize> {
        self.words.get(w).cloned().unwrap_or_default()
    }

    fn word_at(&self, i: usize) -> String {
        self.code[i..].iter().take_while(|c| word(**c)).map(|c| *c as char).collect()
    }

    /// The function a place is in.
    fn around(&self, at: usize) -> Option<usize> {
        let size = |f: &usize| self.functions[*f].body.1 - self.functions[*f].body.0;
        (0..self.functions.len()).filter(|&f| self.functions[f].body.0 < at && at < self.functions[f].body.1).min_by_key(size)
    }

    fn short(&self, (a, b): Span) -> String {
        self.text[a..b].trim().trim_start_matches('&').split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// The path written before the word at `at` (`crate::a` of `crate::a::b`), and where it starts.
    fn path_before(&self, at: usize) -> (&str, usize) {
        let mut i = at;
        while self.code[..i].ends_with(b"::") {
            let mut k = i - 2;
            while k > 0 && word(self.code[k - 1]) {
                k -= 1;
            }
            if k == i - 2 {
                break;
            }
            i = k;
        }
        (self.text[i..at].trim_end_matches("::"), i)
    }

    /// What the string at `at` says, and where it ends.
    fn string(&self, at: usize) -> Option<(String, usize)> {
        let c = &self.code;
        let raw = c[at] == b'r' && matches!(c.get(at + 1), Some(b'"' | b'#'));
        let mut open = at + usize::from(raw || (matches!(c[at], b'b' | b'c') && c.get(at + 1) == Some(&b'"')));
        let hashes = if raw { c[open..].iter().take_while(|c| **c == b'#').count() } else { 0 };
        open += hashes;
        if c.get(open) != Some(&b'"') {
            return None;
        }
        let close = (open + 1..c.len()).find(|&k| c[k] == b'"')?;
        let inside = &self.text[open + 1..close];
        if raw {
            return Some((inside.into(), close + 1 + hashes));
        }
        let (mut out, mut chars) = (String::new(), inside.chars().peekable());
        while let Some(ch) = chars.next() {
            match (ch, if ch == '\\' { chars.next() } else { None }) {
                ('\\', Some('n')) => out.push('\n'),
                ('\\', Some('t')) => out.push('\t'),
                ('\\', Some('\n')) => while chars.next_if(|c| c.is_whitespace()).is_some() {},
                ('\\', Some(c)) => out.push(c),
                (c, _) => out.push(c),
            }
        }
        Some((out, close + 1))
    }

    /// Whether a place is inside a `use`.
    fn in_use(&self, at: usize) -> bool {
        self.use_spans.iter().any(|(a, b)| *a < at && at < *b)
    }
}

/// How a value names a program: it is the name, the first word of a list, or a line for a shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Name,
    List,
    Line,
}

/// A word of a command.
#[derive(Clone, Debug)]
enum Word {
    Text(String),
    /// an expression of the source, one word
    One(Span),
    /// an expression of the source, a list of words
    Many(Span),
    /// something that is not known
    Hole,
}

/// How far a name is followed: past it, it is not read.
const DEEPEST: usize = 60;

/// The programs a value can be.
#[derive(Default, Debug)]
struct Found {
    names: BTreeSet<String>,
    /// the function's own arguments: source, function, which, how
    params: BTreeSet<(usize, usize, usize, Kind)>,
    unread: bool,
}

impl Found {
    fn unread() -> Found {
        Found { unread: true, ..Found::default() }
    }

    fn and(mut self, o: Found) -> Found {
        self.names.extend(o.names);
        self.params.extend(o.params);
        self.unread |= o.unread;
        self
    }

    fn nothing(&self) -> bool {
        self.names.is_empty() && self.params.is_empty() && !self.unread
    }
}

/// Where an expression is: its source, and the call that led there (whose arguments are the function's parameters).
#[derive(Clone, Copy)]
struct Place<'a> {
    s: usize,
    call: Option<&'a Call<'a>>,
}

struct Call<'a> {
    function: (usize, usize),
    args: Vec<Span>,
    from: Place<'a>,
}

/// The programs that start the one in their arguments: the options that take the next word, and how many words of its own
/// come before the program.
const WRAPPERS: &[(&str, &[&str], usize)] = &[
    ("sudo", &["-u", "-g", "-h", "-p", "-C", "-T", "-U", "-r", "-t", "-D", "-R", "--user", "--group"], 0),
    ("doas", &["-u", "-C"], 0),
    ("pkexec", &["--user"], 0),
    ("env", &["-u", "-C", "--unset", "--chdir"], 0),
    ("timeout", &["-s", "-k", "--signal", "--kill-after"], 1),
    ("systemd-run", &["-p", "-u", "-M", "-H", "-E", "-t", "--property", "--unit", "--slice", "--description", "--uid", "--gid", "--nice", "--working-directory", "--setenv", "--on-active", "--service-type"], 0),
    ("systemd-inhibit", &["--what", "--who", "--why", "--mode"], 0),
    ("setsid", &[], 0),
    ("nohup", &[], 0),
    ("nice", &["-n", "--adjustment"], 0),
    ("ionice", &["-c", "-n", "--class", "--classdata"], 0),
    ("stdbuf", &["-i", "-o", "-e"], 0),
    ("xargs", &["-n", "-P", "-I", "-d", "-L", "-s", "-a", "-E"], 0),
    ("flock", &["-w", "-E"], 1),
    ("chroot", &[], 1),
    ("dbus-run-session", &["--config-file", "--dbus-daemon"], 0),
    ("time", &["-f", "-o"], 0),
];
const SHELLS: &[&str] = &["sh", "bash", "dash", "zsh"];
/// They start another program too, in ways nothing here reads: always a `?` line.
const UNREAD_WRAPPERS: &[&str] = &["su", "runuser", "setpriv", "nsenter", "unshare", "bwrap", "script", "watch", "strace", "gdb", "taskset", "chrt", "prlimit"];

/// Methods whose value names the same program as what they are called on.
const SAME: &[&str] = &[
    "to_string", "into", "as_str", "clone", "to_owned", "as_ref", "as_os_str", "as_path", "into_owned", "to_string_lossy", "unwrap", "expect", "as_deref", "as_deref_mut", "display", "iter", "into_iter",
    "iter_mut", "find", "filter", "next", "cloned", "copied", "ok", "as_mut", "into_os_string", "last", "flatten", "collect", "canonicalize", "to_path_buf", "borrow", "ok_or", "ok_or_else",
    "map_err", "trim", "rev", "inspect", "as_slice", "as_mut_slice", "to_str", "take", "nth", "get", "to_vec", "unwrap_or_default", "into_string", "as_c_str",
];

/// Calls whose value is their first argument.
const WRAPS: &[&str] = &["Some", "Ok", "Path::new", "PathBuf::from", "String::from", "OsStr::new", "OsString::from", "CString::new", "Cow::from", "Cow::Borrowed", "Cow::Owned", "Rc::new", "Arc::new", "Box::new", "find_program_in_path"];

struct World {
    sources: Vec<Source>,
    /// (crate, name): the source and the function
    functions: HashMap<(String, String), Vec<(usize, usize)>>,
    /// (crate, name): the source and the value
    constants: HashMap<(String, String), Vec<(usize, Span)>>,
    /// the assignments being read now
    reading: RefCell<Vec<(usize, usize)>>,
}

impl World {
    fn new(sources: Vec<Source>) -> World {
        let (mut functions, mut constants): (HashMap<_, Vec<_>>, HashMap<_, Vec<_>>) = (HashMap::new(), HashMap::new());
        for (i, s) in sources.iter().enumerate() {
            for (k, f) in s.functions.iter().enumerate() {
                functions.entry((s.krate.clone(), f.name.clone())).or_default().push((i, k));
            }
            for (at, n) in s.at("const").into_iter().map(|a| (a, 5)).chain(s.at("static").into_iter().map(|a| (a, 6))) {
                let a = skip(&s.code, at + n);
                let end = until(&s.code, a, s.code.len(), |k| s.code[k] == b';');
                let eq = until(&s.code, a, end, |k| s.code[k] == b'=');
                if eq < end {
                    constants.entry((s.krate.clone(), s.word_at(a))).or_default().push((i, (eq + 1, end)));
                }
            }
        }
        World { sources, functions, constants, reading: RefCell::default() }
    }

    /// The functions a name used at `at` can be: the same file's, the module's that is written before it, one a `use`
    /// brought; for a method or a type whose file is not known, every one of the crate with that name.
    fn resolve(&self, s: usize, at: usize, name: &str) -> Vec<(usize, usize)> {
        let src = &self.sources[s];
        let all = |krate: &str| self.functions.get(&(krate.to_string(), name.to_string())).cloned().unwrap_or_default();
        let or_all = |v: Vec<(usize, usize)>| {
            let mine: Vec<_> = v.iter().copied().filter(|d| d.0 == s).collect();
            if mine.is_empty() { v } else { mine }
        };
        if src.code[..at].ends_with(b".") {
            return or_all(all(&src.krate).into_iter().filter(|(i, f)| self.sources[*i].functions[*f].method).collect());
        }
        let written = src.path_before(at).0;
        let mut path: Vec<String> = if written.is_empty() { Vec::new() } else { written.split("::").map(str::to_string).collect() };
        // what a `use` brought: its path first
        let first = path.first().cloned().unwrap_or_else(|| name.to_string());
        let own = all(&src.krate).into_iter().any(|d| d.0 == s);
        if let Some((_, whole)) = src.uses.iter().find(|(n, _)| *n == first).filter(|_| !(path.is_empty() && own)) {
            let mut w: Vec<String> = whole.split("::").map(|p| p.trim().to_string()).collect();
            if path.is_empty() {
                w.pop();
            } else {
                path.remove(0);
            }
            w.extend(path);
            path = w;
        }
        let Some(module) = path.last().cloned() else {
            let v = all(&src.krate);
            return if own { or_all(v) } else if src.uses.iter().any(|(n, _)| n == "*") { v } else { Vec::new() };
        };
        let head = path[0].as_str();
        let outside = Some(head.replace('_', "-")).filter(|k| k.starts_with("kalango") && self.sources.iter().any(|x| x.krate == *k));
        let krate = outside.clone().unwrap_or_else(|| src.krate.clone());
        let v = all(&krate);
        if ["Self", "self"].contains(&module.as_str()) {
            return v.into_iter().filter(|d| d.0 == s).collect();
        }
        let file = |i: usize, m: &str| self.sources[i].krate == krate && (self.sources[i].path.ends_with(&format!("/{m}.rs")) || self.sources[i].path.ends_with(&format!("/{m}/mod.rs")));
        let there: Vec<_> = v.iter().copied().filter(|(i, _)| file(*i, &module)).collect();
        if !there.is_empty() {
            return there;
        }
        if outside.is_some() || ["super", "crate", "self", "Self"].contains(&head) || (0..self.sources.len()).any(|i| file(i, head)) {
            return v;
        }
        // (a type or a module of this crate: `Conversa::open`)
        let ours = |x: &Source| x.krate == krate && x.at(head).iter().any(|&k| ["struct", "enum", "trait", "mod"].iter().any(|t| ends(&x.code, back(&x.code, k), t)));
        if self.sources.iter().any(ours) { or_all(v) } else { Vec::new() }
    }

    // ------------------------------------------------------------------ what an expression can be

    fn value(&self, p: Place, (from, to): Span, kind: Kind, depth: usize) -> Found {
        let s = &self.sources[p.s];
        let c = &s.code;
        let (mut a, b) = (after_attributes(c, from), back(c, to));
        while a < b && (matches!(c[a], b'&' | b'*') || starts(c, a, "mut") || starts(c, a, "unsafe")) {
            a = skip(c, if starts(c, a, "mut") { a + 3 } else if starts(c, a, "unsafe") { a + 6 } else { a + 1 });
        }
        if a >= b || depth > DEEPEST {
            return Found::unread();
        }
        let inner = |r: Span, k: Kind| self.value(p, r, k, depth + 1);
        if c[a] == b'|' || starts(c, a, "move") {
            let open = (a..b).find(|&k| c[k] == b'|').unwrap_or(b);
            let close = (open + 1..b).find(|&k| c[k] == b'|').unwrap_or(b);
            return inner((close + 1, b), kind);
        }
        // (what a function gives back this way is read in `called`)
        if ["continue", "break", "return"].iter().any(|w| starts(c, a, w)) {
            return Found::default();
        }
        // the first piece of the expression, then what is called on it
        let mut end;
        if starts(c, a, "if") {
            end = until(c, a, b, |k| c[k] == b'{');
            loop {
                if end >= b {
                    return Found::unread();
                }
                end = closing(c, end) + 1;
                let next = skip(c, end);
                if next >= b || !starts(c, next, "else") {
                    break;
                }
                end = until(c, next, b, |k| c[k] == b'{');
            }
        } else if starts(c, a, "match") {
            end = until(c, a, b, |k| c[k] == b'{');
            if end >= b {
                return Found::unread();
            }
            end = closing(c, end) + 1;
        } else if let Some((_, e)) = s.string(a) {
            end = e;
        } else if matches!(c[a], b'(' | b'[' | b'{') {
            end = closing(c, a) + 1;
        } else {
            end = a;
            while end < b && (word(c[end]) || c[end..].starts_with(b"::") || (c[end] == b':' && c[end - 1] == b':')) {
                end += 1;
            }
            if end == a {
                return Found::unread();
            }
            if end < b && c[end] == b'!' {
                end += 1;
            }
            if end < b && (c[end] == b'(' || (c[end - 1] == b'!' && matches!(c[end], b'[' | b'{'))) {
                end = closing(c, end) + 1;
            }
        }
        // the last thing called: where its dot or bracket is, its name, its arguments
        let mut last: Option<(usize, &str, Option<usize>)> = None;
        let mut i = skip(c, end);
        while i < b {
            let start = i;
            let (name, open);
            if c[i] == b'?' {
                (name, open) = ("?", None);
                i += 1;
            } else if c[i] == b'[' {
                (name, open) = ("[", Some(i));
                i = closing(c, i) + 1;
            } else if c[i] == b'.' && c.get(i + 1) != Some(&b'.') {
                let n = skip(c, i + 1);
                let e = (n..b).find(|&k| !word(c[k])).unwrap_or(b);
                name = &s.text[n..e];
                i = e;
                if c[i..].starts_with(b"::<") {
                    let mut angle = 0;
                    let done = |k: &usize| {
                        angle += i32::from(c[*k] == b'<') - i32::from(c[*k] == b'>');
                        angle == 0
                    };
                    i = (i + 2..b).find(done).map_or(b, |k| k + 1);
                }
                open = Some(i).filter(|&k| k < b && c[k] == b'(');
                i = open.map_or(i, |o| closing(c, o) + 1);
            } else {
                return Found::unread();
            }
            last = Some((start, name, open));
            i = skip(c, i);
        }
        let Some((start, name, open)) = last else { return self.piece(p, (a, b), kind, depth) };
        let on = (a, start);
        let args = open.map(|o| split(c, (o + 1, closing(c, o)), false)).unwrap_or_default();
        let arg = |n: usize| args.get(n).map_or_else(Found::unread, |r| inner(*r, kind));
        let is_closure = args.first().is_some_and(|r| c[skip(c, r.0)] == b'|' || starts(c, skip(c, r.0), "move"));
        match name {
            "?" => inner(on, kind),
            "[" => match (args.first().map(|r| s.short(*r)).unwrap_or_default().as_str(), kind) {
                // (the first word of a list: what the list starts)
                ("0", Kind::Name) => inner(on, Kind::List),
                (n, Kind::Name) if n.parse::<usize>().is_ok() => inner(on, kind),
                ("..", Kind::List) => inner(on, kind),
                _ => Found::unread(),
            },
            _ if open.is_none() => Found::unread(),
            "first" if kind == Kind::Name => inner(on, Kind::List),
            _ if SAME.contains(&name) => inner(on, kind),
            "chain" if kind == Kind::List => Found::unread(),
            "unwrap_or" | "or" | "chain" | "unwrap_or_else" | "or_else" => inner(on, kind).and(arg(0)),
            // (`map_or(…, PathBuf::from)`: the same, in another type)
            "map_or" | "map_or_else" => arg(0).and(if args.get(1).is_some_and(|r| s.text[r.0..r.1].contains('|')) { arg(1) } else { inner(on, kind) }),
            // (a widget's, never a function of ours)
            "text" => Found::unread(),
            "then" | "then_some" => arg(0),
            // (each word of a list, changed one by one: taken as the same words)
            "map" if kind == Kind::List => inner(on, kind),
            "map" | "and_then" | "filter_map" | "find_map" | "flat_map" => if is_closure { arg(0) } else { inner(on, kind) },
            // (of a folder and a name)
            "join" | "with_file_name" if kind == Kind::Name => arg(0),
            _ => self.called(p, skip(c, start + 1), name, &args, kind, depth),
        }
    }

    /// What the functions a name can be give back.
    fn called(&self, p: Place, at: usize, name: &str, args: &[Span], kind: Kind, depth: usize) -> Found {
        let defs = self.resolve(p.s, at, name);
        if defs.is_empty() {
            return Found::unread();
        }
        let gives = |d: (usize, usize)| {
            let call = Call { function: d, args: args.to_vec(), from: p };
            let there = Place { s: d.0, call: Some(&call) };
            let s = &self.sources[d.0];
            let body = s.functions[d.1].body;
            let mut f = self.block(there, body, kind, depth + 1);
            for r in s.at("return").into_iter().filter(|r| body.0 < *r && *r < body.1) {
                let end = until(&s.code, r, body.1, |k| matches!(s.code[k], b';' | b',' | b'}' | b')'));
                if skip(&s.code, r + 6) < end {
                    f = f.and(self.value(there, (r + 6, end), kind, depth + 1));
                }
            }
            if f.nothing() { Found::unread() } else { f }
        };
        defs.into_iter().map(gives).fold(Found::default(), Found::and)
    }

    /// The value of a block: its last expression.
    fn block(&self, p: Place, (open, close): Span, kind: Kind, depth: usize) -> Found {
        let c = &self.sources[p.s].code;
        let (mut from, mut i) = (open + 1, open + 1);
        while i < close {
            match c[i] {
                b';' => from = i + 1,
                b'(' | b'[' => i = closing(c, i),
                b'{' => {
                    i = closing(c, i);
                    let (first, next) = (after_attributes(c, from), skip(c, i + 1));
                    let statement = c[first] == b'{' || ["if", "match", "for", "while", "loop", "unsafe", "fn", "impl", "struct", "enum"].iter().any(|w| starts(c, first, w));
                    if statement && next < close && !matches!(c[next], b'.' | b'?') && !starts(c, next, "else") {
                        from = i + 1;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        if skip(c, from) >= close { Found::default() } else { self.value(p, (from, close), kind, depth + 1) }
    }

    /// An expression with nothing called on it.
    fn piece(&self, p: Place, (a, b): Span, kind: Kind, depth: usize) -> Found {
        let s = &self.sources[p.s];
        let c = &s.code;
        let inner = |r: Span| self.value(p, r, kind, depth + 1);
        if let Some((text, _)) = s.string(a) {
            return match kind {
                Kind::Name => program(&text),
                Kind::List => Found::unread(),
                Kind::Line => self.line(p, &text, depth),
            };
        }
        if starts(c, a, "if") {
            let (mut f, mut i) = (Found::default(), a);
            loop {
                i = until(c, i, b, |k| c[k] == b'{');
                if i >= b {
                    return f;
                }
                f = f.and(self.block(p, (i, closing(c, i)), kind, depth + 1));
                i = closing(c, i) + 1;
            }
        }
        if starts(c, a, "match") {
            let open = until(c, a, b, |k| c[k] == b'{');
            return arms(c, open).into_iter().map(|(_, e)| inner(e)).fold(Found::default(), Found::and);
        }
        match c[a] {
            b'{' => return self.block(p, (a, b - 1), kind, depth + 1),
            b'(' => return if split(c, (a + 1, b - 1), false).len() == 1 { inner((a + 1, b - 1)) } else { Found::unread() },
            b'[' => return self.list(p, split(c, (a + 1, b - 1), false), kind, depth),
            _ => {}
        }
        let head_end = (a..b).find(|&k| !word(c[k]) && c[k] != b':').unwrap_or(b);
        let head = &s.text[a..head_end];
        let name_at = a + head.rfind("::").map_or(0, |n| n + 2);
        let name = &s.text[name_at..head_end];
        if head_end == b {
            // a name: a variable's, a constant's
            return if name == "None" { Found::default() } else if name_at == a { self.variable(p, a, name, kind, depth) } else { self.constant(p, a, name, kind, depth) };
        }
        let open = head_end + usize::from(c[head_end] == b'!');
        let args = split(c, (open + 1, closing(c, open)), false);
        if c[head_end] == b'!' {
            return match name {
                "vec" => self.list(p, args, kind, depth),
                "format" if !args.is_empty() => self.formatted(p, &args, kind, depth),
                "panic" | "unreachable" => Found::default(),
                _ => Found::unread(),
            };
        }
        if WRAPS.iter().any(|w| head == *w || head.ends_with(&format!("::{w}"))) {
            return args.first().map_or_else(Found::unread, |r| inner(*r));
        }
        match name {
            "Err" | "split_paths" => Found::default(),
            // (a test's or a developer's choice, not the image's)
            "var" | "var_os" if head.contains("env::") => Found::default(),
            "variable" | "from_variable" if head.contains("trusted::") || s.path.ends_with("/trusted.rs") => Found::default(),
            // (they put it in a scope of its own and start the same program)
            "in_app_scope" | "in_unnamed_scope" if kind == Kind::List => args.get(1).map_or_else(Found::unread, |r| inner(*r)),
            _ => self.called(p, name_at, name, &args, kind, depth),
        }
    }

    fn list(&self, p: Place, items: Vec<Span>, kind: Kind, depth: usize) -> Found {
        match kind {
            Kind::List => self.command(p, &self.words(p, &items), depth),
            // (one of them)
            _ => items.into_iter().map(|r| self.value(p, r, kind, depth + 1)).fold(Found::default(), Found::and),
        }
    }

    /// `format!`: a path that ends in a name, a line for a shell.
    fn formatted(&self, p: Place, args: &[Span], kind: Kind, depth: usize) -> Found {
        let s = &self.sources[p.s];
        let Some((text, _)) = s.string(skip(&s.code, args[0].0)) else { return Found::unread() };
        // the holes, each with what fills it
        let (mut plain, mut holes, mut next) = (String::new(), Vec::new(), 0);
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            if (ch == '{' || ch == '}') && chars.next_if_eq(&ch).is_some() {
                plain.push(ch);
            } else if ch == '{' {
                let inside: String = chars.by_ref().take_while(|c| *c != '}').collect();
                let mut which = inside.split(':').next().unwrap_or("").to_string();
                if which.is_empty() {
                    which = next.to_string();
                    next += 1;
                }
                holes.push(which);
                plain.push(HOLE);
            } else {
                plain.push(ch);
            }
        }
        match kind {
            Kind::List => Found::unread(),
            Kind::Line => self.line(p, &plain, depth),
            Kind::Name => {
                let end = plain.rsplit('/').next().unwrap_or("");
                if end.chars().eq([HOLE]) {
                    let which = holes.last().unwrap();
                    return match which.parse::<usize>() {
                        Ok(n) => args.get(n + 1).map_or_else(Found::unread, |r| self.value(p, *r, kind, depth + 1)),
                        Err(_) => self.variable(p, args[0].0, which, kind, depth),
                    };
                }
                program(&if plain.starts_with('/') { plain.clone() } else { format!("/{end}") })
            }
        }
    }

    /// A constant of this crate, or of the one its path names.
    fn constant(&self, p: Place, at: usize, name: &str, kind: Kind, depth: usize) -> Found {
        let s = &self.sources[p.s];
        let head = s.text[at..].split("::").next().unwrap_or("").replace('_', "-");
        let krate = if self.sources.iter().any(|x| x.krate == head) { &head } else { &s.krate };
        let Some(v) = self.constants.get(&(krate.clone(), name.to_string())) else { return Found::unread() };
        let here = v.iter().any(|(i, _)| *i == p.s);
        v.iter().filter(|(i, _)| !here || *i == p.s).map(|(i, r)| self.value(Place { s: *i, call: None }, *r, kind, depth + 1)).fold(Found::default(), Found::and)
    }

    /// Everything the variable `name`, used at `at`, is given.
    fn variable(&self, p: Place, at: usize, name: &str, kind: Kind, depth: usize) -> Found {
        let s = &self.sources[p.s];
        let Some(f) = s.around(at) else { return self.constant(p, at, name, kind, depth) };
        let Some(bound) = self.binding(p.s, at, name) else {
            let Some(n) = s.functions[f].params.iter().position(|x| x == name) else { return self.constant(p, at, name, kind, depth) };
            let own = Found { params: BTreeSet::from([(p.s, f, n, kind)]), ..Found::default() };
            let given = match p.call {
                Some(call) if call.function == (p.s, f) => call.args.get(n).map_or_else(Found::unread, |r| self.value(call.from, *r, kind, depth + 1)),
                Some(_) => Found::unread(),
                None => own,
            };
            // (one that is given another value too)
            return given.and(self.given_later(p, name, s.functions[f].body, kind, depth));
        };
        let found = match bound.value {
            Given::Unknown => return Found::unread(),
            Given::Nothing => Found::default(),
            // (one of a list, or what the option has)
            Given::Each(_) if kind == Kind::List => return Found::unread(),
            Given::Of(r) | Given::Each(r) => match self.built(p, at, name, &bound).filter(|_| kind == Kind::List) {
                Some(words) => return self.command(p, &words, depth),
                None => self.value(p, r, kind, depth + 1),
            },
        };
        let later = self.given_later(p, name, (bound.end, bound.scope), kind, depth);
        found.and(later)
    }

    /// What a variable is given after it is made, wherever it is in the function.
    fn given_later(&self, p: Place, name: &str, (from, to): Span, kind: Kind, depth: usize) -> Found {
        let s = &self.sources[p.s];
        let c = &s.code;
        let mut found = Found::default();
        for k in s.at(name).into_iter().filter(|k| from <= *k && *k < to) {
            let before = back(c, k);
            let mut eq = skip(c, k + name.len());
            let mut kind = kind;
            if c[eq] == b'[' && kind == Kind::List && s.text[eq + 1..closing(c, eq)].trim() == "0" {
                (eq, kind) = (skip(c, closing(c, eq) + 1), Kind::Name);
            }
            // (a comparison, a named field, a new variable of the same name)
            if c[eq] != b'=' || matches!(c[eq + 1], b'=' | b'>') || matches!(c[before - 1], b'.' | b'=') || ends(c, before, "let") || ends(c, before, "mut") {
                continue;
            }
            // (`argv[0] = full_path(argv[0])`: already being read)
            if self.reading.borrow().contains(&(p.s, k)) {
                continue;
            }
            self.reading.borrow_mut().push((p.s, k));
            let end = until(c, eq, to, |i| matches!(c[i], b';' | b',' | b'}'));
            found = found.and(self.value(p, (eq + 1, end), kind, depth + 1));
            self.reading.borrow_mut().pop();
        }
        found
    }

    /// Where a variable gets its value: the last place before `at` whose block `at` is in.
    fn binding(&self, src: usize, at: usize, name: &str) -> Option<Binding> {
        let s = &self.sources[src];
        let c = &s.code;
        let body = s.functions[s.around(at)?].body;
        // the end of the block a place is in
        let scope = |k: usize| {
            let (mut depth, mut i) = (0, k);
            while i > body.0 {
                i -= 1;
                match c[i] {
                    b'}' => depth += 1,
                    b'{' if depth == 0 => return closing(c, i),
                    b'{' => depth -= 1,
                    _ => {}
                }
            }
            body.1
        };
        for k in s.at(name).into_iter().rev().filter(|k| body.0 < *k && *k < at) {
            let mut before = back(c, k);
            loop {
                let n = if ends(c, before, "mut") || ends(c, before, "ref") { 3 } else { usize::from(c[before - 1] == b'&') };
                if n == 0 {
                    break;
                }
                before = back(c, before - n);
            }
            let after = skip(c, k + name.len());
            // `Some(name)`, `Ok(name)`
            let (mut start, mut next, mut some) = (before, after, false);
            if c[before - 1] == b'(' && c[after] == b')' {
                if let Some(w) = ["Some", "Ok"].iter().find(|w| ends(c, before - 1, w)) {
                    (start, next, some) = (back(c, before - 1 - w.len()), skip(c, after + 1), true);
                }
            }
            if ends(c, start, "let") {
                let earlier = back(c, start - 3);
                let conditional = ends(c, earlier, "if") || ends(c, earlier, "while") || c[..earlier].ends_with(b"&&");
                let eq = until(c, next, body.1, |i| matches!(c[i], b';' | b'='));
                if c[eq] == b';' {
                    if at < scope(k) {
                        return Some(Binding { value: Given::Nothing, end: eq, scope: scope(k) });
                    }
                    continue;
                }
                let done = |i: usize| if conditional { c[i] == b'{' || c[i..].starts_with(b"&&") } else { c[i] == b';' || (some && starts(c, i, "else") && !word(c[i - 1])) };
                let end = until(c, eq + 1, body.1, done);
                let within = if conditional { closing(c, until(c, end, body.1, |i| c[i] == b'{')) } else { scope(k) };
                if end <= at && at < within {
                    return Some(Binding { value: if some { Given::Each((eq + 1, end)) } else { Given::Of((eq + 1, end)) }, end, scope: within });
                }
                continue;
            }
            if ends(c, before, "for") && starts(c, after, "in") {
                let open = until(c, after, body.1, |i| c[i] == b'{');
                if open < at && at < closing(c, open) {
                    return Some(Binding { value: Given::Each((after + 2, open)), end: open, scope: closing(c, open) });
                }
                continue;
            }
            // `Some(name) =>`, `name =>`, also with an `if`: what is matched
            let next = if starts(c, next, "if") { until(c, next, body.1, |i| c[i..].starts_with(b"=>") || c[i] == b';') } else { next };
            if c[next..].starts_with(b"=>") && matches!(c[start - 1], b'{' | b',' | b'}') {
                let Some((open, end)) = enclosing_arm(c, k, next).filter(|(_, end)| at < *end) else { continue };
                let head = (body.0..open).rev().find(|&i| starts(c, i, "match") && !word(c[i - 1]) && until(c, i, open + 1, |j| c[j] == b'{') == open);
                return Some(Binding { value: head.map_or(Given::Unknown, |h| Given::Each((h + 5, open))), end: next, scope: end });
            }
            // a closure's own: of the thing it is called on
            let limit = |i: &usize| matches!(c[*i], b'|' | b';' | b'{' | b'}' | b'=');
            let pipe = (body.0..k).rev().find(limit).filter(|&i| c[i] == b'|');
            let close = (k..at).find(limit).filter(|&i| c[i] == b'|');
            if let (Some(pipe), Some(close)) = (pipe, close) {
                let opened = back(c, pipe);
                let opened = if ends(c, opened, "move") { back(c, opened - 4) } else { opened };
                if matches!(c[opened - 1], b'(' | b',' | b'=') {
                    let end = until(c, close + 1, body.1, |i| matches!(c[i], b',' | b')' | b';' | b'}'));
                    if at >= end {
                        continue;
                    }
                    let open = opened - 1;
                    let alone = before == pipe + 1 && (after == close || c[after] == b':');
                    let method = (0..open).rev().find(|&i| !word(c[i])).filter(|&i| alone && c[i] == b'.' && c[open] == b'(');
                    let value = method.map_or(Given::Unknown, |dot| Given::Each((expression_start(c, dot, body.0), dot)));
                    return Some(Binding { value, end: close, scope: end });
                }
            }
            // another pattern of a `let`
            let a_let = |i: usize| starts(c, i, "let") && !word(c[i - 1]);
            if let Some(l) = (body.0..k).rev().find(|&i| matches!(c[i], b';' | b'=' | b'{' | b'}') || a_let(i)).filter(|&i| a_let(i)) {
                let eq = until(c, l, body.1, |i| matches!(c[i], b'=' | b';'));
                let end = until(c, eq, body.1, |i| matches!(c[i], b';' | b'{'));
                let conditional = c[end] == b'{' && (ends(c, back(c, l), "if") || ends(c, back(c, l), "while"));
                let within = if conditional { closing(c, end) } else { scope(l) };
                if end <= at && at < within {
                    // `let (argv, flags) = terminal_command(argv)`: the same command in a scope of its own
                    let first = c[before - 1] == b'(' && ends(c, back(c, before - 1), "let");
                    let call = find(&c[..end], b"terminal_command(", eq).filter(|_| first).map(|o| o + "terminal_command".len());
                    let value = call.and_then(|o| split(c, (o + 1, closing(c, o)), false).first().copied()).map_or(Given::Unknown, Given::Of);
                    return Some(Binding { value, end, scope: within });
                }
                continue;
            }
            // another pattern of a `match` or of a `for`
            let arrow = (k..at).find(|&i| matches!(c[i], b';' | b'{' | b'}' | b'=' | b'.')).filter(|&i| c[i..].starts_with(b"=>"));
            if let Some((_, end)) = arrow.and_then(|i| enclosing_arm(c, k, i)).filter(|(_, end)| at < *end) {
                return Some(Binding { value: Given::Unknown, end: arrow.unwrap(), scope: end });
            }
            let a_for = |i: usize| starts(c, i, "for") && !word(c[i - 1]);
            if let Some(l) = (body.0..k).rev().find(|&i| matches!(c[i], b';' | b'=' | b'{' | b'}') || a_for(i)).filter(|&i| a_for(i)) {
                let open = until(c, l, body.1, |i| c[i] == b'{');
                let of = until(c, l, open, |i| starts(c, i, "in") && !word(c[i - 1]));
                if k < of && open < at && at < closing(c, open) {
                    return Some(Binding { value: Given::Unknown, end: open, scope: closing(c, open) });
                }
            }
        }
        None
    }

    // ------------------------------------------------------------------ commands: words and lines

    /// Each expression as a word.
    fn words(&self, p: Place, items: &[Span]) -> Vec<Word> {
        let s = &self.sources[p.s];
        let one = |r: &Span| {
            let a = skip(&s.code, r.0);
            let a = if s.code[a] == b'&' { skip(&s.code, a + 1) } else { a };
            match s.string(a) {
                Some((text, end)) if end >= r.1 || ["", ".into()", ".to_string()", ".to_owned()", ".as_ref()"].contains(&s.text[end..r.1].trim()) => Word::Text(text),
                _ => Word::One(*r),
            }
        };
        items.iter().map(one).collect()
    }

    /// The words of a list written here (`&["a", b]`), or the list as a whole.
    fn many(&self, p: Place, r: Span) -> Vec<Word> {
        let s = &self.sources[p.s];
        let c = &s.code;
        let mut a = skip(c, r.0);
        while c[a] == b'&' {
            a = skip(c, a + 1);
        }
        let open = if c[a..].starts_with(b"vec![") { a + 4 } else { a };
        if c[open] == b'[' && ["", ".map(Into::into)", ".map(String::from)"].contains(&s.text[(closing(c, open) + 1).min(r.1)..r.1].trim()) {
            return self.words(p, &split(c, (open + 1, closing(c, open)), false));
        }
        let name = s.text[a..r.1].trim();
        if !name.is_empty() && name.bytes().all(word) {
            if let Some(words) = self.binding(p.s, a, name).and_then(|bound| self.built(p, a, name, &bound)) {
                return words;
            }
        }
        vec![Word::Many(r)]
    }

    /// The words of a list made here and added to one by one, up to `at`.
    fn built(&self, p: Place, at: usize, name: &str, bound: &Binding) -> Option<Vec<Word>> {
        let s = &self.sources[p.s];
        let c = &s.code;
        let Given::Of(r) = bound.value else { return None };
        let a = skip(c, r.0);
        let open = if c[a..].starts_with(b"vec![") { a + 4 } else { a };
        if c[open] != b'[' || skip(c, closing(c, open) + 1) < r.1 {
            return None;
        }
        let mut out = self.words(p, &split(c, (open + 1, closing(c, open)), false));
        for k in s.at(name).into_iter().filter(|k| bound.end <= *k && *k < at) {
            let i = skip(c, k + name.len());
            // (a word changed, or the whole list: not only what is written here)
            let changed = if c[i] == b'[' { skip(c, closing(c, i) + 1) } else { i };
            if c[changed] == b'=' && c[changed + 1] != b'=' {
                return None;
            }
            for (method, args) in methods(c, &s.text, i) {
                match method {
                    "push" => out.extend(self.words(p, &args)),
                    "extend" | "extend_from_slice" | "append" => out.extend(args.iter().flat_map(|r| self.many(p, *r))),
                    "insert" => return None,
                    _ => {}
                }
            }
        }
        Some(out)
    }

    /// The program these words start, and the one it starts in turn.
    fn command(&self, p: Place, words: &[Word], depth: usize) -> Found {
        // `command(&argv[0]).args(&argv[1..])`: the whole list
        if let [Word::One(first), Word::Many(rest), ..] = words {
            let s = &self.sources[p.s];
            let (a, b) = (s.short(*first), s.short(*rest));
            if let Some(list) = a.strip_suffix("[0]").filter(|l| b.strip_suffix("[1..]") == Some(l)) {
                let at = s.text[first.0..first.1].find(list).map_or(first.0, |n| n + first.0);
                return self.value(p, (at, at + list.len()), Kind::List, depth + 1);
            }
        }
        let mut found = match words.first() {
            Some(Word::Text(t)) => program(t),
            Some(Word::One(r)) => self.value(p, *r, Kind::Name, depth + 1),
            Some(Word::Many(r)) => return self.value(p, *r, Kind::List, depth + 1),
            Some(Word::Hole) | None => return Found::unread(),
        };
        for name in found.names.clone() {
            found = found.and(self.inside(p, &name, &words[1..], depth));
        }
        found
    }

    /// What a program starts, when it is one that starts another.
    fn inside(&self, p: Place, name: &str, words: &[Word], depth: usize) -> Found {
        if depth > DEEPEST || UNREAD_WRAPPERS.contains(&name) {
            return Found::unread();
        }
        if SHELLS.contains(&name) {
            let c = |w: &Word| matches!(w, Word::Text(t) if t.starts_with('-') && !t.starts_with("--") && t.ends_with('c'));
            return match words.iter().position(c).and_then(|at| words.get(at + 1)) {
                Some(Word::Text(t)) => self.line(p, t, depth + 1),
                Some(Word::One(r)) => self.value(p, *r, Kind::Line, depth + 1),
                _ => Found::unread(),
            };
        }
        let Some((_, takes, own)) = WRAPPERS.iter().find(|w| w.0 == name) else { return Found::default() };
        // (an option can be made with format!)
        let option = |w: &Word| match w {
            Word::Text(t) => t.starts_with('-'),
            Word::One(r) => self.sources[p.s].short(*r).starts_with("format!(\"-"),
            _ => false,
        };
        let (mut i, mut own, mut options) = (0, *own, true);
        while let Some(w) = words.get(i) {
            i += 1;
            match w {
                Word::Text(t) if options && t == "--" => options = false,
                w if options && option(w) => i += usize::from(matches!(w, Word::Text(t) if takes.contains(&t.as_str()))),
                Word::Text(t) if own == 0 && t.split_once('=').is_some_and(|(k, _)| !k.is_empty() && k.bytes().all(word)) => {}
                Word::Many(_) if own > 0 => return Found::unread(),
                _ if own > 0 => own -= 1,
                _ => return self.command(p, &words[i - 1..], depth + 1),
            }
        }
        Found::unread()
    }

    /// The programs of a line for a shell.
    fn line(&self, p: Place, text: &str, depth: usize) -> Found {
        shell_commands(text).into_iter().map(|words| self.command(p, &words, depth + 1)).fold(Found::default(), Found::and)
    }

    // ------------------------------------------------------------------ what starts programs

    /// The arguments given to a `Command` after it is made: on it, and later on the variable it is kept in.
    fn arguments_after(&self, p: Place, start: usize, end: usize) -> Vec<Word> {
        let s = &self.sources[p.s];
        let c = &s.code;
        let mut out = Vec::new();
        let mut add = |i: usize| {
            for (method, args) in methods(c, &s.text, i) {
                match method {
                    "arg" => out.extend(self.words(p, &args)),
                    "args" => out.extend(args.iter().flat_map(|r| self.many(p, *r))),
                    _ => {}
                }
            }
        };
        add(end);
        let eq = back(c, start);
        if eq > 1 && c[eq - 1] == b'=' {
            let e = back(c, eq - 1);
            let a = (0..e).rev().find(|&k| !word(c[k])).map_or(0, |k| k + 1);
            if let Some(f) = s.around(start).filter(|_| a < e) {
                let name = &s.text[a..e];
                for k in s.at(name).into_iter().filter(|k| *k > end && *k < s.functions[f].body.1) {
                    let i = skip(c, k + name.len());
                    // (until the variable is given another)
                    if c[i] == b'=' && c[i + 1] != b'=' {
                        break;
                    }
                    add(i);
                }
            }
        }
        out
    }

    /// The programs started, each with a place; and the places where the name cannot be read in the code.
    fn started(&self) -> (BTreeMap<String, String>, BTreeSet<String>) {
        let (mut programs, mut unread) = (BTreeMap::new(), BTreeSet::new());
        // functions that start the program they are given
        let mut starters: BTreeSet<(usize, usize, usize, Kind)> = BTreeSet::new();
        let mut todo: Vec<(usize, usize, Span, Kind, Vec<Word>)> = Vec::new();
        for (i, s) in self.sources.iter().enumerate() {
            let c = &s.code;
            for (name, at, n, kind) in self.ways(i) {
                let open = skip(c, at + name.len());
                if c.get(open) != Some(&b'(') {
                    // (given as a value: whoever gets it starts what they like)
                    unread.insert(format!("{} {name}", s.path));
                    continue;
                }
                let args = split(c, (open + 1, closing(c, open)), false);
                // (the terminal's has the flags before the folder, GLib's and the pseudo-terminal's only the folder)
                let n = if n == EITHER { if args.len() >= 9 { 2 } else { 1 } } else { n };
                let Some(arg) = args.get(n) else {
                    unread.insert(format!("{} {name}()", s.path));
                    continue;
                };
                let rest = if kind == Kind::Name { self.arguments_after(Place { s: i, call: None }, s.path_before(at).1, closing(c, open) + 1) } else { Vec::new() };
                todo.push((i, at, *arg, kind, rest));
            }
            // a command kept as text: a shortcut's
            for at in s.at("json").into_iter().filter(|a| c.get(a + 4) == Some(&b'!')) {
                let (from, to) = (at + 5, closing(c, at + 5));
                for (k, key) in s.text[from..to].match_indices("\"command\":").filter(|(k, _)| c[from + k] == b'"') {
                    let a = from + k + key.len();
                    todo.push((i, a, (a, until(c, a, to, |i| matches!(c[i], b',' | b'}'))), Kind::Line, Vec::new()));
                }
            }
        }
        while let Some((i, at, arg, kind, rest)) = todo.pop() {
            let s = &self.sources[i];
            let p = Place { s: i, call: None };
            let mut words = vec![Word::One(arg)];
            words.extend(rest);
            let found = if kind == Kind::Name { self.command(p, &words, 0) } else { self.value(p, arg, kind, 0) };
            if found.unread || found.nothing() {
                unread.insert(format!("{} {}", s.path, s.short(arg)));
            }
            for n in found.names {
                programs.entry(n).or_insert_with(|| format!("{}:{}", s.path, s.text[..at].matches('\n').count() + 1));
            }
            for new in found.params {
                // (the ones that everything starts from give back a `Command`, whose arguments come later: read in `ways`)
                let function = &self.sources[new.0].functions[new.1].name;
                if !starters.insert(new) || WAYS.iter().any(|w| w.0 == function) || (function == "command" && self.sources[new.0].krate == "kalango-proc") {
                    continue;
                }
                let calls = self.calls(new.0, new.1);
                if calls.is_empty() {
                    // (called in a way nothing here sees)
                    unread.insert(format!("{} {function}()", self.sources[new.0].path));
                }
                for call in calls {
                    match call {
                        (k, _, None) => drop(unread.insert(format!("{} {function}", self.sources[k].path))),
                        (k, at, Some(args)) => {
                            let Some(arg) = args.get(new.2) else { continue };
                            let rest = args[new.2 + 1..].iter().flat_map(|r| self.many(Place { s: k, call: None }, *r)).collect();
                            todo.push((k, at, *arg, new.3, rest));
                        }
                    }
                }
            }
        }
        (programs, unread)
    }

    /// Every place that calls a function, with its arguments (none: it is given as a value).
    fn calls(&self, d: usize, f: usize) -> Vec<(usize, usize, Option<Vec<Span>>)> {
        let function = &self.sources[d].functions[f];
        let name = &function.name;
        let mut out = Vec::new();
        for (k, t) in self.sources.iter().enumerate() {
            let c = &t.code;
            for at in t.at(name) {
                let (path, start) = t.path_before(at);
                let method = c[..at].ends_with(b".");
                // (a variable of that name; `value`: any other use of the word before, in the same function, is what made it)
                let before = |body: Span| t.at(name).into_iter().any(|b| body.0 < b && b < at && c.get(skip(c, b + name.len())) != Some(&b'('));
                let value = c.get(skip(c, at + name.len())) != Some(&b'(');
                let local = || path.is_empty() && !method && (self.binding(k, at, name).is_some() || t.around(at).is_some_and(|f| t.functions[f].params.iter().any(|x| x.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').any(|w| w == name)) || (value && before(t.functions[f].body))));
                if ends(c, back(c, at), "fn") || t.in_use(at) || !self.resolve(k, at, name).contains(&(d, f)) || local() {
                    continue;
                }
                let end = skip(c, at + name.len());
                if c.get(end) == Some(&b'(') {
                    let mut args = split(c, (end + 1, closing(c, end)), false);
                    // (`Type::method(it, …)`)
                    if function.method && !method && !args.is_empty() {
                        args.remove(0);
                    }
                    out.push((k, at, Some(args)));
                } else if !method && !a_pattern(c, end) && matches!(c[back(c, start) - 1], b'(' | b',' | b'=') && matches!(c[end], b')' | b',' | b';') {
                    out.push((k, at, None));
                }
            }
        }
        out
    }

    /// Everything in a source that starts a program: its name, where it is, which argument says the program, and how.
    fn ways(&self, i: usize) -> Vec<(String, usize, usize, Kind)> {
        let s = &self.sources[i];
        let c = &s.code;
        let mut out = Vec::new();
        let used = |at: &usize| !s.in_use(*at) && !ends(c, back(c, *at), "fn");
        // the names `kalango_proc::command` and `Command` have here
        let (mut commands, mut types) = (BTreeSet::from(["command".to_string()]), BTreeSet::from(["Command".to_string()]));
        for (name, path) in &s.uses {
            if path == "kalango_proc::command" {
                commands.insert(name.clone());
            }
            if path.ends_with("process::Command") {
                types.insert(name.clone());
            }
        }
        for at in s.at("type") {
            let end = until(c, at, c.len(), |k| c[k] == b';');
            if let Some((name, _)) = s.text[at + 4..end].split_once('=').filter(|(_, t)| t.trim().ends_with("Command")) {
                types.insert(name.trim().into());
            }
        }
        for name in commands {
            let brought = s.uses.iter().any(|(n, path)| (*n == name && path == "kalango_proc::command") || (n == "*" && path == "kalango_proc::*"));
            for at in s.at(&name).into_iter().filter(used) {
                let path = s.path_before(at).0;
                let is = if path.is_empty() {
                    brought && !c[..at].ends_with(b".") && self.binding(i, at, &name).is_none()
                } else {
                    // (or one that another module of ours gives again)
                    let again = name == "command" && c.get(at + name.len()) == Some(&b'(') && self.resolve(i, at, &name).is_empty();
                    path.ends_with("kalango_proc") || again || s.uses.iter().any(|(n, p)| n == path && p == "kalango_proc")
                };
                if is {
                    out.push((name.clone(), at, 0, Kind::Name));
                }
            }
        }
        for name in types {
            out.extend(s.at(&name).into_iter().filter(|at| starts(c, at + name.len(), "::new")).map(|at| ("new".into(), at + name.len() + 2, 0, Kind::Name)));
        }
        for (name, n, kind) in WAYS {
            out.extend(s.at(name).into_iter().filter(used).map(|at| (name.to_string(), at, *n, *kind)));
        }
        out.extend(s.at("Subprocess").into_iter().filter(|at| starts(c, at + 10, "::new")).map(|at| ("new".into(), at + 12, 0, Kind::List)));
        // (a launcher gets the command later: never read)
        out.extend(s.at("SubprocessLauncher").into_iter().filter(|at| starts(c, at + 18, "::new")).map(|at| ("new".into(), at + 20, usize::MAX - 1, Kind::List)));
        // a line typed in a tab of the Terminal
        let own = s.path.ends_with("/terminal.rs");
        for at in s.at("run").into_iter().filter(used) {
            let path = s.path_before(at).0;
            if path.ends_with("terminal") || (own && path.is_empty() && !c[..at].ends_with(b".") && c[at + 3] == b'(') {
                out.push(("run".into(), at, 2, Kind::Line));
            }
        }
        out
    }
}

/// The argument with the command is the second or the third.
const EITHER: usize = usize::MAX;

/// What starts a program, by name: which argument says it, and how.
const WAYS: &[(&str, usize, Kind)] = &[
    // (the shell's two for an app, which put the program in a list of words)
    ("app_command", 1, Kind::Name), ("program_command", 1, Kind::Name),
    ("execvp", 0, Kind::Name), ("execv", 0, Kind::Name), ("execve", 0, Kind::Name), ("execvpe", 0, Kind::Name), ("execl", 0, Kind::Name), ("execlp", 0, Kind::Name),
    ("posix_spawn", 1, Kind::Name), ("posix_spawnp", 1, Kind::Name),
    ("newv", 0, Kind::List), ("spawn_async", EITHER, Kind::List), ("spawn_future", EITHER, Kind::List), ("spawn_with_fds_async", EITHER, Kind::List),
    ("spawn_async_with_pipes", 1, Kind::List), ("spawn_async_with_fds", 1, Kind::List), ("spawn_sync", 1, Kind::List),
    ("create_from_commandline", 0, Kind::Line), ("spawn_command_line_async", 0, Kind::Line), ("spawn_command_line_sync", 0, Kind::Line),
];

/// Whether what goes on at `i` is the end of a pattern (`Some(name) =`, `(a, name)|`, `name) =>`, `name) in`, `name):`): the name is made there.
fn a_pattern(c: &[u8], i: usize) -> bool {
    (i..c.len()).find(|&k| !(word(c[k]) || c[k].is_ascii_whitespace() || b",()&:<>".contains(&c[k]))).is_some_and(|k| c[k] == b'|' || (c[k] == b'=' && c[k + 1] != b'=') || (i..k).any(|w| (starts(c, w, "in") && c[w - 1] == b' ') || (c[w] == b':' && c[w - 1] != b':' && c[w + 1] != b':')))
}

enum Given {
    /// (a `let` with no value yet)
    Nothing,
    Of(Span),
    Each(Span),
    Unknown,
}

struct Binding {
    value: Given,
    /// where the binding ends, and where the name does
    end: usize,
    scope: usize,
}

/// The arms of the `match` whose brace is at `open`: pattern, value.
fn arms(c: &[u8], open: usize) -> Vec<(Span, Span)> {
    let (close, mut out, mut i) = (closing(c, open), Vec::new(), open + 1);
    loop {
        let arrow = until(c, i, close, |k| c[k..].starts_with(b"=>"));
        if arrow >= close {
            return out;
        }
        let a = skip(c, arrow + 2);
        let block = c[a] == b'{' && !matches!(c[skip(c, closing(c, a) + 1)], b'.' | b'?');
        let end = if block { closing(c, a) + 1 } else { until(c, a, close, |k| c[k] == b',') };
        out.push(((i, arrow), (a, end)));
        i = skip(c, end);
        if i < close && c[i] == b',' {
            i += 1;
        }
    }
}

/// The `match` whose arm has its arrow at `arrow` and `k` in its pattern: where its brace opens, and where the arm ends.
fn enclosing_arm(c: &[u8], k: usize, arrow: usize) -> Option<(usize, usize)> {
    let (mut depth, mut i) = (0, k);
    while i > 0 {
        i -= 1;
        match c[i] {
            b'}' => depth += 1,
            b'{' if depth > 0 => depth -= 1,
            b'{' => return arms(c, i).into_iter().find(|(p, _)| p.0 <= k && p.1 == arrow).map(|(_, e)| (i, e.1)),
            _ => {}
        }
    }
    None
}

/// Where the expression that ends at `end` (before a method's dot) starts.
fn expression_start(c: &[u8], end: usize, least: usize) -> usize {
    let mut i = back(c, end);
    while i > least {
        let b = c[i - 1];
        if matches!(b, b')' | b']' | b'}') {
            let mut depth = 0;
            while i > least {
                i -= 1;
                depth += i32::from(matches!(c[i], b')' | b']' | b'}')) - i32::from(matches!(c[i], b'(' | b'[' | b'{'));
                if depth == 0 {
                    break;
                }
            }
        } else if b == b'"' {
            i = (least..i - 1).rev().find(|&k| c[k] == b'"').unwrap_or(least);
        } else if word(b) || matches!(b, b'.' | b'?' | b':' | b'!') {
            i -= 1;
        } else if b.is_ascii_whitespace() && c[skip(c, i)] == b'.' {
            i = back(c, i);
        } else {
            break;
        }
    }
    i
}

/// The methods called one after the other from `i`, each with its arguments.
fn methods<'a>(c: &[u8], text: &'a str, i: usize) -> Vec<(&'a str, Vec<Span>)> {
    let (mut out, mut i) = (Vec::new(), skip(c, i));
    while c.get(i) == Some(&b'.') {
        let n = skip(c, i + 1);
        let e = (n..c.len()).find(|&k| !word(c[k])).unwrap_or(c.len());
        if c.get(e) != Some(&b'(') {
            break;
        }
        out.push((&text[n..e], split(c, (e + 1, closing(c, e)), false)));
        i = skip(c, closing(c, e) + 1);
        if c.get(i) == Some(&b'?') {
            i = skip(c, i + 1);
        }
    }
    out
}

/// What fills a `{}` of a text that is not known.
const HOLE: char = '\u{1}';

/// The program a text names, if it is a name or a path of one.
fn program(text: &str) -> Found {
    let last = text.rsplit('/').next().unwrap_or("");
    let plain = last.starts_with(|c: char| c.is_ascii_alphanumeric()) && last.chars().all(|c| c.is_ascii_alphanumeric() || "-_.+".contains(c));
    let a_file = ["/proc/", "/sys/", "/etc/", "/dev/"].iter().any(|d| text.starts_with(d));
    if plain && !a_file && (text == last || text.starts_with('/')) { Found { names: BTreeSet::from([last.to_string()]), ..Found::default() } } else { Found::unread() }
}

/// What a shell does by itself.
const BUILTINS: &[&str] = &[
    ":", "[", "[[", "alias", "bg", "break", "cd", "continue", "declare", "echo", "exit", "export", "false", "fg", "getopts", "hash", "jobs", "let", "local", "printf", "pwd", "read", "readonly", "return", "set", "shift", "test", "trap",
    "true", "type", "typeset", "ulimit", "umask", "unalias", "unset", "wait",
];

#[derive(PartialEq)]
enum Token {
    /// (true: part of it is not known)
    Word(String, bool),
    Op(char),
}

/// The words and the signs of a text for a shell; the commands of its `$(…)` go to `inner`.
fn shell_tokens(text: &str, inner: &mut Vec<Vec<Word>>) -> Vec<Token> {
    let c: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    // the word being read: its text, the quote it is in, whether part of it is not known, whether there is one (`""`)
    let (mut now, mut quoted, mut unknown, mut any) = (String::new(), None::<char>, false, false);
    let mut heredoc: Option<String> = None;
    let bracket = |from: usize, open: char, close: char| {
        let mut depth = 0;
        let done = |k: &usize| {
            depth += i32::from(c[*k] == open) - i32::from(c[*k] == close);
            depth == 0
        };
        (from..c.len()).find(done).unwrap_or(c.len())
    };
    let mut i = 0;
    while i <= c.len() {
        let ch = c.get(i).copied().unwrap_or('\n');
        match ch {
            '\'' if quoted == Some('\'') => quoted = None,
            _ if quoted == Some('\'') => now.push(ch),
            '\\' => {
                now.extend(c.get(i + 1).filter(|n| **n != '\n'));
                any = true;
                i += 1;
            }
            '$' if c.get(i + 1) == Some(&'(') => {
                let end = bracket(i + 1, '(', ')');
                if c.get(i + 2) != Some(&'(') {
                    inner.extend(shell_commands(&c[i + 2..end].iter().collect::<String>()));
                }
                (unknown, any, i) = (true, true, end);
            }
            '$' if c.get(i + 1) == Some(&'{') => (unknown, any, i) = (true, true, bracket(i + 1, '{', '}')),
            '$' => (unknown, any) = (true, true),
            '`' => {
                let end = (i + 1..c.len()).find(|&k| c[k] == '`').unwrap_or(c.len());
                inner.extend(shell_commands(&c[i + 1..end].iter().collect::<String>()));
                (unknown, any, i) = (true, true, end);
            }
            '"' => (quoted, any) = (if quoted.is_some() { None } else { Some('"') }, true),
            HOLE => (unknown, any) = (true, true),
            _ if quoted.is_some() => now.push(ch),
            '\'' => (quoted, any) = (Some('\''), true),
            '#' if now.is_empty() && !any => {
                i = (i..c.len()).find(|&k| c[k] == '\n').unwrap_or(c.len());
                continue;
            }
            '>' | '<' => {
                // (a number before it is part of it)
                if any || !now.chars().all(|c| c.is_ascii_digit()) {
                    tokens.push(Token::Word(now.clone(), unknown));
                }
                now.clear();
                (unknown, any) = (false, false);
                if ch == '<' && c.get(i + 1) == Some(&'<') && c.get(i + 2) != Some(&'<') {
                    let from = (i + 2..c.len()).find(|&k| !matches!(c[k], ' ' | '-')).unwrap_or(c.len());
                    let end = (from..c.len()).find(|&k| c[k].is_whitespace()).unwrap_or(c.len());
                    heredoc = Some(c[from..end].iter().filter(|c| !matches!(**c, '\'' | '"')).collect());
                    i = end;
                    continue;
                }
                tokens.push(Token::Op('>'));
                while matches!(c.get(i + 1), Some('>' | '<' | '&' | '|')) {
                    i += 1;
                }
            }
            ';' | '&' | '|' | '\n' | '(' | ')' | ' ' | '\t' => {
                if any || !now.is_empty() {
                    tokens.push(Token::Word(std::mem::take(&mut now), unknown));
                }
                (unknown, any) = (false, false);
                if !matches!(ch, ' ' | '\t') {
                    tokens.push(Token::Op(ch));
                }
                if let Some(mark) = heredoc.take_if(|_| ch == '\n') {
                    // (its lines are not commands)
                    let mut done = false;
                    while i < c.len() && !done {
                        let end = (i + 1..c.len()).find(|&k| c[k] == '\n').unwrap_or(c.len());
                        done = c[(i + 1).min(end)..end].iter().collect::<String>().trim() == mark;
                        i = end;
                    }
                }
            }
            _ => now.push(ch),
        }
        i += 1;
    }
    tokens
}

/// The commands of a text for a shell, each as its words: also those of `$(…)`, and none of the shell's own.
fn shell_commands(text: &str) -> Vec<Vec<Word>> {
    let mut out = Vec::new();
    let tokens = shell_tokens(text, &mut out);
    let mut functions = BTreeSet::new();
    // the command being read; what ends a part that has none (the words of a `for`, the pattern of a `case`)
    let (mut words, mut skip_to, mut target, mut case): (Vec<Word>, Option<char>, bool, usize) = (Vec::new(), None, false, 0);
    for (k, t) in tokens.iter().enumerate() {
        match t {
            Token::Op('>') => target = true,
            Token::Op(op) => {
                target = false;
                if let Some(end) = skip_to {
                    if end == *op || (end == ';' && *op == '\n') {
                        skip_to = None;
                    }
                    continue;
                }
                // `name() {`
                if *op == '(' && words.len() == 1 && tokens.get(k + 1) == Some(&Token::Op(')')) {
                    if let Some(Word::Text(n)) = words.pop() {
                        functions.insert(n);
                    }
                }
                if !words.is_empty() {
                    out.push(std::mem::take(&mut words));
                }
                // (the next pattern of a `case`)
                if case > 0 && *op == ';' && k > 0 && tokens[k - 1] == Token::Op(';') {
                    skip_to = Some(')');
                }
            }
            Token::Word(..) if target => target = false,
            Token::Word(w, _) if skip_to.is_some() => {
                if w == "esac" {
                    (skip_to, case) = (None, case.saturating_sub(1));
                }
            }
            Token::Word(w, unknown) => {
                if words.is_empty() {
                    match w.as_str() {
                        // (`command -v x` only asks whether it is there)
                        "command" if matches!(tokens.get(k + 1), Some(Token::Word(o, _)) if o.eq_ignore_ascii_case("-v")) => words.push(Word::Text("true".into())),
                        "if" | "then" | "else" | "elif" | "while" | "until" | "do" | "!" | "{" | "}" | "fi" | "done" | "exec" | "builtin" | "command" => {}
                        "for" | "select" => skip_to = Some(';'),
                        "case" => (skip_to, case) = (Some(')'), case + 1),
                        "esac" => case = case.saturating_sub(1),
                        _ if w.split_once('=').is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(word)) => {}
                        _ => words.push(if *unknown { Word::Hole } else { Word::Text(w.clone()) }),
                    }
                    continue;
                }
                words.push(if *unknown { Word::Hole } else { Word::Text(w.clone()) });
            }
        }
    }
    out.retain(|w| !matches!(w.first(), Some(Word::Text(n)) if BUILTINS.contains(&n.as_str()) || functions.contains(n)));
    out
}

/// The programs of a file that goes to the image as it is: a script, a unit, a desktop entry, the login's and the
/// compositor's configuration.
fn of_a_file(world: &World, path: &str, text: &str) -> Vec<(String, Found)> {
    let p = Place { s: 0, call: None };
    if text.starts_with("#!") && text.lines().next().is_some_and(|l| l.ends_with("sh")) {
        let said = |w: &[Word]| w.iter().map(|w| if let Word::Text(t) = w { t.as_str() } else { "…" }).collect::<Vec<_>>().join(" ");
        return shell_commands(text).into_iter().map(|w| (said(&w), world.command(p, &w, 0))).collect();
    }
    let mut out = Vec::new();
    for l in text.lines().map(str::trim).filter(|l| !l.starts_with("//") && !l.starts_with('#')) {
        let (key, value) = l.split_once('=').map_or(("", ""), |(k, v)| (k.trim(), v.trim()));
        let line = if (path.ends_with(".service") || path.ends_with(".desktop")) && (key.starts_with("Exec") || key == "TryExec") {
            value.trim_start_matches(['-', '@', ':', '+', '!']).to_string()
        } else if path.ends_with("greetd/config.toml") && key == "command" {
            value.trim_matches('"').to_string()
        } else if let Some((_, words)) = l.find("spawn").filter(|_| path.ends_with(".kdl") || path.ends_with(".kdl.modelo")).and_then(|at| l[at..].split_once('"')) {
            // `spawn "program" "word";` (@SHELL@ is the shell itself)
            words.split('"').next().unwrap_or("").replace("@SHELL@", "kalango-shell")
        } else {
            continue;
        };
        out.push((line.clone(), world.line(p, &line, 0)));
    }
    out
}

#[test]
fn every_program_we_start_is_in_the_list_of_the_image() {
    let root = root();
    let mut all = Vec::new();
    files(&root.join("crates"), &|p| p.extension().is_some_and(|x| x == "rs") && !p.file_stem().is_some_and(|n| n.to_string_lossy().ends_with("tests")) && p.components().any(|c| c.as_os_str() == "src"), &mut all);
    all.sort();
    let world = World::new(all.iter().map(|p| Source::read(&root, p)).collect());
    let (mut programs, mut unread) = world.started();
    assert!(programs.len() > 60, "this reads almost nothing: {programs:?}");
    // what goes to the image as it is
    let mut dist = vec![root.join("sessao/niri.kdl.modelo")];
    files(&root.join("sessao/dist"), &|_| true, &mut dist);
    files(&root.join("crates"), &|p| p.components().any(|c| c.as_os_str() == "dist"), &mut dist);
    dist.sort();
    let mut read = 0;
    for f in &dist {
        let path = f.strip_prefix(&root).unwrap().display().to_string();
        let Ok(text) = std::fs::read_to_string(f) else { continue };
        for (line, found) in of_a_file(&world, &path, &text) {
            read += 1;
            if found.unread {
                unread.insert(format!("{path} {line}"));
            }
            for n in found.names {
                programs.entry(n).or_insert_with(|| path.clone());
            }
        }
    }
    assert!(read > 40, "the scripts and the units: only {read} commands");
    let list = std::fs::read_to_string(root.join("imagem/programas.txt")).unwrap();
    let lines: Vec<&str> = list.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
    let listed: BTreeSet<&str> = lines.iter().filter(|l| !l.starts_with("? ")).map(|l| l.split_whitespace().next().unwrap()).collect();
    let explained: BTreeSet<&str> = lines.iter().filter_map(|l| l.strip_prefix("? ")).map(|l| l.rsplit_once(" = ").map_or(l, |(p, _)| p).trim()).collect();
    let mut wrong: Vec<String> = programs.iter().filter(|(p, _)| !listed.contains(p.as_str())).map(|(p, at)| format!("{p} (started in {at}) is not in imagem/programas.txt")).collect();
    wrong.extend(unread.iter().filter(|u| !explained.contains(u.as_str())).map(|u| format!("the program started here cannot be read in the code: ? {u} = which ones")));
    // (a program of one of the places that cannot be read has to say so: `@ where`)
    let elsewhere: BTreeSet<&str> = lines.iter().filter(|l| l.contains(" @ ")).map(|l| l.split_whitespace().next().unwrap()).collect();
    wrong.extend(listed.iter().filter(|p| !programs.contains_key(**p) && !elsewhere.contains(**p)).map(|p| format!("{p}: nothing starts it any more")));
    wrong.extend(elsewhere.iter().filter(|p| programs.contains_key(**p)).map(|p| format!("{p}: it is read in the code now, no `@` needed")));
    wrong.extend(explained.iter().filter(|u| !unread.contains(**u)).map(|u| format!("{u}: not there any more")));
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The programs and the unread places of one file (with `other` as a second file of the same crate).
fn read_with(text: &str, other: &str) -> (Vec<String>, Vec<String>) {
    let world = World::new(vec![Source::new("crates/x/src/a.rs".into(), text.into()), Source::new("crates/x/src/other.rs".into(), other.into())]);
    let (programs, unread) = world.started();
    (programs.into_keys().collect(), unread.into_iter().map(|u| u.replacen("crates/x/src/", "", 1)).collect())
}

/// Each form gives these programs, and nothing unread.
fn gives(cases: &[(&str, &[&str])]) {
    for (text, names) in cases {
        assert_eq!(read_with(text, ""), (names.iter().map(|n| n.to_string()).collect(), Vec::<String>::new()), "{text}");
    }
}

/// Each form cannot be read, and says so.
fn asks(cases: &[(&str, &str)]) {
    for (text, place) in cases {
        let (_, unread) = read_with(text, "");
        assert_eq!(unread, [format!("a.rs {place}")], "{text}");
    }
}

#[test]
fn the_names_are_found_however_they_are_given() {
    let text = r##"
        use other::tool;
        fn a() { kalango_proc::command("one").arg("not-this"); }
        fn sh(prog: &str, args: &[&str]) { kalango_proc::command(prog).args(args); }
        fn more(x: HashMap<u8, u8>, prog: &str) { sh(prog, &[]) }
        fn b() { sh("two", &["no"]); more(m(1, 2), "/usr/sbin/three"); }
        fn named() -> String { std::env::var("X_FOUR").unwrap_or_else(|| "four".into()) }
        fn c() { kalango_proc::command(named()); let p = if x == "not-this" { "five" } else { "six" }; kalango_proc::command(&p); }
        fn h() { let p = "old"; let p = "twelve"; kalango_proc::command(p); if let Some(t) = found() { kalango_proc::command(t); } }
        fn found() -> Option<&'static str> { ["thirteen"].into_iter().find(|_| Path::new("/proc/self/exe").exists()) }
        fn g() { let bin = named(); kalango_proc::command(&bin); Command::new("ten"); crate::apps::app_command("org.App", "eleven"); }
        fn d(v: &[String]) { for q in ["seven", "eight"] { kalango_proc::command(q); } kalango_proc::command(&v[0]); }
        fn i() { kalango_proc::command(tool()); }
        // kalango_proc::command("comment")
        const S: &str = r#"kalango_proc::command("string")"#;
        #[cfg(test)]
        mod tests { fn t() { kalango_proc::command("test"); let c = '{'; } }
        fn e<'a>(s: &'a str) { let brace = '}'; kalango_proc::command("nine"); }
    "##;
    let (programs, unread) = read_with(text, "pub fn tool() -> &'static str { TOOL }\nconst TOOL: &str = \"fourteen\";");
    assert_eq!(programs, ["eight", "eleven", "five", "four", "fourteen", "nine", "one", "seven", "six", "ten", "thirteen", "three", "twelve", "two"]);
    assert_eq!(unread, ["a.rs d()"]);
}

#[test]
fn a_command_by_another_name_is_a_command() {
    gives(&[
        ("use kalango_proc::command; fn a() { command(\"x1\"); }", &["x1"]),
        ("use kalango_proc::command as start; fn a() { start(\"x1\"); }", &["x1"]),
        ("use kalango_proc::{other, command}; fn a() { command(\"x1\"); }", &["x1"]),
        ("use kalango_proc::*; fn a() { command(\"x1\"); }", &["x1"]),
        ("use kalango_proc as k; fn a() { k::command(\"x1\"); }", &["x1"]),
        ("use std::process::{Command as C, Stdio}; fn a() { C::new(\"x1\"); }", &["x1"]),
        ("type C = std::process::Command; fn a() { C::new(\"x1\"); }", &["x1"]),
        ("fn a() { std::process::Command::new(\"x1\"); }", &["x1"]),
        // (a function of the crate with that name is not it)
        ("fn a() { other::command(\"no\"); kalango_proc::command(\"x1\"); } mod other { fn command(x: &str) {} }", &["x1"]),
    ]);
    asks(&[("fn a() { let f = kalango_proc::command; f(\"x1\"); }", "command"), ("fn a() { v.map(Command::new); }", "new")]);
}

#[test]
fn a_program_inside_another_is_found() {
    gives(&[
        ("fn a() { kalango_proc::command(\"sh\").args([\"-c\", \"cd /x && A=1 y1 | y2 $(y3 -a); echo no\"]); }", &["sh", "y1", "y2", "y3"]),
        ("fn a() { kalango_proc::command(\"sh\").arg(\"-c\").arg(SCRIPT); } const SCRIPT: &str = \"if y1; then exec y2; fi\";", &["sh", "y1", "y2"]),
        ("fn a() { kalango_proc::command(\"pkexec\").arg(\"y1\").arg(\"no\"); }", &["pkexec", "y1"]),
        ("fn a() { kalango_proc::command(\"sudo\").args([\"-n\", \"-u\", \"no\", \"y1\", \"no\"]); }", &["sudo", "y1"]),
        ("fn a() { kalango_proc::command(\"timeout\").arg(\"20\").arg(\"y1\"); }", &["timeout", "y1"]),
        ("fn a() { let mut c = kalango_proc::command(\"systemd-run\"); c.args([\"--user\", \"-p\", \"no=1\"]).arg(format!(\"--unit={u}\")); c.arg(\"--\").arg(tool()); } fn tool() -> &'static str { \"y1\" }", &["systemd-run", "y1"]),
        ("fn a() { kalango_proc::command(\"setsid\").arg(\"nohup\").arg(\"env\").args([\"A=1\", \"nice\", \"-n\", \"5\", \"y1\"]); }", &["env", "nice", "nohup", "setsid", "y1"]),
        ("fn sh(p: &str, a: &[&str]) { kalango_proc::command(p).args(a); } fn a() { sh(\"timeout\", &[\"-k\", \"2\", \"5\", \"y1\"]); }", &["timeout", "y1"]),
        ("struct C; impl C { fn run(&self, p: &str, a: &[&str]) { Command::new(p).args(a); } fn chroot(&self, args: &[&str]) { let mut a = vec![TARGET]; a.extend_from_slice(args); self.run(\"chroot\", &a) } } fn a(c: &C) { c.chroot(&[\"y1\", \"no\"]); }", &["chroot", "y1"]),
    ]);
    asks(&[
        ("fn a(x: &X) { kalango_proc::command(\"pkexec\").arg(&x.tool); }", "\"pkexec\""),
        ("fn a(x: &X) { kalango_proc::command(\"sh\").arg(\"-c\").arg(&x.script); }", "\"sh\""),
        ("fn a() { kalango_proc::command(\"sh\").arg(\"-c\").arg(format!(\"exec {}\", x.tool)); }", "\"sh\""),
        ("fn a() { kalango_proc::command(\"sudo\"); }", "\"sudo\""),
        ("fn a() { kalango_proc::command(\"bwrap\").arg(\"y1\"); }", "\"bwrap\""),
    ]);
}

#[test]
fn what_glib_and_the_terminal_start_is_found() {
    gives(&[
        ("fn a() { gio::Subprocess::newv(&[OsStr::new(\"z1\"), \"no\".as_ref()], F); }", &["z1"]),
        ("fn a() { let argv = argv(); let a: Vec<&OsStr> = argv.iter().map(OsStr::new).collect(); gio::Subprocess::newv(&a, F); } fn argv() -> Vec<String> { let mut a = vec![\"z1\".to_string(), \"no\".into()]; a.push(\"no\".into()); a }", &["z1"]),
        ("fn a() { gio::AppInfo::create_from_commandline(\"z1 --no\", None, F); glib::spawn_command_line_async(\"/usr/bin/z2 no\"); }", &["z1", "z2"]),
        ("fn a() { term.spawn_async(F, None, &[\"z1\", \"no\"], &[], G, || {}, -1, C, |r| {}); pty.spawn_async(None, &[\"z2\"], &[], G, || {}, -1, C, |r| {}); }", &["z1", "z2"]),
        ("fn a() { let mut argv = vec![\"z1\".to_string()]; argv[0] = \"z2\".into(); let (argv, flags) = crate::apps::terminal_command(argv); term.spawn_async(F, None, &argv, &[], flags, || {}, -1, C, |r| {}); }", &["z1", "z2"]),
        ("fn a() { in_terminal(\"z1\"); crate::terminal::run(&s, None, &format!(\"z2 {quoted}\")); } fn in_terminal(command: &str) { crate::terminal::run(&s, None, command); }", &["z1", "z2"]),
    ]);
    asks(&[
        ("fn a(x: &X) { gio::Subprocess::newv(&x.argv, F); }", "x.argv"),
        ("fn a() { let l = gio::SubprocessLauncher::new(F); l.spawn(&[\"z1\"]); }", "new()"),
        ("fn a(x: &X) { gio::AppInfo::create_from_commandline(&x.exec, None, F); }", "x.exec"),
        ("fn a(x: &X) { crate::terminal::run(&s, None, &format!(\"{} a\", x.tool)); }", "format!(\"{} a\", x.tool)"),
    ]);
}

#[test]
fn every_value_a_variable_can_have_counts() {
    gives(&[
        ("fn a() { let mut p = \"v1\"; if x { p = \"v2\"; } kalango_proc::command(p); }", &["v1", "v2"]),
        ("fn a() { let p; if x { p = \"v1\"; } else { p = \"v2\"; } kalango_proc::command(p); }", &["v1", "v2"]),
        ("const TOOL: &str = \"v2\"; fn a() { let p = if x { \"v1\" } else { TOOL }; kalango_proc::command(p); }", &["v1", "v2"]),
        ("fn a() { let p = match x { \"no\" => \"v1\", X::B | X::C => { let y = 1; \"v2\" } _ => return }; kalango_proc::command(p); }", &["v1", "v2"]),
        // (a variable of an inner block is not it)
        ("fn a() { let p = \"v1\"; { let p = \"no\"; } kalango_proc::command(p); }", &["v1"]),
        ("fn a() { let p = which(\"v1\").or_else(|| which(\"v2\")); kalango_proc::command(p.unwrap()); } fn which(n: &str) -> Option<PathBuf> { env::split_paths(&x).map(|d| d.join(n)).find(|p| p.is_file()) }", &["v1", "v2"]),
        ("fn a() -> &'static str { if x { return \"v1\"; } \"v2\" } fn b() { kalango_proc::command(a()); }", &["v1", "v2"]),
        ("fn a() { kalango_proc::command(format!(\"{}/bin/v1\", \"no\")); let t = \"v2\"; kalango_proc::command(format!(\"/usr/bin/{t}\")); }", &["v1", "v2"]),
    ]);
    asks(&[
        ("fn a(x: &X) { let p = if y { \"v1\" } else { x.tool }; kalango_proc::command(p); }", "p"),
        ("fn a(x: &X) { let mut p = \"v1\"; if y { p = x.tool; } kalango_proc::command(p); }", "p"),
        ("fn a(x: &X) { kalango_proc::command(format!(\"v1-{}\", x.kind)); }", "format!(\"v1-{}\", x.kind)"),
        ("fn a() { for (p, q) in [(\"v1\", \"v2\")] { kalango_proc::command(p); } }", "p"),
        ("fn a(p: &str) { if let Some((p, _)) = x { kalango_proc::command(p); } }", "p"),
        ("fn a(p: &str) { let run = |p: &str| kalango_proc::command(p); run(\"v1\"); }", "p"),
        ("fn a() { kalango_proc::command(outside::tool()); }", "outside::tool()"),
        ("fn a() { kalango_proc::command(\"v1\".to_string() + X); }", "\"v1\".to_string() + X"),
    ]);
}

#[test]
fn a_function_of_ours_is_followed_wherever_it_is_called() {
    // a method called from another file, a function given as a value
    let (programs, unread) = read_with("use other::start; fn a(c: &Runner) { c.go(\"w1\"); Runner::make(\"w2\"); start(\"w3\"); v.iter().for_each(start); }",
        "pub struct Runner; impl Runner { pub fn go(&self, p: &str) { kalango_proc::command(p); } pub fn make(p: &str) { kalango_proc::command(p); } }\npub fn start(p: &str) { kalango_proc::command(p); }");
    assert_eq!(programs, ["w1", "w2", "w3"]);
    assert_eq!(unread, ["a.rs start"]);
}

#[test]
fn a_command_kept_as_text_is_read() {
    gives(&[
        ("fn a() -> Value { let command = match x { \"no\" => format!(\"t1 {}\", q(y)), _ => line(y) }; json!({\"keys\": keys, \"command\": command}) } fn line(y: &str) -> String { format!(\"cd {} && exec t2 {y}\", q(y)) }", &["t1", "t2"]),
    ]);
    asks(&[("fn a(x: &X) -> Value { let command = format!(\"cd {} && exec {}\", y, x.tool); json!({\"command\": command}) }", "command")]);
}

#[test]
fn a_shell_line_gives_its_commands() {
    let names = |t: &str| shell_commands(t).iter().map(|w| match &w[0] { Word::Text(t) => t.clone(), _ => "?".into() }).collect::<Vec<_>>();
    assert_eq!(names("a1 'x; no' \"y $(a2 z)\" >/no 2>&1 && ! a3 || { a4; } # no"), ["a2", "a1", "a3", "a4"]);
    assert_eq!(names("for f in no no; do\n a1 \"$f\"\ndone\nwhile read x; do a2; done < no"), ["a1", "a2"]);
    assert_eq!(names("case \"$1\" in\n no) a1 ;;\n no|no) a2; a3 ;;\nesac\na4"), ["a1", "a2", "a3", "a4"]);
    assert_eq!(names("f() { a1; }\nf x\nX=$(a2) Y=1 a3 <<EOF\nno no\nEOF\na4"), ["a2", "a1", "a3", "a4"]);
    assert_eq!(names("$T x; command -v no >/dev/null; [ -f no ] && \"$HOME/x\" y"), ["?", "?"]);
}
