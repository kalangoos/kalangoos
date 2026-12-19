//! Trace capture for Kalango Train (contract: docs/INGEST.md of the kalango-train repository, schema version 1).
//!
//! The agent turns what it does into OTLP spans: one root span per conversation turn (`kalango.turn`), one child per
//! model call (`chat <model>`) and one per tool call (`execute_tool <name>`). They go as OTLP/HTTP JSON over the
//! Unix socket `$XDG_RUNTIME_DIR/kalango/traind.sock` (`KALANGO_TRAIND_SOCKET` overrides it) to the Train daemon.
//!
//! A span goes twice when it lasts: once when it begins (`StartData`, without an end time, so a running trace shows
//! its current call) and once, whole, when it ends, with the same ids. The beginning never has content.
//!
//! The rules this module keeps:
//! - **Never in the agent's way.** Spans go into a bounded queue (the oldest is dropped when it is full, and counted);
//!   one background thread batches and sends. A daemon that is absent, slow or answering errors loses spans, never
//!   time: no blocking, no spool on disk, no panic. With recording off, or no socket, a turn costs one settings read.
//! - **Redaction at the source** (`traces_redact`): secrets, environment, private keys, and strings over 64 KiB never
//!   leave the process as they are. The redaction runs on the sender thread, still in this process, before the bytes
//!   are written to the socket.
//! - **The person decides** (`rastros` in `~/.config/kalango/configuracoes.json`): `gravar` (default true) and
//!   `conteudo` (`"completo"` default, or `"so_metadados"`). Metadata only sends no prompt, answer, argument or
//!   result text; recording off sends nothing.
//! - **Taint**: external content (a page, a file, a connector, the screen) that entered the conversation's context
//!   is named in `kalango.taint`, so the curation can leave those turns out.

use crate::kalangod::Tool;
use crate::modelo::{tool_name, Reply};
use crate::motor::Event;
use crate::traces_redact::{Redactor, Stats};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const SCHEMA_VERSION: i64 = 1;
/// The provenance and taint kind of what the person pasted into their request.
const PASTE: &str = "external:paste";
/// Events of content one span carries at most (the receiver keeps 64 per span, the choice and the headroom included).
const MAX_CONTENT_EVENTS: usize = 60;
/// Bytes of content one span carries at most (a request body is 4 MiB at the receiver, and a batch holds many spans).
const MAX_CONTENT_BYTES: usize = 256 * 1024;
/// The event with the registered prompt's text.
const PROMPT_BODY: &str = "kalango.prompt.body";

// ---------------------------------------------------------------- the person's switches

/// What the person allowed (Settings › Privacy and security › Privacy and traces).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub record: bool,
    /// the text of prompts, answers, arguments and results goes too (`"completo"`), or only the structure
    pub content: bool,
    /// when the collection was last turned on again (ms): a turn begun under another value had an interval without it
    pub since: u64,
    /// when the text was last allowed again (ms): a conversation older than this may hold what was said meanwhile
    pub content_since: u64,
}

impl Default for Config {
    fn default() -> Self {
        Config { record: true, content: true, since: 0, content_since: 0 }
    }
}

impl Config {
    /// From the settings file's object: `rastros: {"gravar": true|false, "conteudo": "completo"|"so_metadados",
    /// "desde": ms, "conteudo_desde": ms}`. A missing key is the default; an unknown value is the safer one (metadata
    /// only; an interval that never ended).
    pub fn from_settings(settings: &Value) -> Config {
        let r = &settings["rastros"];
        let time = |v: &Value| if v.is_null() { 0 } else { v.as_u64().unwrap_or(u64::MAX) };
        Config {
            record: r["gravar"].as_bool().unwrap_or(true),
            content: match r["conteudo"].as_str() {
                None | Some("completo") => true,
                Some(_) => false,
            },
            since: time(&r["desde"]),
            content_since: time(&r["conteudo_desde"]),
        }
    }

    /// Whether the text of a conversation begun at `ms` may go. One begun before the text was last allowed may hold (and
    /// its answers and summaries may repeat) what was said while it was not, so it stays without text to its end.
    fn content_for(&self, ms: u64) -> bool {
        self.content && (self.content_since == 0 || ms > self.content_since)
    }

    pub fn load() -> Config {
        let file = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .map(|d| d.join("kalango/configuracoes.json"));
        file.map_or_else(Config::default, |f| Config::read(&f))
    }

    /// With no file, the defaults. One that is there and cannot be read is not "nothing chosen": the settings are written
    /// in place, and it may be half written because the person is turning this off now. It is read again, and then
    /// nothing is recorded.
    fn read(file: &Path) -> Config {
        for _ in 0..3 {
            match std::fs::read(file) {
                Ok(b) => {
                    if let Ok(v) = serde_json::from_slice::<Value>(&b) {
                        return Config::from_settings(&v);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Config::default(),
                Err(_) => {}
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Config { record: false, content: false, ..Config::default() }
    }

    /// The contract's `kalango.privacy.mode`: `content` or `metadata` (`none` is never sent: recording off sends nothing).
    fn privacy_mode(&self) -> &'static str {
        if self.content {
            "content"
        } else {
            "metadata"
        }
    }
}

// ---------------------------------------------------------------- spans

#[derive(Clone, Debug)]
enum Attr {
    Str(String),
    Int(i64),
    Bool(bool),
    List(Vec<String>),
    /// JSON that goes as text, redacted
    Json(Value),
}

#[derive(Clone, Debug)]
struct EventData {
    name: &'static str,
    time_ns: u64,
    attrs: Vec<(String, Attr)>,
}

/// Under which choice of the person's a turn began: compared with the switches as they are when it is sent.
#[derive(Clone, Copy, Debug, Default)]
struct TurnStamp {
    since: u64,
    conversation_ms: u64,
}

/// The stamp's `since` of a turn that had the collection turned off in the middle: no switch has this value.
const CUT: u64 = u64::MAX;

#[derive(Clone, Debug)]
struct SpanData {
    trace_id: [u8; 16],
    span_id: [u8; 8],
    parent: Option<[u8; 8]>,
    name: String,
    /// OTLP SpanKind: 1 internal, 3 client
    kind: u8,
    start_ns: u64,
    end_ns: u64,
    attrs: Vec<(String, Attr)>,
    events: Vec<EventData>,
    /// the span failed; the message is short and never has the person's content
    error: Option<String>,
    is_root: bool,
    privacy: &'static str,
    /// set on a span whose events have the prompt's text: how far it got, for the calls after it
    prompt_text: Option<Arc<AtomicU8>>,
    turn: TurnStamp,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn now_ns() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0)
}

fn random_id<const N: usize>() -> [u8; N] {
    use ring::rand::SecureRandom;
    let rng = ring::rand::SystemRandom::new();
    let mut id = [0u8; N];
    loop {
        if rng.fill(&mut id).is_err() {
            // (never all zero, even if the system's randomness failed: time and a counter)
            static N_CALLS: AtomicU64 = AtomicU64::new(1);
            let v = now_ns() ^ N_CALLS.fetch_add(1, Ordering::Relaxed).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            for (i, b) in id.iter_mut().enumerate() {
                *b = (v >> ((i % 8) * 8)) as u8 | 1;
            }
        }
        if id.iter().any(|b| *b != 0) {
            return id;
        }
    }
}

/// What begins.
#[derive(Clone, Debug)]
enum Began {
    Turn,
    /// `model` is a catalogue id or "modelo local" (`modelo::catalogue_name`)
    Chat {
        model: &'static str,
        prompt: Option<Arc<Prompt>>,
    },
    /// one of the system's own tools
    Tool {
        name: String,
    },
    /// a connector's tool. Its name is a third party's free text (it can hold a person's name, an address): a start says
    /// only that it is one and what kind of outside it reaches (`external_kind`). The finished span has the name.
    Connector {
        kind: &'static str,
    },
}

/// A span that began and has not ended. It has no place for content: no events, no free attributes, no error. While
/// it runs nobody knows yet whether a secret comes into the turn, and nothing takes back what was already sent.
/// **Do not add a field with text of the turn here** (the request, arguments, a file's name, an address).
#[derive(Clone, Debug)]
struct StartData {
    trace_id: [u8; 16],
    span_id: [u8; 8],
    parent: Option<[u8; 8]>,
    what: Began,
    start_ns: u64,
    privacy: &'static str,
    turn: TurnStamp,
}

impl StartData {
    /// The span as OTLP/HTTP JSON, without `endTimeUnixNano`: the receiver's sign that it is still open.
    fn to_otlp(&self) -> Value {
        let text = |k: &str, v: &str| json!({"key": k, "value": {"stringValue": v}});
        let (name, kind, attrs) = match &self.what {
            Began::Turn => ("kalango.turn".to_string(), 1, vec![]),
            Began::Chat { model, prompt } => {
                let mut a = vec![text("gen_ai.operation.name", "chat"), text("gen_ai.provider.name", "llama.cpp"), text("gen_ai.request.model", model)];
                if let Some(p) = prompt {
                    a.push(text("kalango.prompt.name", &p.name));
                    a.push(json!({"key": "kalango.prompt.version", "value": {"intValue": p.version.to_string()}}));
                }
                (format!("chat {model}"), 3, a)
            }
            Began::Tool { name } => {
                (format!("execute_tool {name}"), 1, vec![text("gen_ai.operation.name", "execute_tool"), text("gen_ai.tool.name", name)])
            }
            Began::Connector { kind } => (
                "execute_tool mcp".to_string(),
                1,
                vec![
                    text("gen_ai.operation.name", "execute_tool"),
                    text("gen_ai.tool.name", "mcp"),
                    json!({"key": "kalango.taint", "value": {"arrayValue": {"values": [{"stringValue": kind}]}}}),
                ],
            ),
        };
        let mut span = json!({
            "traceId": hex(&self.trace_id),
            "spanId": hex(&self.span_id),
            "name": name,
            "kind": kind,
            "startTimeUnixNano": self.start_ns.to_string(),
            "attributes": attrs,
        });
        if let Some(p) = &self.parent {
            span["parentSpanId"] = json!(hex(p));
        }
        span
    }
}

/// What goes in a batch.
#[derive(Clone, Debug)]
enum Queued {
    Start(StartData),
    End(SpanData),
}

impl Queued {
    /// The same without any text: for what was recorded with content and goes after the person turned content off.
    fn without_content(&self) -> Queued {
        let mut q = self.clone();
        match &mut q {
            Queued::Start(s) => s.privacy = "metadata",
            Queued::End(s) => {
                s.privacy = "metadata";
                s.events.clear();
                for (_, v) in s.attrs.iter_mut().filter(|(k, _)| k == "kalango.privacy.mode") {
                    *v = Attr::Str("metadata".into());
                }
            }
        }
        q
    }

    fn turn(&self) -> TurnStamp {
        match self {
            Queued::Start(s) => s.turn,
            Queued::End(s) => s.turn,
        }
    }

    /// The prompt's text this span carries, when it was written in the last request.
    fn written_prompt(&self) -> Option<&AtomicU8> {
        match self {
            Queued::End(s) => s.prompt_text.as_deref().filter(|p| p.load(Ordering::Relaxed) == PROMPT_WRITTEN),
            Queued::Start(_) => None,
        }
    }
}

/// How far the prompt's text of a turn got (`Inner::prompt_text`). Until it arrived, each finished call carries it: the
/// final pass may take the content out of a span, and a batch may be lost.
const PROMPT_NOT_ARRIVED: u8 = 0;
const PROMPT_WRITTEN: u8 = 1;
const PROMPT_ARRIVED: u8 = 2;

/// What can be written into a request.
trait Outgoing {
    fn otlp(&self, red: &Redactor) -> Value;
    fn privacy(&self) -> &'static str;
    /// the counters count finished spans only: a start says nothing that its end does not say again
    fn finished(&self) -> bool;
    /// `v` is what of it goes in the request, after the final pass
    fn written(&self, _v: &Value) {}
}

impl Outgoing for SpanData {
    fn otlp(&self, red: &Redactor) -> Value {
        self.to_otlp(red)
    }
    fn privacy(&self) -> &'static str {
        self.privacy
    }
    fn finished(&self) -> bool {
        true
    }
}

impl Outgoing for Queued {
    fn otlp(&self, red: &Redactor) -> Value {
        match self {
            Queued::Start(s) => s.to_otlp(),
            Queued::End(s) => s.to_otlp(red),
        }
    }
    fn privacy(&self) -> &'static str {
        match self {
            Queued::Start(s) => s.privacy,
            Queued::End(s) => s.privacy,
        }
    }
    fn finished(&self) -> bool {
        matches!(self, Queued::End(_))
    }
    fn written(&self, v: &Value) {
        if let Queued::End(SpanData { prompt_text: Some(p), .. }) = self {
            if v["events"].as_array().is_some_and(|e| e.iter().any(|e| e["name"] == PROMPT_BODY)) {
                let _ = p.compare_exchange(PROMPT_NOT_ARRIVED, PROMPT_WRITTEN, Ordering::Relaxed, Ordering::Relaxed);
            }
        }
    }
}

/// The end of a span whose start went and whose own end may not: the person turned the collection off in between. It has
/// what the start had, no time after the last request that went, and for the turn itself what its end says of who it is
/// and of secrets (the receiver keeps the text sent before only when the turn's end says nothing of a secret).
struct Closing {
    start: StartData,
    root: Option<SpanData>,
    end_ns: u64,
}

/// The error of a `Closing`.
const COLLECTION_OFF: &str = "collection_off";

/// What a turn's `Closing` keeps of the attributes of its end.
const CLOSING_ATTRS: [&str; 6] =
    ["kalango.session.id", "kalango.agent.id", "kalango.turn.index", "kalango.privacy.mode", "kalango.secret_in_context", "kalango.taint"];

impl Outgoing for Closing {
    fn otlp(&self, red: &Redactor) -> Value {
        let mut v = match &self.root {
            Some(r) => {
                let Queued::End(mut r) = Queued::End(r.clone()).without_content() else { return Value::Null };
                r.attrs.retain(|(k, _)| CLOSING_ATTRS.contains(&k.as_str()));
                r.to_otlp(red)
            }
            None => self.start.to_otlp(),
        };
        v["endTimeUnixNano"] = json!(self.end_ns.max(self.start.start_ns).to_string());
        v["status"] = json!({"code": 2, "message": COLLECTION_OFF});
        v
    }
    fn privacy(&self) -> &'static str {
        "metadata"
    }
    fn finished(&self) -> bool {
        false
    }
}

/// The starts that arrived and whose end did not arrive yet.
#[derive(Default)]
struct Opened {
    starts: VecDeque<StartData>,
    /// the turns closed while they still ran: their own end still goes, with the marks known only then
    closed: Vec<[u8; 8]>,
    /// when the last request arrived
    last_ns: u64,
}

impl Opened {
    /// (a start beyond this many is forgotten: the receiver closes by itself what it hears no more of)
    const MOST: usize = 512;

    fn arrived(&mut self, sent: &[Cow<Queued>]) {
        self.last_ns = now_ns();
        for q in sent {
            if let Queued::Start(s) = q.as_ref() {
                if self.starts.len() >= Self::MOST {
                    self.starts.pop_front();
                }
                self.starts.push_back(s.clone());
            }
        }
        // (the real end is there, with its content: an end of ours after it would take the content away)
        let ended: HashSet<[u8; 8]> = sent.iter().filter_map(|q| if let Queued::End(s) = q.as_ref() { Some(s.span_id) } else { None }).collect();
        self.starts.retain(|s| !ended.contains(&s.span_id));
        self.closed.retain(|id| !ended.contains(id));
    }

    /// Whether a switch that moved now would have something to close.
    fn waiting(&self) -> bool {
        self.starts.iter().any(|s| !self.closed.contains(&s.span_id))
    }

    /// The collection was turned off with nothing ending: the ends of what `cut` says, at once. A turn's goes without the
    /// marks only its end knows (a secret, the taint), so it stays here and goes again, with them, when the turn ends: the
    /// receiver keeps the last one.
    fn close_now(&mut self, cut: impl Fn(TurnStamp) -> bool) -> Vec<Closing> {
        let mut closing = Vec::new();
        for start in std::mem::take(&mut self.starts) {
            let root = start.parent.is_none();
            if !cut(start.turn) || self.closed.contains(&start.span_id) {
                self.starts.push_back(start);
                continue;
            }
            if root {
                self.closed.push(start.span_id);
                self.starts.push_back(start.clone());
            }
            closing.push(Closing { start, root: None, end_ns: self.last_ns });
        }
        closing
    }

    /// After a batch: the ends to send for the turns `cut` says had the collection turned off (a turn's own only with
    /// its end, which knows whether a secret came in), and the starts whose end passed are forgotten.
    fn settle(&mut self, batch: &[Queued], cut: impl Fn(TurnStamp) -> bool) -> Vec<Closing> {
        let ended: HashMap<[u8; 8], &SpanData> =
            batch.iter().filter_map(|q| if let Queued::End(s) = q { Some((s.span_id, s)) } else { None }).collect();
        let mut closing = Vec::new();
        for start in std::mem::take(&mut self.starts) {
            let end = ended.get(&start.span_id).copied();
            let root = start.parent.is_none();
            if (cut(start.turn) || end.is_some_and(|e| cut(e.turn))) && (!root || end.is_some()) {
                let end_ns = end.map_or(self.last_ns, |e| e.end_ns.min(self.last_ns));
                closing.push(Closing { start, root: end.filter(|_| root).cloned(), end_ns });
            } else if end.is_none() {
                self.starts.push_back(start);
            }
        }
        self.closed.retain(|id| self.starts.iter().any(|s| s.span_id == *id));
        closing
    }
}

/// The fixed part of the system prompt, with `{…}` where the person's data goes (never the data): what Kalango Train
/// keeps in its prompt registry. The text of a version never changes.
#[derive(Debug, PartialEq)]
pub struct Prompt {
    pub name: String,
    pub version: i64,
    pub body: String,
}

fn attr_json(a: &Attr, red: &Redactor, redact_text: bool, stats: &mut Stats) -> Value {
    match a {
        Attr::Str(s) if redact_text => json!({"stringValue": red.redact_str(s, stats)}),
        Attr::Str(s) => json!({"stringValue": s}),
        Attr::Int(n) => json!({"intValue": n.to_string()}),
        Attr::Bool(b) => json!({"boolValue": b}),
        Attr::List(l) => json!({"arrayValue": {"values": l.iter().map(|s| json!({"stringValue": s})).collect::<Vec<_>>()}}),
        Attr::Json(v) => json!({"stringValue": red.redact_value(v, stats).to_string()}),
    }
}

impl SpanData {
    /// The span as OTLP/HTTP JSON. Redaction happens here: event text and bodies, and the error message.
    fn to_otlp(&self, red: &Redactor) -> Value {
        let mut stats = Stats::default();
        let events: Vec<Value> = self
            .events
            .iter()
            .map(|e| {
                json!({
                    "timeUnixNano": e.time_ns.to_string(),
                    "name": e.name,
                    "attributes": e.attrs.iter().map(|(k, v)| json!({"key": k, "value": attr_json(v, red, true, &mut stats)})).collect::<Vec<_>>(),
                })
            })
            .collect();
        let mut attrs: Vec<Value> = self.attrs.iter().map(|(k, v)| json!({"key": k, "value": attr_json(v, red, false, &mut stats)})).collect();
        if stats.omitted_large > 0 {
            attrs.push(json!({"key": "kalango.truncated", "value": {"boolValue": true}}));
        }
        if stats.redacted > 0 {
            attrs.push(json!({"key": "kalango.redactions", "value": {"intValue": stats.redacted.to_string()}}));
        }
        let mut span = json!({
            "traceId": hex(&self.trace_id),
            "spanId": hex(&self.span_id),
            "name": self.name,
            "kind": self.kind,
            "startTimeUnixNano": self.start_ns.to_string(),
            "endTimeUnixNano": self.end_ns.max(self.start_ns).to_string(),
            "attributes": attrs,
        });
        if let Some(p) = &self.parent {
            span["parentSpanId"] = json!(hex(p));
        }
        if !events.is_empty() {
            span["events"] = json!(events);
        }
        span["status"] = match &self.error {
            Some(m) => json!({"code": 2, "message": m}),
            None => json!({"code": 1}),
        };
        span
    }
}

/// What the final pass did over a body.
#[derive(Debug, Default, Clone, Copy)]
struct Tally {
    /// spans in which it still found a secret (their content was taken out)
    hits: u64,
    /// spans it could not clean and left out
    dropped: u64,
}

/// The span as OTLP JSON, after the first pass (`first`: redaction as the span is written) and the final one
/// (`guard`: a separate, detection-only look at what is about to leave). The final pass decodes every string to any
/// depth, reads the keys, and reads the text with its escapes as separators; it trusts nothing the first pass parsed.
/// A span in which it finds a secret goes without its events (so without any content), with
/// `kalango.redactions.final` saying how many it found; if it is still not clean the span is left out.
fn guarded_otlp<S: Outgoing>(sp: &S, first: &Redactor, guard: &Redactor, tally: &mut Tally) -> Option<Value> {
    let mut v = sp.otlp(first);
    // two looks: the values, each with the same rules as the first pass (the serialized JSON around a value,
    // `"}}],"name":`, must not make a kept `${{ … }}` or "Password:" look like a secret; strings in strings are decoded
    // by scan_value); and the span's content as one text, its values joined by line breaks, so a secret whose name is
    // in one value and whose value is in the next (two events, two messages) is still seen
    let look = |v: &Value| guard.scan_value(v) + guard.scan_text(&joined_content(v));
    let hits = look(&v);
    if hits == 0 {
        return Some(v);
    }
    if !sp.finished() {
        // (a start has no content to take out: what was found is in the name, so it does not go; its end is counted)
        return None;
    }
    tally.hits += 1;
    if let Some(o) = v.as_object_mut() {
        o.remove("events");
        if let Some(a) = o.get_mut("attributes").and_then(Value::as_array_mut) {
            a.push(json!({"key": "kalango.redactions.final", "value": {"intValue": hits.to_string()}}));
            if !a.iter().any(|x| x["key"] == "kalango.content.omitted") {
                a.push(json!({"key": "kalango.content.omitted", "value": {"stringValue": "final_pass"}}));
            }
        }
    }
    if look(&v) > 0 {
        tally.dropped += 1;
        return None;
    }
    Some(v)
}

/// The content of a span as one text: the text of its content attributes and of its events' (`content`, `body`, and
/// the `….content` / `….result` / `….arguments` ones; not the roles, names, ids and other structure of OTLP), in order,
/// one per line.
fn joined_content(v: &Value) -> String {
    let is_content = |k: &str| matches!(k, "content" | "body") || [".content", ".result", ".arguments"].iter().any(|x| k.ends_with(x));
    let mut out = String::new();
    let mut push = |attrs: &Value| {
        for a in attrs.as_array().into_iter().flatten() {
            if let (true, Some(t)) = (a["key"].as_str().is_some_and(is_content), a["value"]["stringValue"].as_str()) {
                out.push_str(t);
                out.push('\n');
            }
        }
    };
    push(&v["attributes"]);
    for e in v["events"].as_array().into_iter().flatten() {
        push(&e["attributes"]);
    }
    out
}

/// The request body for spans: one `resourceSpans` per privacy mode (the mode is a resource attribute).
fn request_body<S: Outgoing>(spans: &[&S], red: &Redactor, guard: &Redactor, tally: &mut Tally) -> Value {
    let mut by_mode: Vec<(&'static str, Vec<Value>)> = Vec::new();
    for s in spans {
        // (a bug in a detector costs this span only, never the sender thread: the text comes from outside)
        let v = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| guarded_otlp(*s, red, guard, tally))) {
            Ok(Some(v)) => {
                s.written(&v);
                v
            }
            Ok(None) => continue,
            Err(_) => {
                tally.dropped += s.finished() as u64;
                continue;
            }
        };
        match by_mode.iter_mut().find(|(m, _)| *m == s.privacy()) {
            Some((_, l)) => l.push(v),
            None => by_mode.push((s.privacy(), vec![v])),
        }
    }
    json!({"resourceSpans": by_mode.into_iter().map(|(mode, spans)| json!({
        "resource": {"attributes": [
            {"key": "service.name", "value": {"stringValue": "kalango-agente"}},
            {"key": "service.version", "value": {"stringValue": env!("CARGO_PKG_VERSION")}},
            {"key": "kalango.schema_version", "value": {"intValue": SCHEMA_VERSION.to_string()}},
            {"key": "kalango.privacy.mode", "value": {"stringValue": mode}},
        ]},
        "scopeSpans": [{"scope": {"name": "kalango.agent", "version": env!("CARGO_PKG_VERSION")}, "spans": spans}],
    })).collect::<Vec<_>>()})
}

// ---------------------------------------------------------------- the exporter: bounded queue + one thread

/// How the sender thread behaves (the defaults follow the contract; tests shorten the waits).
#[derive(Clone, Debug)]
pub struct Tuning {
    /// spans waiting at most; the oldest is dropped beyond it
    pub capacity: usize,
    /// wait before trying a daemon that failed again, and the most it grows to (doubling)
    pub retry_base: Duration,
    pub retry_max: Duration,
    /// connection, write and answer wait
    pub io_timeout: Duration,
    /// a batch: at most this many spans / bytes of body; sent at the end of the root span or after `linger`
    pub max_batch_spans: usize,
    pub max_batch_bytes: usize,
    pub linger: Duration,
    /// while something began and did not end, how often to look whether the collection was turned off
    pub switch_look: Duration,
}

impl Default for Tuning {
    fn default() -> Self {
        Tuning {
            capacity: 2048,
            retry_base: Duration::from_secs(5),
            retry_max: Duration::from_secs(20),
            io_timeout: Duration::from_millis(200),
            max_batch_spans: 100,
            max_batch_bytes: 512 * 1024,
            linger: Duration::from_secs(1),
            switch_look: Duration::from_millis(500),
        }
    }
}

#[derive(Default)]
struct Queue {
    /// finished spans, and apart from them the few that only began: room is made, and a span finds its own start, without
    /// going through a long queue on the engine's thread
    ended: VecDeque<SpanData>,
    starts: VecDeque<StartData>,
    /// goes up when the person turns the collection off: what a turn begun before that still records is refused
    generation: u64,
    /// a finished root span is waiting (the turn ended: send now), or a flush was asked
    send_now: bool,
    inflight: bool,
    stop: bool,
}

impl Queue {
    /// Makes room with the oldest start that is not a turn's own; whether there was one.
    fn drop_a_start(&mut self) -> bool {
        let oldest = self.starts.iter().position(|s| s.parent.is_some());
        oldest.is_some_and(|i| self.starts.remove(i).is_some())
    }

    /// Whether there is room for one more. A turn's own start does not count: it never takes a finished span's place.
    fn full(&self, capacity: usize) -> bool {
        self.ended.len() + self.starts.iter().filter(|s| s.parent.is_some()).count() >= capacity
    }

    fn len(&self) -> usize {
        self.ended.len() + self.starts.len()
    }
}

struct Shared {
    q: Mutex<Queue>,
    /// the person's switches as they are now (read on the sender's thread, before each request)
    switches: Box<dyn Fn() -> Config + Send + Sync>,
    cv: Condvar,
    path: PathBuf,
    tuning: Tuning,
    queued: AtomicU64,
    dropped: AtomicU64,
    sent: AtomicU64,
    /// spans in which the final pass found a secret
    redacted_final: AtomicU64,
}

/// What the capture has done (for the Train screen, which will show it; the tests assert on it).
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counters {
    pub queued: u64,
    pub sent: u64,
    pub dropped: u64,
    /// spans the final pass had to take the content out of
    pub redacted_final: u64,
}

#[derive(Clone)]
pub struct Sink {
    shared: Arc<Shared>,
    _guard: Arc<StopOnDrop>,
}

struct StopOnDrop(Arc<Shared>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        if let Ok(mut q) = self.0.q.lock() {
            q.stop = true;
        }
        self.0.cv.notify_all();
    }
}

impl Sink {
    /// Starts the sender thread for this socket path.
    pub fn start(path: &Path, tuning: Tuning, switches: impl Fn() -> Config + Send + Sync + 'static) -> Sink {
        let shared = Arc::new(Shared {
            q: Mutex::new(Queue::default()),
            switches: Box::new(switches),
            cv: Condvar::new(),
            path: path.to_path_buf(),
            tuning,
            queued: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            sent: AtomicU64::new(0),
            redacted_final: AtomicU64::new(0),
        });
        let worker = shared.clone();
        // (a thread that cannot start: the capture is off, the agent unaffected)
        let _ = std::thread::Builder::new().name("kalango-traces".into()).spawn(move || worker_loop(&worker));
        Sink { _guard: Arc::new(StopOnDrop(shared.clone())), shared }
    }

    /// Whether the daemon's socket is there (a turn is not recorded when it is not: nothing to send to).
    pub fn available(&self) -> bool {
        std::fs::metadata(&self.shared.path).is_ok()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn counters(&self) -> Counters {
        Counters {
            queued: self.shared.queued.load(Ordering::Relaxed),
            sent: self.shared.sent.load(Ordering::Relaxed),
            dropped: self.shared.dropped.load(Ordering::Relaxed),
            redacted_final: self.shared.redacted_final.load(Ordering::Relaxed),
        }
    }

    /// The collection's generation now: a turn keeps it (`Queue::generation`).
    fn generation(&self) -> u64 {
        self.shared.q.lock().map_or(0, |q| q.generation)
    }

    /// A span began. With the queue full it takes the place of the oldest start, and of nothing else: with no start
    /// waiting, it is the new one that is left out. Never a turn's own start, which the contract asks for: there is one per
    /// turn, and it goes in over the limit.
    fn push_start(&self, start: StartData, generation: u64) {
        let s = &self.shared;
        let Ok(mut q) = s.q.lock() else { return };
        if q.generation != generation || (start.parent.is_some() && q.full(s.tuning.capacity) && !q.drop_a_start()) {
            return;
        }
        q.starts.push_back(start);
        self.wake(q);
    }

    /// A span ended. With the queue full the oldest start makes room (its end says it all); only with no start waiting
    /// is the oldest finished span lost.
    /// Of a turn cut by the person turning the collection off only its own end is taken, to close what was sent before.
    fn push(&self, mut span: SpanData, generation: u64) {
        let s = &self.shared;
        let Ok(mut q) = s.q.lock() else { return };
        if q.generation != generation {
            if !span.is_root {
                return;
            }
            span.turn.since = CUT;
        }
        // (a start still waiting has nothing left to say: a short call goes once, as before there were starts)
        if let Some(p) = q.starts.iter().rposition(|x| x.span_id == span.span_id) {
            q.starts.remove(p);
        }
        if q.full(s.tuning.capacity) && !q.drop_a_start() {
            q.ended.pop_front();
            s.dropped.fetch_add(1, Ordering::Relaxed);
        }
        if span.is_root {
            q.send_now = true;
        }
        q.ended.push_back(span);
        s.queued.fetch_add(1, Ordering::Relaxed);
        self.wake(q);
    }

    /// Wakes the sender only when it has something to do: the first item (it was asleep), a full batch, the end of a turn.
    /// In between it is gathering, and wakes by itself: waking it for each item would cost the engine's thread more than
    /// the item does.
    fn wake(&self, q: std::sync::MutexGuard<Queue>) {
        let needed = q.len() == 1 || q.len() >= self.shared.tuning.max_batch_spans || q.send_now;
        drop(q);
        if needed {
            // (all: the other one that may be waiting is `flush`)
            self.shared.cv.notify_all();
        }
    }

    /// Waits until what was queued is out (or lost), at most `timeout`: for the end of a one-shot process.
    pub fn flush(&self, timeout: Duration) {
        let s = &self.shared;
        let deadline = Instant::now() + timeout;
        let Ok(mut q) = s.q.lock() else { return };
        q.send_now = true;
        s.cv.notify_all();
        while !(q.len() == 0 && !q.inflight) {
            let now = Instant::now();
            if now >= deadline {
                return;
            }
            match s.cv.wait_timeout(q, deadline - now) {
                Ok((g, _)) => q = g,
                Err(_) => return,
            }
        }
    }
}

fn worker_loop(s: &Shared) {
    let red = Redactor::default();
    let guard = Redactor::default();
    let mut next_try = Instant::now();
    // (a request with only starts that failed holds back the next ones like it, never a finished span)
    let mut next_start = next_try;
    let mut failures = 0u32;
    let mut opened = Opened::default();
    loop {
        let batch: Vec<Queued> = {
            let Ok(mut q) = s.q.lock() else { return };
            while q.len() == 0 {
                if q.stop {
                    return;
                }
                if !opened.waiting() {
                    q = match s.cv.wait(q) {
                        Ok(g) => g,
                        Err(_) => return,
                    };
                    continue;
                }
                // something began and did not end: turning the collection off closes it now, not when the turn next ends
                // something (a long call, an approval waiting for her)
                q = match s.cv.wait_timeout(q, s.tuning.switch_look) {
                    Ok((g, late)) if !late.timed_out() || g.len() > 0 || g.stop => g,
                    Ok((g, _)) => {
                        drop(g);
                        let on = (s.switches)();
                        send_closing(s, &opened.close_now(|t| !on.record || t.since != on.since), &red, &guard);
                        match s.q.lock() {
                            Ok(g) => g,
                            Err(_) => return,
                        }
                    }
                    Err(_) => return,
                };
            }
            // gather for a moment, unless a turn ended or the batch is full
            let deadline = Instant::now() + s.tuning.linger;
            while !q.send_now && q.len() < s.tuning.max_batch_spans && !q.stop {
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                q = match s.cv.wait_timeout(q, deadline - now) {
                    Ok((g, _)) => g,
                    Err(_) => return,
                };
            }
            let max = s.tuning.max_batch_spans;
            let n = q.starts.len().min(max);
            let mut batch: Vec<Queued> = q.starts.drain(..n).map(Queued::Start).collect();
            let n = q.ended.len().min(max - n);
            batch.extend(q.ended.drain(..n).map(Queued::End));
            q.send_now = q.ended.iter().any(|x| x.is_root);
            q.inflight = true;
            batch
        };
        let finished = batch.iter().filter(|x| x.finished()).count() as u64;
        let not_before = if finished > 0 { next_try } else { next_try.max(next_start) };
        if Instant::now() < not_before {
            // the daemon failed a moment ago: not tried again yet; these spans are lost
            s.dropped.fetch_add(finished, Ordering::Relaxed);
            opened.settle(&batch, |_| false);
        } else {
            let (outcome, tally) = send_batch(s, &batch, &red, &guard, &mut opened);
            let (off, since) = (matches!(outcome, Outcome::Off), (s.switches)().since);
            let closing = opened.settle(&batch, |t| off || t.since != since);
            send_closing(s, &closing, &red, &guard);
            s.redacted_final.fetch_add(tally.hits, Ordering::Relaxed);
            s.dropped.fetch_add(tally.dropped, Ordering::Relaxed);
            match outcome {
                Outcome::Sent => {
                    failures = 0;
                    s.sent.fetch_add(finished.saturating_sub(tally.dropped), Ordering::Relaxed);
                }
                Outcome::Rejected => {
                    s.dropped.fetch_add(finished.saturating_sub(tally.dropped), Ordering::Relaxed);
                }
                Outcome::Off => {
                    // the person turned the collection off: nothing more goes of the turns that were being recorded, but
                    // the end of what was already sent (the turns' own ends stay in the queue for that)
                    s.dropped.fetch_add(finished.saturating_sub(tally.dropped), Ordering::Relaxed);
                    if let Ok(mut q) = s.q.lock() {
                        let (mut roots, others): (VecDeque<_>, VecDeque<_>) = q.ended.drain(..).partition(|x| x.is_root);
                        s.dropped.fetch_add(others.len() as u64, Ordering::Relaxed);
                        roots.iter_mut().for_each(|r| r.turn.since = CUT);
                        let send_now = !roots.is_empty();
                        *q = Queue { generation: q.generation + 1, stop: q.stop, ended: roots, send_now, ..Queue::default() };
                    }
                }
                Outcome::Down if finished == 0 => next_start = Instant::now() + s.tuning.retry_base,
                Outcome::Down => {
                    s.dropped.fetch_add(finished.saturating_sub(tally.dropped), Ordering::Relaxed);
                    let wait = s.tuning.retry_base.saturating_mul(1 << failures.min(6)).min(s.tuning.retry_max);
                    failures = failures.saturating_add(1);
                    next_try = Instant::now() + wait;
                }
            }
        }
        if let Ok(mut q) = s.q.lock() {
            q.inflight = false;
        }
        s.cv.notify_all();
    }
}

fn send_closing(s: &Shared, closing: &[Closing], red: &Redactor, guard: &Redactor) {
    if closing.is_empty() {
        return;
    }
    let refs: Vec<&Closing> = closing.iter().collect();
    let body = final_body(&refs, red, guard, &mut Tally::default(), &|b| guard.scan_value(b));
    // (once: when it does not arrive, the receiver closes the turn by itself)
    let _ = body.map(|b| post(&s.path, &b, s.tuning.io_timeout));
}

enum Outcome {
    Sent,
    /// the daemon answered no (bad body, too large, unsupported): the batch is lost, the daemon is fine
    Rejected,
    /// no socket, refused, stalled, or busy: the batch is lost and the daemon is left alone for a while
    Down,
    /// the collection is off
    Off,
}

/// The body to write for `chunk`, or None when nothing may be sent. The last look (`scan`, the final detector over the
/// values of the whole body, the resource's included, as it will be written to the socket) runs here: after the spans were each cleaned it should never find
/// anything, and if it does, or if it fails (a panic), nothing is sent and the spans are counted as dropped.
fn final_body<S: Outgoing>(chunk: &[&S], red: &Redactor, guard: &Redactor, tally: &mut Tally, scan: &dyn Fn(&Value) -> usize) -> Option<String> {
    let body = request_body(chunk, red, guard, tally);
    let found = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| scan(&body))).unwrap_or(1);
    if found > 0 {
        tally.hits += 1;
        tally.dropped += chunk.iter().filter(|s| s.finished()).count() as u64;
        return None;
    }
    Some(body.to_string())
}

fn send_batch(s: &Shared, batch: &[Queued], red: &Redactor, guard: &Redactor, opened: &mut Opened) -> (Outcome, Tally) {
    // chunks of at most the body size the contract recommends
    let mut chunk: Vec<&Queued> = Vec::new();
    let mut size = 0usize;
    let mut worst = Outcome::Sent;
    let tally = std::cell::RefCell::new(Tally::default());
    let mut flush = |chunk: &mut Vec<&Queued>, worst: &mut Outcome| {
        if chunk.is_empty() {
            return;
        }
        // (the switches are read before the body is written and again when it is ready: the redaction takes a while, and what
        // the person turned off meanwhile does not go)
        let mut on = (s.switches)();
        let (body, counted, live) = loop {
            // (what an earlier try wrote was not sent)
            for p in chunk.iter().filter_map(|q| q.written_prompt()) {
                p.store(PROMPT_NOT_ARRIVED, Ordering::Relaxed);
            }
            if !on.record {
                *worst = Outcome::Off;
                chunk.clear();
                return;
            }
            // (a turn that had an interval with the collection off: nothing more of it goes)
            let (live, cut): (Vec<&Queued>, Vec<&Queued>) = chunk.iter().copied().partition(|q| q.turn().since == on.since);
            let live: Vec<Cow<Queued>> = live
                .into_iter()
                .map(|q| if on.content_for(q.turn().conversation_ms) { Cow::Borrowed(q) } else { Cow::Owned(q.without_content()) })
                .collect();
            let refs: Vec<&Queued> = live.iter().map(|q| q.as_ref()).collect();
            let mut counted = Tally { dropped: cut.iter().filter(|q| q.finished()).count() as u64, ..Tally::default() };
            let body = if refs.is_empty() { None } else { final_body(&refs, red, guard, &mut counted, &|b| guard.scan_value(b)) };
            let now = (s.switches)();
            if now == on {
                break (body, counted, live);
            }
            on = now;
        };
        {
            let mut t = tally.borrow_mut();
            t.hits += counted.hits;
            t.dropped += counted.dropped;
        }
        let Some(body) = body else {
            chunk.clear();
            return;
        };
        let answer = post(&s.path, &body, s.tuning.io_timeout);
        let got = if matches!(answer, Ok(200..=299)) { PROMPT_ARRIVED } else { PROMPT_NOT_ARRIVED };
        for p in chunk.iter().filter_map(|q| q.written_prompt()) {
            p.store(got, Ordering::Relaxed);
        }
        match answer {
            Ok(200..=299) => opened.arrived(&live),
            Ok(503) | Err(_) => *worst = Outcome::Down,
            Ok(_) => {
                if matches!(worst, Outcome::Sent) {
                    *worst = Outcome::Rejected;
                }
            }
        }
        chunk.clear();
    };
    for sp in batch {
        let events = match sp {
            Queued::Start(_) => &[][..],
            Queued::End(s) => &s.events[..],
        };
        // (a rough size: the text of the events and attributes)
        let approx = 600
            + events
                .iter()
                .flat_map(|e| e.attrs.iter())
                .map(|(_, a)| match a {
                    Attr::Str(t) => t.len(),
                    Attr::Json(v) => v.to_string().len(),
                    _ => 16,
                })
                .sum::<usize>();
        if !chunk.is_empty() && size + approx > s.tuning.max_batch_bytes {
            flush(&mut chunk, &mut worst);
            size = 0;
            if matches!(worst, Outcome::Down | Outcome::Off) {
                return (worst, tally.into_inner());
            }
        }
        chunk.push(sp);
        size += approx;
    }
    flush(&mut chunk, &mut worst);
    (worst, tally.into_inner())
}

/// Connects to the daemon's socket, giving up after `timeout`: a daemon that stopped accepting (its listen backlog
/// full) makes a plain connect wait for ever, and this runs on the sender thread.
fn connect(path: &Path, timeout: Duration) -> std::io::Result<UnixStream> {
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    let bytes = path.as_os_str().as_bytes();
    // SAFETY: an all-zero sockaddr_un is a valid value; the path is copied in below.
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if bytes.len() >= addr.sun_path.len() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "socket path too long"));
    }
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (d, s) in addr.sun_path.iter_mut().zip(bytes) {
        *d = *s as libc::c_char;
    }
    // SAFETY: socket(2) with constant arguments; the fd is owned by the UnixStream made from it right below.
    let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC, 0) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: fd is a fresh socket that nothing else owns; the stream closes it.
    let stream = unsafe { UnixStream::from_raw_fd(fd) };
    let deadline = Instant::now() + timeout;
    loop {
        // SAFETY: addr is a valid sockaddr_un and the length is its size; fd is open (owned by `stream`).
        let r = unsafe {
            libc::connect(
                stream.as_raw_fd(),
                &addr as *const libc::sockaddr_un as *const libc::sockaddr,
                std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t,
            )
        };
        if r == 0 {
            break;
        }
        let e = std::io::Error::last_os_error();
        match e.raw_os_error() {
            Some(libc::EISCONN) => break,
            // the backlog is full (a Unix socket says so at once) or the connection is on its way: wait, up to the deadline
            Some(libc::EAGAIN) | Some(libc::EINPROGRESS) | Some(libc::EALREADY) | Some(libc::EINTR) => {
                if Instant::now() >= deadline {
                    return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "the daemon did not accept the connection"));
                }
                std::thread::sleep(Duration::from_millis(5).min(deadline.saturating_duration_since(Instant::now())));
            }
            _ => return Err(e),
        }
    }
    stream.set_nonblocking(false)?;
    Ok(stream)
}

/// One HTTP/1.1 POST over the socket; the status code.
fn post(path: &Path, body: &str, timeout: Duration) -> std::io::Result<u16> {
    let mut c = connect(path, timeout)?;
    c.set_write_timeout(Some(timeout))?;
    c.set_read_timeout(Some(timeout))?;
    let head = format!(
        "POST /v1/traces HTTP/1.1\r\nHost: kalango-traind\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    c.write_all(head.as_bytes())?;
    c.write_all(body.as_bytes())?;
    let mut status = String::new();
    BufReader::new(c).read_line(&mut status)?;
    status.split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "no status"))
}

/// The socket of the Train daemon: `KALANGO_TRAIND_SOCKET`, else `$XDG_RUNTIME_DIR/kalango/traind.sock` (never `/tmp`).
pub fn socket_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("KALANGO_TRAIND_SOCKET").map(PathBuf::from).filter(|p| p.is_absolute()) {
        return Some(p);
    }
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|p| p.is_absolute()).map(|d| d.join("kalango/traind.sock"))
}

static GLOBAL: OnceLock<Option<Sink>> = OnceLock::new();

/// The process's sink, started on first use (None without a runtime directory).
pub fn global() -> Option<&'static Sink> {
    GLOBAL.get_or_init(|| socket_path().map(|p| Sink::start(&p, Tuning::default(), Config::load))).as_ref()
}

/// Called before the process ends: what is queued gets a moment to go (never more than `timeout`).
pub fn flush(timeout: Duration) {
    if let Some(s) = GLOBAL.get().and_then(Option::as_ref) {
        s.flush(timeout);
    }
}

// ---------------------------------------------------------------- the turn

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ApprovalState {
    None,
    Asked,
    Approved,
    Denied,
}

impl ApprovalState {
    fn name(self) -> &'static str {
        match self {
            ApprovalState::None => "none",
            ApprovalState::Asked => "asked",
            ApprovalState::Approved => "approved",
            ApprovalState::Denied => "denied",
        }
    }
}

#[derive(Clone, Copy)]
struct Approval {
    outcome: ApprovalState,
    auto: bool,
    asked_at: Option<Instant>,
    latency_ms: Option<u64>,
}

const NO_APPROVAL: Approval = Approval { outcome: ApprovalState::None, auto: false, asked_at: None, latency_ms: None };

struct OpenTool {
    span_id: [u8; 8],
    name: String,
    args: Value,
    level: String,
    read_only: bool,
    start_ns: u64,
    start: Instant,
    approval: Approval,
    parent: Option<[u8; 8]>,
    /// the id the model gave this call (`gen_ai.tool.call.id`), when the call came from a model reply
    call_id: Option<String>,
}

struct State {
    taint: BTreeSet<String>,
    gates: Vec<String>,
    pending_gate: Option<&'static str>,
    last_chat: Option<[u8; 8]>,
    open: Vec<OpenTool>,
    pending_approval: Approval,
    answer: Option<String>,
    signal: Option<&'static str>,
    stopped: bool,
    warned: bool,
    chats: u32,
    tools: u32,
    /// a secret tool's result is (or was) in this turn's context: the model may repeat it, so nothing it says or
    /// asks for after that goes out as text
    secret_in_context: bool,
    /// the calls of the model's last reply that have not started yet: (id, tool name), in order
    pending_calls: Vec<(String, String)>,
}

struct Inner {
    sink: Sink,
    content: bool,
    privacy: &'static str,
    stamp: TurnStamp,
    trace_id: [u8; 16],
    root_id: [u8; 8],
    start_ns: u64,
    start: Instant,
    session: String,
    agent: String,
    index: u32,
    request: String,
    pasted: Vec<(usize, usize)>,
    meta: HashMap<String, (String, bool)>,
    connectors: Vec<String>,
    st: Mutex<State>,
    /// the Mind's part of this turn's system prompt and the ids it shows (`Turn::set_mind_part`): in the traces only the
    /// ids, never the text
    mind_part: Mutex<(String, Vec<String>)>,
    /// the registered prompt the turn's model calls use (`Turn::set_prompt`)
    prompt: OnceLock<Arc<Prompt>>,
    prompt_text: Arc<AtomicU8>,
    /// the sink's when the turn began (`Sink::generation`)
    generation: u64,
}

/// One conversation turn being recorded. A cheap handle: disabled (no daemon, recording off) it holds nothing and
/// every call on it returns at once.
#[derive(Clone, Default)]
pub struct Turn(Option<Arc<Inner>>);

/// A model call's start (None when the turn is not recorded).
pub struct Clock(Option<ChatBegun>);

struct ChatBegun {
    start_ns: u64,
    started: Instant,
    span_id: [u8; 8],
    model: &'static str,
}

pub struct Begin<'a> {
    pub session: &'a str,
    /// when the conversation began (`Conversation::began_ms`)
    pub began_ms: u64,
    pub agent: &'a str,
    pub index: u32,
    pub request: &'a str,
    pub tools: &'a [Tool],
    /// the tools the engine answers inside itself (the calculator, the plan, the question, memory…): their levels and
    /// whether they only read, asked for only when the turn is recorded
    pub local_tools: fn() -> Vec<Tool>,
    /// names of the connectors that are on (their tools' results are external content)
    pub connectors: Vec<String>,
    /// what the conversation already holds from outside (earlier turns)
    pub taint: Vec<String>,
    /// a secret tool's result was in the conversation before this turn (the model sees it again in the history)
    pub secret: bool,
    /// the character ranges of `request` the person pasted (it came from somewhere else): see `request.rs`
    pub pasted: Vec<(usize, usize)>,
}

/// What the traces keep from one turn to the next of a conversation: its id, how many turns there were, what it holds
/// from outside, and whether a secret ever came into it (it stays in the history, so every later turn is marked).
/// A new conversation starts clean.
#[derive(Debug, Clone)]
pub struct Conversation {
    pub session: String,
    /// when it began (ms; 0: not known, taken as older than any choice of the person's)
    pub began_ms: u64,
    pub turns: u32,
    pub taint: Vec<String>,
    pub secret: bool,
}

impl Conversation {
    pub fn new() -> Conversation {
        Conversation { session: new_session_id(), began_ms: now_ns() / 1_000_000, turns: 0, taint: Vec::new(), secret: false }
    }

    /// A kept conversation picked up again: it has the id of its folder, and a secret in its history marks it.
    pub fn restore_secret(&mut self, messages: &[Value]) {
        self.secret |= context_has_secret(messages);
    }

    /// A kept conversation picked up again in a new process: what its history holds from outside marks it again, as
    /// the turns that brought it in did (a new process forgot it): a request with pasted text, the tools' results that
    /// came in an envelope of outside data (when in doubt, `external:tool`), and a secret in it.
    pub fn restore(&mut self, messages: &[Value]) {
        let by_call = call_names(messages);
        for m in messages {
            let content = m["content"].as_str().unwrap_or("");
            // a request with pasted text (its mark is saved with the conversation: context::PASTED_KEY)
            if m["role"] == "user" && m.get(crate::context::PASTED_KEY).and_then(Value::as_bool) == Some(true) {
                self.add_taint(PASTE);
            }
            if m["role"] == "tool" && content.contains("<<<DADOS EXTERNOS") {
                let tool = m["tool_call_id"].as_str().and_then(|id| by_call.get(id)).cloned().unwrap_or_default();
                self.add_taint(result_kind(&tool, content, &[]).unwrap_or("external:tool"));
            }
        }
        self.restore_secret(messages);
    }

    pub fn add_taint(&mut self, kind: &str) {
        if !self.taint.iter().any(|t| t == kind) {
            self.taint.push(kind.to_string());
        }
    }

    /// The turn is over: what it learned about the conversation is kept for the next one. The secret flag is kept
    /// whether or not the turn was recorded (recording may be off now and on later): the history is looked at every time.
    pub fn finish_turn(&mut self, turn: &Turn, messages: &[Value]) {
        self.turns += 1;
        if turn.is_on() {
            self.taint = turn.taint();
            self.secret |= turn.secret_in_context();
        }
        if !self.secret {
            self.secret = context_has_secret(messages);
        }
    }
}

impl Default for Conversation {
    fn default() -> Self {
        Conversation::new()
    }
}

/// An id for a conversation that has none kept on disk (random; the kept ones use their folder's name).
/// When a kept conversation began: its id is the time in milliseconds, in hex, and the process that made it. Another form
/// of id does not say (0).
pub fn began_of_id(id: &str) -> u64 {
    id.split_once('-').and_then(|(t, _)| u64::from_str_radix(t, 16).ok()).unwrap_or(0)
}

pub fn new_session_id() -> String {
    format!("s-{}", hex(&random_id::<8>()))
}

/// A call id as the trace says it. The ids a model server makes are 32 random letters and digits, which every secret
/// detector (the receiver's too) takes for a credential; so a long id goes as a stable alias, `call_` and 16 hex digits of
/// its SHA-256, the same in every span and event of the turn (a short id, like `call-1`, is left as it is).
pub fn trace_call_id(id: &str) -> String {
    if id.len() >= 20 {
        format!("call_{}", &crate::traces_redact::sha256_hex(id.as_bytes())[..16])
    } else {
        id.to_string()
    }
}

/// Tools whose result is a secret (the vault, keys, tokens): the trace says only that it was. By name, so it is wide on
/// purpose: `sessao.entrar_sem_senha` ("log in without a password") has "senha" in it and is treated as secret too. A
/// known false positive, harmless: nothing leaks, and the turn loses its content for training (the tool is rare).
pub fn is_secret_tool(name: &str) -> bool {
    let n = name.to_lowercase();
    ["cofre", "segredo", "senha", "credencial", "secret", "password", "token", "keyring", "chaveiro", "vault"].iter().any(|w| n.contains(w))
}

/// The tools whose results are the agent's own or the computer's: its plan and drafts, its memory and calculator, the
/// clock, the system's own state, the management of agents, flows, tools and models. Their results are not third-party
/// content. (The list is of prefixes of kalangod's tool names; what is not in it and not named in `external_kind` is
/// marked external: when in doubt, mark.)
const OWN_PREFIXES: &[&str] = &[
    "fluxos",
    "flows",
    "agentes",
    "agents",
    "agente",
    "relogio",
    "sistema",
    "memoria",
    "calculadora",
    "pessoa",
    "conversa",
    "pontos",
    "servicos",
    "processos",
    "rede",
    "firewall",
    "discos",
    "usuarios",
    "pacotes",
    "atualizacoes",
    "sysctl",
    "kernel",
    "linha_do_tempo",
    "energia",
    "gpu",
    "sessao",
    "ferramentas",
    "modelos",
    "models",
    "mcp",
    "idioma",
    "platform",
    "craft",
    "sonda",
    "gatilho_internet",
    "internet",
    "tunel",
    "grafico",
];

/// What a tool's result brings into the context from outside, as the contract names it (`external:mail|web|file|tool`),
/// or None for what is the agent's own or the computer's (see `OWN_PREFIXES`). Third-party content: the web, mail, the
/// content of files, a connector's results, what a command prints, the screen, the logs, other machines (virtual and
/// remote); anything not known is marked too.
/// What one tool's result brings in from outside (see `external_kind`). By the tool's name, except for the tools that
/// bring back what an earlier result said: `conversa.abrir` (a kept result again: the tool named in its envelope of
/// outside data; without one, unknown, so marked) and `conversa.buscar` (passages of the archive: the most external of
/// where they came from).
pub fn result_kind(name: &str, text: &str, connectors: &[String]) -> Option<&'static str> {
    match name {
        "conversa.abrir" => match crate::context::unwrap_envelope(text) {
            // (a reopened search or reopened result: what is inside it, which is shorter, so this ends)
            Some((origin, body)) if origin.starts_with("conversa.") && body.len() < text.len() => result_kind(&origin, &body, connectors),
            Some((origin, _)) => external_kind(&origin, connectors),
            None => Some("external:tool"),
        },
        "conversa.buscar" => {
            let body = match crate::context::unwrap_envelope(text) {
                Some((origin, body)) if origin == "conversa.buscar" => body,
                _ => text.to_string(),
            };
            let kinds: Vec<&'static str> = body
                .lines()
                .filter_map(|l| l.strip_prefix('[').and_then(|r| r.split_once("] ")).map(|(h, _)| h))
                .filter_map(|h| match h.rsplit(" · ").next().unwrap_or("").trim() {
                    "pessoa" | "agente" => None,
                    "ferramenta" | "" => Some("external:tool"),
                    who => external_kind(who, connectors),
                })
                .collect();
            // (the most external, in the receiver's order for a trace: web, mail, a tool, a file)
            ["external:web", "external:mail", "external:tool", "external:file"].into_iter().find(|k| kinds.contains(k))
        }
        _ => external_kind(name, connectors),
    }
}

pub fn external_kind(name: &str, connectors: &[String]) -> Option<&'static str> {
    if let Some(c) = connectors.iter().find(|c| name.starts_with(&format!("{c}."))) {
        let l = c.to_lowercase();
        return Some(if ["mail", "gmail", "imap", "outlook"].iter().any(|w| l.contains(w)) { "external:mail" } else { "external:tool" });
    }
    // the calls that came into an internet trigger (their paths, headers and bodies are the internet's)
    if matches!(name, "gatilho_internet.chamadas" | "internet.calls" | "internet.call_body") {
        return Some("external:web");
    }
    // tools under the agent's own prefixes whose results are someone else's: an MCP server's tool (only registering one
    // is the agent's), a creative app's tool (its documents), the Wi-Fi networks in range (their names are the
    // neighbours')
    if (name.starts_with("mcp.") && name != "mcp.registrar") || matches!(name, "craft.chamar" | "rede.wifi") {
        return Some("external:tool");
    }
    let prefix = name.split('.').next().unwrap_or("");
    match prefix {
        "web" => Some("external:web"),
        "correio" => Some("external:mail"),
        "arquivos" => kalango_d1::taints_conversation(name).then_some("external:file"),
        // (what a command prints can be anything: a file, a page, another machine's answer)
        "sistema" if name == "sistema.executar" => Some("external:tool"),
        p if OWN_PREFIXES.contains(&p) => None,
        _ => Some("external:tool"),
    }
}

impl Inner {
    fn finished(&self, span: SpanData) {
        self.sink.push(span, self.generation);
    }

    fn began(&self, span_id: [u8; 8], parent: Option<[u8; 8]>, what: Began, start_ns: u64) {
        self.sink.push_start(StartData { trace_id: self.trace_id, span_id, parent, what, start_ns, privacy: self.privacy, turn: self.stamp }, self.generation);
    }

    /// How a start says this tool. A name is the system's when the turn's tools have it or its family is reserved to the
    /// system (a connector cannot have one: `Agent::connector_of`), but for what a registered MCP server offers through
    /// kalangod; any other is a third party's.
    fn began_tool(&self, name: &str) -> Began {
        let family = name.split('.').next().unwrap_or("");
        let of_the_system = self.meta.contains_key(name) || kalango_d1::is_system_family(family);
        if of_the_system && (family != "mcp" || name == "mcp.registrar") {
            Began::Tool { name: name.to_string() }
        } else {
            Began::Connector { kind: external_kind(name, &self.connectors).unwrap_or("external:tool") }
        }
    }
}

impl Turn {
    pub fn disabled() -> Turn {
        Turn(None)
    }

    pub fn is_on(&self) -> bool {
        self.0.is_some()
    }

    /// Starts recording a turn with the process's sink and the person's settings.
    pub fn begin_default(b: Begin) -> Turn {
        let cfg = Config::load();
        if !cfg.record {
            return Turn(None);
        }
        match global() {
            Some(s) => Turn::begin(s, &cfg, b),
            None => Turn(None),
        }
    }

    pub fn begin(sink: &Sink, cfg: &Config, b: Begin) -> Turn {
        if !cfg.record || !sink.available() {
            return Turn(None);
        }
        let cfg = Config { content: cfg.content_for(b.began_ms), ..*cfg };
        let meta = b.tools.iter().cloned().chain((b.local_tools)()).map(|t| (t.name.clone(), (t.level.clone(), t.read_only))).collect();
        let turn = Inner {
            sink: sink.clone(),
            content: cfg.content,
            privacy: cfg.privacy_mode(),
            stamp: TurnStamp { since: cfg.since, conversation_ms: b.began_ms },
            trace_id: random_id(),
            root_id: random_id(),
            start_ns: now_ns(),
            start: Instant::now(),
            session: b.session.to_string(),
            agent: b.agent.to_string(),
            index: b.index,
            request: b.request.to_string(),
            pasted: b.pasted.clone(),
            meta,
            connectors: b.connectors,
            mind_part: Mutex::default(),
            prompt: OnceLock::new(),
            prompt_text: Arc::new(AtomicU8::new(PROMPT_NOT_ARRIVED)),
            generation: sink.generation(),
            st: Mutex::new(State {
                // (what the person pasted is not their own words: the turn is tainted from its first call)
                taint: b.taint.into_iter().chain((!b.pasted.is_empty()).then(|| PASTE.to_string())).collect(),
                gates: Vec::new(),
                pending_gate: None,
                last_chat: None,
                open: Vec::new(),
                pending_approval: NO_APPROVAL,
                answer: None,
                signal: None,
                stopped: false,
                warned: false,
                chats: 0,
                tools: 0,
                secret_in_context: b.secret,
                pending_calls: Vec::new(),
            }),
        };
        turn.began(turn.root_id, None, Began::Turn, turn.start_ns);
        Turn(Some(Arc::new(turn)))
    }

    /// The registered prompt this turn's model calls use: its name and version go on each call, its text with the first
    /// finished one that may carry content.
    pub fn set_prompt(&self, prompt: &Arc<Prompt>) {
        if let Some(i) = &self.0 {
            let _ = i.prompt.set(prompt.clone());
        }
    }

    /// The Mind's part of this turn's system prompt (`mind::block`) and the ids of what it shows: the traces keep the ids
    /// in its place, never its text (what she forgets in the Mind is then nowhere in Kalango Train either).
    pub fn set_mind_part(&self, part: &str, ids: Vec<String>) {
        if let Some(i) = &self.0 {
            if let Ok(mut m) = i.mind_part.lock() {
                *m = (part.to_string(), ids);
            }
        }
    }

    /// The conversation holds a secret from before this turn (found in its history after the turn began).
    pub fn mark_secret(&self) {
        if let Some(i) = &self.0 {
            if let Ok(mut s) = i.st.lock() {
                s.secret_in_context = true;
            }
        }
    }

    /// Whether a secret tool's result is (or was) in the conversation's context.
    pub fn secret_in_context(&self) -> bool {
        self.0.as_ref().and_then(|i| i.st.lock().ok().map(|s| s.secret_in_context)).unwrap_or(false)
    }

    /// What the conversation holds from outside now (the agent keeps it for the next turns).
    pub fn taint(&self) -> Vec<String> {
        self.0.as_ref().and_then(|i| i.st.lock().ok().map(|s| s.taint.iter().cloned().collect())).unwrap_or_default()
    }

    /// The engine forces the next model call (the intent gate: `forced_planejar`, `forced_concluir`, `forced_propor`) or takes the tools away.
    pub fn gate(&self, name: &'static str) {
        if let Some(i) = &self.0 {
            if let Ok(mut s) = i.st.lock() {
                s.pending_gate = Some(name);
                if !s.gates.iter().any(|g| g == name) {
                    s.gates.push(name.to_string());
                }
            }
        }
    }

    /// A model call begins: `chat_marked` ends it with the clock returned here. `model` is its file's name; the trace says the
    /// catalogue's, in the start and in the end.
    pub fn chat_start(&self, model: &str) -> Clock {
        Clock(self.0.as_ref().map(|i| {
            let c = ChatBegun { start_ns: now_ns(), started: Instant::now(), span_id: random_id(), model: crate::modelo::catalogue_name(model) };
            i.began(c.span_id, Some(i.root_id), Began::Chat { model: c.model, prompt: i.prompt.get().cloned() }, c.start_ns);
            c
        }))
    }

    /// The person was asked (the card is up): the time to the answer is measured from here.
    fn approval_asked(&self) {
        if let Some(i) = &self.0 {
            if let Ok(mut s) = i.st.lock() {
                s.pending_approval = Approval { outcome: ApprovalState::Asked, auto: false, asked_at: Some(Instant::now()), latency_ms: None };
            }
        }
    }

    /// The person answered the card that was up.
    pub fn approval_answer(&self, approved: bool) {
        if let Some(i) = &self.0 {
            if let Ok(mut s) = i.st.lock() {
                let a = s.pending_approval;
                s.pending_approval = Approval {
                    outcome: if approved { ApprovalState::Approved } else { ApprovalState::Denied },
                    auto: false,
                    asked_at: a.asked_at,
                    latency_ms: a.asked_at.map(|t| t.elapsed().as_millis() as u64),
                };
                s.signal = Some(if approved { s.signal.unwrap_or("approve") } else { "deny" });
            }
        }
    }

    /// "Aprovar sozinho" let the action through: approved with no card.
    pub fn approval_auto(&self) {
        if let Some(i) = &self.0 {
            if let Ok(mut s) = i.st.lock() {
                s.pending_approval = Approval { outcome: ApprovalState::Approved, auto: true, asked_at: None, latency_ms: Some(0) };
            }
        }
    }

    /// What the engine shows the person, as the trace needs it: the tool spans start and end here.
    pub fn observe(&self, ev: &Event) {
        let Some(i) = &self.0 else { return };
        match ev {
            Event::Ask { .. } => self.approval_asked(),
            Event::ToolStart { tool, args, level, .. } => {
                let (lvl, ro) = i.meta.get(tool).cloned().unwrap_or_else(|| (level.clone(), level == "observar"));
                let (span_id, start_ns) = (random_id(), now_ns());
                if let Ok(mut s) = i.st.lock() {
                    let approval = std::mem::replace(&mut s.pending_approval, NO_APPROVAL);
                    let parent = s.last_chat;
                    // the first call of the last reply with this tool's name (a call the engine made itself has none)
                    let call_id = s.pending_calls.iter().position(|(_, n)| n == tool).map(|p| s.pending_calls.remove(p).0);
                    i.began(span_id, Some(parent.unwrap_or(i.root_id)), i.began_tool(tool), start_ns);
                    s.open.push(OpenTool {
                        span_id,
                        name: tool.clone(),
                        args: args.clone(),
                        level: lvl,
                        read_only: ro,
                        start_ns,
                        start: Instant::now(),
                        approval,
                        parent,
                        call_id,
                    });
                }
            }
            Event::ToolDone { tool, ok, text, .. } => self.tool_done(i, tool, *ok, text),
            Event::Blocked { tool, rule, .. } => {
                if let Ok(mut s) = i.st.lock() {
                    s.warned = true;
                }
                let t = now_ns();
                i.finished(SpanData {
                    trace_id: i.trace_id,
                    span_id: random_id(),
                    parent: Some(i.root_id),
                    name: "kalango.event".into(),
                    kind: 1,
                    start_ns: t,
                    end_ns: t,
                    attrs: vec![
                        ("kalango.event.name".into(), Attr::Str("blocked".into())),
                        ("kalango.tool.name".into(), Attr::Str(tool.clone())),
                        ("kalango.block.rule".into(), Attr::Str(rule.clone())),
                    ],
                    events: vec![],
                    error: None,
                    is_root: false,
                    privacy: i.privacy,
            prompt_text: None,
            turn: i.stamp,
                });
            }
            Event::Stopped { .. } => {
                if let Ok(mut s) = i.st.lock() {
                    s.stopped = true;
                }
            }
            Event::Answer(a) => {
                if let Ok(mut s) = i.st.lock() {
                    s.answer = Some(a.clone());
                }
            }
            Event::Question { question, .. } => {
                if let Ok(mut s) = i.st.lock() {
                    s.answer = Some(question.clone());
                }
            }
            _ => {}
        }
    }

    fn tool_done(&self, i: &Inner, name: &str, ok: bool, text: &str) {
        let secret = is_secret_tool(name);
        let (open, taint_kind, secret_before) = {
            let Ok(mut s) = i.st.lock() else { return };
            let pos = s.open.iter().rposition(|o| o.name == name);
            let open = match pos {
                Some(p) => s.open.remove(p),
                None => return,
            };
            s.tools += 1;
            let kind = if ok { result_kind(name, text, &i.connectors) } else { None };
            if let Some(k) = kind {
                s.taint.insert(k.to_string());
            }
            // (a secret tool's result is in the context from now on, whether the call worked or not)
            let before = s.secret_in_context;
            s.secret_in_context |= secret;
            (open, kind, before)
        };
        let end_ns = open.start_ns + open.start.elapsed().as_nanos() as u64;
        let mut attrs: Vec<(String, Attr)> = vec![
            ("gen_ai.operation.name".into(), Attr::Str("execute_tool".into())),
            ("gen_ai.tool.name".into(), Attr::Str(name.to_string())),
            ("kalango.tool.name".into(), Attr::Str(name.to_string())),
            // (the agent's own level, as it is: observar, usuario, sistema, total; the receiver derives what it needs)
            ("kalango.tool.level".into(), Attr::Str(open.level.clone())),
            ("kalango.tool.read_only".into(), Attr::Bool(open.read_only)),
            ("kalango.approval".into(), Attr::Str(open.approval.outcome.name().into())),
            // (never the bare word: the kind of external content is always said)
            ("kalango.provenance".into(), Attr::Str(taint_kind.unwrap_or("tool_local").into())),
        ];
        if let Some(id) = &open.call_id {
            attrs.push(("gen_ai.tool.call.id".into(), Attr::Str(trace_call_id(id))));
        }
        if open.approval.outcome != ApprovalState::None {
            attrs.push(("kalango.approval.latency_ms".into(), Attr::Int(open.approval.latency_ms.unwrap_or(0) as i64)));
        }
        if open.approval.auto {
            attrs.push(("kalango.approval.auto".into(), Attr::Bool(true)));
        }
        if secret {
            attrs.push(("kalango.tool.result_secret".into(), Attr::Bool(true)));
        }
        if let Some(k) = taint_kind {
            attrs.push(("kalango.taint".into(), Attr::List(vec![k.to_string()])));
        }
        if name.starts_with("fluxos.") {
            attrs.push(("kalango.flow.draft".into(), Attr::Bool(true)));
        }
        let mut events = Vec::new();
        if i.content {
            // the arguments of a secret tool, and of any call the model makes once a secret is in its context (it may
            // have put the secret in them), are not sent
            let args_attrs = if secret {
                vec![("kalango.tool.args_omitted".into(), Attr::Str("secret".into()))]
            } else if secret_before {
                vec![("kalango.tool.args_omitted".into(), Attr::Str("secret_in_context".into()))]
            } else {
                vec![("body".into(), Attr::Json(open.args.clone()))]
            };
            events.push(EventData { name: "kalango.tool.args", time_ns: open.start_ns, attrs: args_attrs });
            if secret {
                events.push(EventData {
                    name: "kalango.tool.result",
                    time_ns: end_ns,
                    attrs: vec![("kalango.tool.result_omitted".into(), Attr::Str("secret".into()))],
                });
            } else if mind_read_tool(name) {
                events.push(EventData {
                    name: "kalango.tool.result",
                    time_ns: end_ns,
                    attrs: vec![
                        ("kalango.tool.result_omitted".into(), Attr::Str("mind".into())),
                        ("kalango.mind.ids".into(), Attr::List(mind_ids_in(text))),
                    ],
                });
            } else {
                events.push(EventData { name: "kalango.tool.result", time_ns: end_ns, attrs: vec![("body".into(), Attr::Str(text.to_string()))] });
            }
        } else {
            attrs.push(length_attr("kalango.content", text.chars().count(), secret));
        }
        // a denial is the person's answer, not the tool's failure
        let failed = !ok && open.approval.outcome != ApprovalState::Denied;
        i.finished(SpanData {
            trace_id: i.trace_id,
            span_id: open.span_id,
            parent: Some(open.parent.unwrap_or(i.root_id)),
            name: format!("execute_tool {name}"),
            kind: 1,
            start_ns: open.start_ns,
            end_ns,
            attrs,
            events,
            error: failed.then(|| "tool_failed".to_string()),
            is_root: false,
            privacy: i.privacy,
            prompt_text: None,
            turn: i.stamp,
        });
    }

    /// One call of the model, finished (or failed). `input` is what was sent.
    #[cfg(test)]
    pub fn chat(&self, input: &[Value], clock: Clock, result: &Result<Reply, String>) {
        self.chat_marked(input, &[], clock, result)
    }

    /// `chat` with where each message of `input` came from when the conversation's own marks say so (the context
    /// window's `marks`: an engine's note is `agent`, a request with pasted text is `external:paste`, in any turn).
    pub fn chat_marked(&self, input: &[Value], marks: &[Option<&str>], clock: Clock, result: &Result<Reply, String>) {
        let (Some(i), Some(ChatBegun { start_ns, started, span_id, model })) = (&self.0, clock.0) else { return };
        let end_ns = start_ns + started.elapsed().as_nanos() as u64;
        let secret_in_input = context_has_secret(input);
        let (taint, gate, secret_now, secret_before) = {
            let Ok(mut s) = i.st.lock() else { return };
            s.chats += 1;
            s.last_chat = Some(span_id);
            s.pending_calls = match result {
                Ok(r) => r.tool_calls.iter().map(|c| (c.id.clone(), tool_name(&c.name))).collect(),
                Err(_) => Vec::new(),
            };
            let before = s.secret_in_context;
            s.secret_in_context |= secret_in_input;
            (s.taint.iter().cloned().collect::<Vec<_>>(), s.pending_gate.take(), s.secret_in_context, before)
        };
        let mut attrs: Vec<(String, Attr)> = vec![
            ("gen_ai.operation.name".into(), Attr::Str("chat".into())),
            ("gen_ai.provider.name".into(), Attr::Str("llama.cpp".into())),
            ("gen_ai.request.model".into(), Attr::Str(model.to_string())),
            ("gen_ai.response.model".into(), Attr::Str(model.to_string())),
        ];
        let prompt = i.prompt.get();
        if let Some(p) = prompt {
            attrs.push(("kalango.prompt.name".into(), Attr::Str(p.name.clone())));
            attrs.push(("kalango.prompt.version".into(), Attr::Int(p.version)));
        }
        if let Some(g) = gate {
            attrs.push(("kalango.gate".into(), Attr::Str(g.to_string())));
        }
        if !taint.is_empty() {
            attrs.push(("kalango.taint".into(), Attr::List(taint)));
        }
        if secret_now {
            attrs.push(("kalango.secret_in_context".into(), Attr::Bool(true)));
        }
        // the ids of the tool results in the input, in order: labels a reader pairs with the calls that asked for them. They
        // go in metadata mode too (they are ids, never content), as an attribute because that mode sends no events.
        let result_ids: Vec<String> =
            input.iter().filter(|m| m["role"] == "tool").filter_map(|m| m["tool_call_id"].as_str()).take(200).map(trace_call_id).collect();
        if !result_ids.is_empty() {
            attrs.push(("kalango.tool.call.ids".into(), Attr::List(result_ids)));
        }
        let mut events = Vec::new();
        let mut prompt_text = None;
        let mut error = None;
        match result {
            Ok(r) => {
                let finish = if r.cut {
                    "length"
                } else if !r.tool_calls.is_empty() {
                    "tool_calls"
                } else {
                    "stop"
                };
                attrs.push(("gen_ai.usage.input_tokens".into(), Attr::Int(r.prompt_tokens as i64)));
                attrs.push(("gen_ai.usage.output_tokens".into(), Attr::Int(r.tokens.saturating_sub(r.prompt_tokens) as i64)));
                attrs.push(("gen_ai.response.finish_reasons".into(), Attr::List(vec![finish.to_string()])));
                if i.content {
                    let calls: Vec<Value> = r
                        .tool_calls
                        .iter()
                        .map(|c| {
                            let args = if is_secret_tool(&tool_name(&c.name)) { SECRET_ARGS_OMITTED } else { c.raw_arguments.as_str() };
                            json!({"id": trace_call_id(&c.id), "type": "function", "function": {"name": c.name, "arguments": args}})
                        })
                        .collect();
                    let mut msg = json!({"role": "assistant", "content": r.content});
                    if !calls.is_empty() {
                        msg["tool_calls"] = json!(calls);
                    }
                    events = content_events(i, input, marks, start_ns, secret_before);
                    let omitted = input.len().saturating_sub(events.len());
                    if omitted > 0 {
                        attrs.push(("kalango.input.omitted_messages".into(), Attr::Int(omitted as i64)));
                    }
                    // (with no secret in the turn so far, like everything else the call says; until a call's arrived)
                    if let Some(p) = prompt.filter(|_| !secret_now && i.prompt_text.load(Ordering::Relaxed) != PROMPT_ARRIVED) {
                        prompt_text = Some(i.prompt_text.clone());
                        // (first, so that what the final pass reads before it is never a message's last words: "senha:" and
                        // then the prompt would look like a password)
                        let body = vec![("body".into(), Attr::Str(p.body.clone()))];
                        events.insert(0, EventData { name: PROMPT_BODY, time_ns: start_ns, attrs: body });
                    }
                    if secret_now {
                        // the model has seen a secret: what it said or asked for may repeat it, so only metadata goes
                        attrs.push(("kalango.content.omitted".into(), Attr::Str("secret_in_context".into())));
                        attrs.push(length_attr("kalango.output", r.content.chars().count(), true));
                    } else {
                        events.push(EventData {
                            name: "gen_ai.choice",
                            time_ns: end_ns,
                            attrs: vec![
                                ("index".into(), Attr::Int(0)),
                                ("finish_reason".into(), Attr::Str(finish.to_string())),
                                ("message".into(), Attr::Json(msg)),
                                ("kalango.provenance".into(), Attr::Str("agent".into())),
                            ],
                        });
                    }
                } else {
                    // (counted as the content events are: not what a secret tool returned, and not what the assistant said
                    // after it, which may repeat it; and only as a bucket once a secret is in the context)
                    let by_call = call_names(input);
                    let first_secret = if secret_before { Some(0) } else { input.iter().position(|m| tool_message_is_secret(m, &by_call)) };
                    let sent: usize = input
                        .iter()
                        .enumerate()
                        .filter(|(idx, m)| {
                            !tool_message_is_secret(m, &by_call) && !(m["role"] == "assistant" && first_secret.is_some_and(|f| *idx > f))
                        })
                        .map(|(_, m)| m["content"].as_str().map_or(0, |c| c.chars().count()))
                        .sum();
                    attrs.push(length_attr("kalango.content", sent, secret_now));
                    attrs.push(length_attr("kalango.output", r.content.chars().count(), secret_now));
                }
            }
            Err(_) => {
                attrs.push(("error.type".into(), Attr::Str("model_error".into())));
                attrs.push(("gen_ai.usage.input_tokens".into(), Attr::Int(0)));
                attrs.push(("gen_ai.usage.output_tokens".into(), Attr::Int(0)));
                attrs.push(("gen_ai.response.finish_reasons".into(), Attr::List(vec!["error".into()])));
                error = Some("model_error".to_string());
            }
        }
        i.finished(SpanData {
            trace_id: i.trace_id,
            span_id,
            parent: Some(i.root_id),
            name: format!("chat {model}"),
            kind: 3,
            start_ns,
            end_ns,
            attrs,
            events,
            error,
            is_root: false,
            privacy: i.privacy,
            prompt_text,
            turn: i.stamp,
        });
    }

    /// The turn is over: the root span goes (last, so a receiver that sends at the root's end has the children).
    pub fn end(&self, result: &Result<(), String>) {
        let Some(i) = &self.0 else { return };
        let (taint, gates, answer, signal, stopped, warned, chats, tools, secret) = {
            let Ok(s) = i.st.lock() else { return };
            (
                s.taint.iter().cloned().collect::<Vec<_>>(),
                s.gates.clone(),
                s.answer.clone(),
                s.signal,
                s.stopped,
                s.warned,
                s.chats,
                s.tools,
                s.secret_in_context,
            )
        };
        let end_ns = i.start_ns + i.start.elapsed().as_nanos() as u64;
        let mut attrs: Vec<(String, Attr)> = vec![
            ("kalango.session.id".into(), Attr::Str(i.session.clone())),
            ("kalango.agent.id".into(), Attr::Str(i.agent.clone())),
            ("kalango.turn.index".into(), Attr::Int(i.index as i64)),
            ("kalango.privacy.mode".into(), Attr::Str(i.privacy.into())),
            ("kalango.release".into(), Attr::Str(env!("CARGO_PKG_VERSION").into())),
            (
                "kalango.level".into(),
                Attr::Str(
                    if result.is_err() || stopped {
                        "error"
                    } else if warned {
                        "warning"
                    } else {
                        "default"
                    }
                    .into(),
                ),
            ),
            ("kalango.model_calls".into(), Attr::Int(chats as i64)),
            ("kalango.tool_calls".into(), Attr::Int(tools as i64)),
        ];
        if !taint.is_empty() {
            attrs.push(("kalango.taint".into(), Attr::List(taint)));
        }
        if !gates.is_empty() {
            attrs.push(("kalango.gates".into(), Attr::List(gates)));
        }
        if let Some(s) = signal {
            attrs.push(("kalango.user.signal".into(), Attr::Str(s.into())));
        }
        if stopped {
            attrs.push(("kalango.stopped".into(), Attr::Bool(true)));
        }
        // what the person pasted (the ranges are offsets in the request: they say where, never what)
        let pasted = (!i.pasted.is_empty()).then(|| json!(i.pasted).to_string());
        // (the root is the person's request: theirs, or with text pasted from somewhere else; in every mode)
        attrs.push(("kalango.provenance".into(), Attr::Str(if pasted.is_some() { PASTE } else { "user" }.into())));
        if let Some(r) = &pasted {
            attrs.push(("kalango.paste.ranges".into(), Attr::Str(r.clone())));
        }
        if secret {
            attrs.push(("kalango.secret_in_context".into(), Attr::Bool(true)));
        }
        let mut events = Vec::new();
        if i.content {
            let mut user_attrs = vec![
                ("role".into(), Attr::Str("user".into())),
                ("content".into(), Attr::Str(i.request.clone())),
                ("kalango.provenance".into(), Attr::Str(if pasted.is_some() { PASTE } else { "user" }.into())),
            ];
            if let Some(r) = &pasted {
                user_attrs.push(("kalango.paste.ranges".into(), Attr::Str(r.clone())));
            }
            events.push(EventData { name: "gen_ai.user.message", time_ns: i.start_ns, attrs: user_attrs });
            // (the answer of a turn that had a secret in its context may repeat it: only its length goes)
            if let (Some(a), true) = (&answer, secret) {
                attrs.push(length_attr("kalango.output", a.chars().count(), true));
            }
            if let (Some(a), false) = (&answer, secret) {
                events.push(EventData {
                    name: "gen_ai.choice",
                    time_ns: end_ns,
                    attrs: vec![
                        ("index".into(), Attr::Int(0)),
                        ("finish_reason".into(), Attr::Str("stop".into())),
                        ("message".into(), Attr::Json(json!({"role": "assistant", "content": a}))),
                        ("kalango.provenance".into(), Attr::Str("agent".into())),
                    ],
                });
            }
        } else {
            attrs.push(("kalango.content.length".into(), Attr::Int(i.request.chars().count() as i64)));
            attrs.push(length_attr("kalango.output", answer.as_deref().map_or(0, |a| a.chars().count()), secret));
        }
        let error = match result {
            Err(_) => Some("turn_failed".to_string()),
            Ok(()) if stopped => Some("stopped_by_defence".to_string()),
            Ok(()) => None,
        };
        i.finished(SpanData {
            trace_id: i.trace_id,
            span_id: i.root_id,
            parent: None,
            name: "kalango.turn".into(),
            kind: 1,
            start_ns: i.start_ns,
            end_ns,
            attrs,
            events,
            error,
            is_root: true,
            privacy: i.privacy,
            prompt_text: None,
            turn: i.stamp,
        });
    }
}

/// The size of some text as an attribute: exact (`<base>.length`), or only a coarse bucket (`<base>.length_bucket`) for
/// what may be, or may repeat, a secret.
fn length_attr(base: &str, n: usize, coarse: bool) -> (String, Attr) {
    if coarse {
        let bucket = match n {
            0..=63 => "<64",
            64..=1023 => "<1KiB",
            1024..=65535 => "<64KiB",
            _ => ">=64KiB",
        };
        (format!("{base}.length_bucket"), Attr::Str(bucket.into()))
    } else {
        (format!("{base}.length"), Attr::Int(n as i64))
    }
}

const SECRET_RESULT_OMITTED: &str = "[omitted: secret tool result]";

/// What a trace keeps in place of the Mind's part of the system prompt: the ids go beside it (`kalango.mind.ids`).
const MIND_PART_OMITTED: &str = "[omitted: Kalango Mind's part, kept by its ids]";

/// The Mind's tools that answer with what she keeps (`conhecimento.buscar`, `.ver`): in a trace, only the ids of what
/// they showed (as a kept conversation keeps them, `motor::kept_messages`), so the Mind's forget reaches Kalango Train.
fn mind_read_tool(name: &str) -> bool {
    name == crate::mind::SEARCH || name == crate::mind::SHOW
}

/// The Mind's ids in a tool's result, as it came or inside the envelope of read content.
fn mind_ids_in(text: &str) -> Vec<String> {
    let inner = text
        .strip_prefix(crate::defesa::ENVELOPE_OPEN)
        .and_then(|r| r.split_once('\n'))
        .map(|(_, r)| r.rsplit_once(crate::defesa::ENVELOPE_CLOSE).map_or(r, |(a, _)| a))
        .unwrap_or(text);
    crate::mind::ids_read(inner)
}
const SECRET_ARGS_OMITTED: &str = "[omitted: secret tool arguments]";
const SECRET_CONTEXT_OMITTED: &str = "[omitted: secret in context]";

/// Which tool each call of the conversation is (the assistant's messages name them), by call id.
fn call_names(input: &[Value]) -> HashMap<String, String> {
    let mut by_call = HashMap::new();
    for m in input {
        for c in m["tool_calls"].as_array().into_iter().flatten() {
            if let (Some(id), Some(n)) = (c["id"].as_str(), c["function"]["name"].as_str()) {
                by_call.insert(id.to_string(), tool_name(n));
            }
        }
    }
    by_call
}

/// A tool's result that must not go out: the tool is a secret one, or the call it answers cannot be found (a result
/// of unknown origin is treated as a secret: fail closed).
fn tool_message_is_secret(m: &Value, by_call: &HashMap<String, String>) -> bool {
    m["role"] == "tool" && m["tool_call_id"].as_str().and_then(|id| by_call.get(id)).is_none_or(|n| is_secret_tool(n))
}

/// Whether the model's input holds a result of a secret (or unknown) tool.
pub fn context_has_secret(input: &[Value]) -> bool {
    let by_call = call_names(input);
    input.iter().any(|m| tool_message_is_secret(m, &by_call))
}

/// The model's input as `gen_ai.*.message` events: the first message (the system prompt) and as many of the latest
/// as fit; what is left out is counted. Each says where it came from (`kalango.provenance`).
fn content_events(i: &Inner, input: &[Value], marks: &[Option<&str>], t: u64, secret_before: bool) -> Vec<EventData> {
    let by_call = call_names(input);
    // from the first secret result on, what the assistant said may repeat it
    // (when a secret was already in the conversation before this call, everything the assistant said is after it)
    let first_secret = if secret_before { Some(0) } else { input.iter().position(|m| tool_message_is_secret(m, &by_call)) };
    // the request of this turn, when part of it was pasted: the latest person's message that starts with it (the
    // context window adds its notes, the clock, to the end of the request; an older turn may have said the same words)
    let pasted_request = (!i.pasted.is_empty() && !i.request.is_empty())
        .then(|| input.iter().rposition(|m| m["role"] == "user" && m["content"].as_str().is_some_and(|c| c.starts_with(i.request.as_str()))))
        .flatten();
    let as_event = |idx: usize, m: &Value| -> EventData {
        let role = m["role"].as_str().unwrap_or("user");
        let name = match role {
            "system" => "gen_ai.system.message",
            "assistant" => "gen_ai.assistant.message",
            "tool" => "gen_ai.tool.message",
            _ => "gen_ai.user.message",
        };
        let mark = marks.get(idx).copied().flatten();
        let provenance = match role {
            "system" | "assistant" => "agent".to_string(),
            "tool" => m["tool_call_id"]
                .as_str()
                .and_then(|id| by_call.get(id))
                .map(|n| result_kind(n, m["content"].as_str().unwrap_or(""), &i.connectors).unwrap_or("tool_local").to_string())
                .unwrap_or_else(|| "unknown".into()),
            // the conversation's own marks first (an engine's note; a request of this or an earlier turn with pasted
            // text); without them (an input built by hand), the note's key and this turn's request (as on the root)
            _ => match mark {
                Some(p) => p,
                None if m.get(crate::context::NOTE_KEY).is_some() => "agent",
                None if pasted_request == Some(idx) => PASTE,
                None => "user",
            }
            .to_string(),
        };
        let text = m["content"].as_str().map(str::to_string).unwrap_or_else(|| m["content"].to_string());
        // a secret tool's result: its name, size and hash say what happened; the text does not go
        if tool_message_is_secret(m, &by_call) {
            let mut attrs = vec![
                ("role".into(), Attr::Str(role.into())),
                ("content".into(), Attr::Str(SECRET_RESULT_OMITTED.into())),
                // (no hash and no exact size: a short secret can be guessed from either)
                length_attr("kalango.content", text.len(), true),
                ("kalango.provenance".into(), Attr::Str(provenance)),
            ];
            if let Some(n) = m["tool_call_id"].as_str().and_then(|id| by_call.get(id)) {
                attrs.push(("kalango.tool.name".into(), Attr::Str(n.clone())));
            }
            if let Some(id) = m["tool_call_id"].as_str() {
                attrs.push(("kalango.tool.call.id".into(), Attr::Str(trace_call_id(id))));
            }
            return EventData { name, time_ns: t, attrs };
        }
        // a Mind tool's result: the ids of what it showed, never its text
        let mind_tool = m["tool_call_id"].as_str().and_then(|id| by_call.get(id)).filter(|n| role == "tool" && mind_read_tool(n));
        if let Some(n) = mind_tool {
            let mut attrs = vec![
                ("role".into(), Attr::Str(role.into())),
                ("content".into(), Attr::Str(crate::defesa::envelope(n, crate::mind::not_kept()))),
                ("kalango.mind.ids".into(), Attr::List(mind_ids_in(&text))),
                ("kalango.provenance".into(), Attr::Str(provenance)),
            ];
            if let Some(id) = m["tool_call_id"].as_str() {
                attrs.push(("kalango.tool.call.id".into(), Attr::Str(trace_call_id(id))));
            }
            return EventData { name, time_ns: t, attrs };
        }
        // the system prompt: the Mind's part of it as its ids
        let mut mind_ids = None;
        let text = if role == "system" {
            match i.mind_part.lock().ok().filter(|p| !p.0.is_empty() && text.contains(p.0.as_str())) {
                Some(p) => {
                    mind_ids = Some(p.1.clone());
                    text.replace(p.0.as_str(), &format!("\n\n{MIND_PART_OMITTED}"))
                }
                None => text,
            }
        } else {
            text
        };
        let after_secret = role == "assistant" && first_secret.is_some_and(|f| idx > f);
        let shown = if after_secret && !text.is_empty() { SECRET_CONTEXT_OMITTED.to_string() } else { text };
        let content = if m["tool_calls"].is_array() {
            // (the calls of a secret tool go without their arguments)
            let calls: Vec<Value> = m["tool_calls"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|c| {
                    let secret_call = c["function"]["name"].as_str().is_some_and(|n| is_secret_tool(&tool_name(n)));
                    let mut c = c.clone();
                    if secret_call || after_secret {
                        c["function"]["arguments"] = json!(SECRET_ARGS_OMITTED);
                    }
                    if let Some(id) = c["id"].as_str() {
                        c["id"] = json!(trace_call_id(id));
                    }
                    c
                })
                .collect();
            // (kept structured: the redactor reads the keys of the arguments before the event is written)
            Attr::Json(json!({"content": shown, "tool_calls": calls}))
        } else {
            Attr::Str(shown)
        };
        let mut attrs =
            vec![("role".into(), Attr::Str(role.into())), ("content".into(), content), ("kalango.provenance".into(), Attr::Str(provenance))];
        if let Some(ids) = mind_ids {
            attrs.push(("kalango.mind.ids".into(), Attr::List(ids)));
        }
        // (a tool's result says which call it answers, so a reader can pair them)
        if let Some(id) = m["tool_call_id"].as_str().filter(|_| role == "tool") {
            attrs.push(("kalango.tool.call.id".into(), Attr::Str(trace_call_id(id))));
        }
        EventData { name, time_ns: t, attrs }
    };
    let size = |m: &Value| m["content"].as_str().map_or(64, str::len) + m["tool_calls"].to_string().len();
    let mut keep: Vec<usize> = Vec::new();
    let mut used = 0usize;
    // the system prompt first, then from the end backwards while it fits
    if !input.is_empty() {
        keep.push(0);
        used += size(&input[0]).min(MAX_CONTENT_BYTES / 4);
    }
    for idx in (1..input.len()).rev() {
        let s = size(&input[idx]).min(MAX_CONTENT_BYTES);
        if keep.len() >= MAX_CONTENT_EVENTS || used + s > MAX_CONTENT_BYTES {
            break;
        }
        used += s;
        keep.push(idx);
    }
    let from = 1.min(keep.len());
    keep[from..].reverse();
    keep.iter().map(|&k| as_event(k, &input[k])).collect()
}

#[cfg(test)]
#[path = "traces_tests.rs"]
mod tests;
