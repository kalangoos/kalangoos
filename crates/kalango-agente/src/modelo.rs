//! The local model (decision D6): llama.cpp `llama-server` with LFM3 in GGUF. It listens on a Unix socket in the
//! person's runtime folder (0700): no web page in a browser and no other user can reach it, unlike a TCP port
//! with open CORS. The engine talks to it through the OpenAI-compatible chat API with tool calling (`--jinja`).
//! If no server is running, the engine starts one and keeps it for the next requests. Nothing leaves the computer.
//!
//! Ceiling: the model's whole context (LFM3: 256K tokens) and no cap on the answer length; the model stops when
//! it is done or when the context is full.

use kalango_i18n::{tr, trf};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

pub const DEFAULT_MODEL: &str = "LFM3-1.7B-Q4_K_M.gguf";
/// The model's whole context (LFM3 was trained with 256K tokens).
const CONTEXT: u32 = 262_144;

/// The text model's context for a computer with `mem_total_kib` of RAM: the cache for the whole 256K took ~4 GB
/// beside the ~1 GB model (a 6 GB VM was left with 100 MB free at the login screen); smaller computers get a context
/// that fits, bigger ones the whole of it.
fn text_context(mem_total_kib: u64) -> u32 {
    const GIB: u64 = 1024 * 1024;
    match mem_total_kib {
        m if m <= 8 * GIB => 32_768,
        m if m <= 16 * GIB => 65_536,
        m if m <= 32 * GIB => 131_072,
        _ => CONTEXT,
    }
}

/// MemTotal from /proc/meminfo, in KiB.
fn mem_total_kib() -> u64 {
    std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|m| m.lines().find(|l| l.starts_with("MemTotal:")).and_then(|l| l.split_whitespace().nth(1)?.parse().ok()))
        .unwrap_or(0)
}
/// Voice: LFM3-Audio (speech recognition for the composer's microphone), with its audio projector.
pub const AUDIO_MODEL: &str = "LFM3-Audio-2B-Q4_K_M.gguf";
pub const AUDIO_PROJECTOR: &str = "mmproj-LFM3-Audio-2B-Q8_0.gguf";
const AUDIO_CONTEXT: u32 = 32_768;
/// Vision: LFM3-VL ("Resumir esta tela"), with its image projector.
pub const VISION_MODEL: &str = "LFM3-VL-2B-Q4_K_M.gguf";
pub const VISION_PROJECTOR: &str = "mmproj-LFM3-VL-2B-Q8_0.gguf";
const VISION_CONTEXT: u32 = 32_768;

/// Omni: LFM3-Omni (text, image and audio in one model), when the person installed it.
pub const OMNI_MODEL: &str = "LFM3-Omni-2B-Q4_K_M.gguf";
pub const OMNI_PROJECTOR: &str = "mmproj-LFM3-Omni-2B-Q8_0.gguf";
const OMNI_CONTEXT: u32 = 32_768;
/// Decision models (d1): answer typed questions with calibrated probabilities in one pass, without generating text
/// (llama-server's /v1/systemone). d1-2B reads text and images; d1-Omni-2B also audio.
pub const DECISION_MODEL: &str = "d1-2B-Q4_K_M.gguf";
pub const DECISION_PROJECTOR: &str = "mmproj-d1-2B-Q8_0.gguf";
pub const DECISION_OMNI_MODEL: &str = "d1-Omni-2B-Q8_0.gguf";
pub const DECISION_OMNI_PROJECTOR: &str = "mmproj-d1-Omni-2B-Q8_0.gguf";
/// A decision prompt is evaluated in one batch: it must fit in the micro-batch.
const DECISION_CONTEXT: u32 = 16_384;

/// Which local model: text (the agent), audio (speech to text and text to speech), vision (what is in a picture),
/// omni (all three in one) or a decision model. Each has its own server and socket.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Text,
    Audio,
    Vision,
    Omni,
    Decision,
    DecisionOmni,
}

impl Kind {
    pub const ALL: [Kind; 6] = [Kind::Text, Kind::Audio, Kind::Vision, Kind::Omni, Kind::Decision, Kind::DecisionOmni];

    /// The name used on the command line and by other programs (kalango-fluxos).
    pub fn id(self) -> &'static str {
        match self {
            Kind::Text => "texto",
            Kind::Audio => "audio",
            Kind::Vision => "visao",
            Kind::Omni => "omni",
            Kind::Decision => "decisao",
            Kind::DecisionOmni => "decisao-omni",
        }
    }

    pub fn from_id(id: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.id() == id)
    }

    /// (model file, projector file)
    fn files(self) -> (&'static str, Option<&'static str>) {
        match self {
            Kind::Text => (DEFAULT_MODEL, None),
            Kind::Audio => (AUDIO_MODEL, Some(AUDIO_PROJECTOR)),
            Kind::Vision => (VISION_MODEL, Some(VISION_PROJECTOR)),
            Kind::Omni => (OMNI_MODEL, Some(OMNI_PROJECTOR)),
            Kind::Decision => (DECISION_MODEL, Some(DECISION_PROJECTOR)),
            Kind::DecisionOmni => (DECISION_OMNI_MODEL, Some(DECISION_OMNI_PROJECTOR)),
        }
    }

    pub fn socket(self) -> PathBuf {
        match self {
            Kind::Text => socket_path(),
            Kind::Audio => audio_socket_path(),
            Kind::Vision => vision_socket_path(),
            Kind::Omni => runtime_dir().join("modelo-omni.sock"),
            Kind::Decision => runtime_dir().join("modelo-decisao.sock"),
            Kind::DecisionOmni => runtime_dir().join("modelo-decisao-omni.sock"),
        }
    }

    /// Whether its files are installed.
    pub fn installed(self) -> bool {
        let (m, p) = self.files();
        let model_ok = if self == Kind::Text { model_path().is_some() } else { find_model(m).is_some() };
        model_ok && p.is_none_or(|p| find_model(p).is_some())
    }

    /// What the files take on disk (≈ what the model takes in memory), in bytes.
    pub fn size(self) -> u64 {
        let (m, p) = self.files();
        [Some(m), p].into_iter().flatten().filter_map(find_model).filter_map(|f| std::fs::metadata(f).ok()).map(|m| m.len()).sum()
    }
}

/// How long a WAV recording lasts, from its header (the "fmt " byte rate and the "data" size).
pub fn wav_seconds(wav: &[u8]) -> Option<f64> {
    if wav.len() < 12 || &wav[..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
        return None;
    }
    let (mut at, mut byte_rate, mut data) = (12usize, None, None);
    while at + 8 <= wav.len() {
        let id = &wav[at..at + 4];
        let size = u32::from_le_bytes(wav[at + 4..at + 8].try_into().ok()?) as usize;
        if id == b"fmt " && at + 20 <= wav.len() {
            byte_rate = Some(u32::from_le_bytes(wav[at + 16..at + 20].try_into().ok()?));
        } else if id == b"data" {
            // (a stream written live may say 0 or too much: what is there counts)
            data = Some(size.min(wav.len() - at - 8));
            break;
        }
        at += 8 + size + (size & 1);
    }
    match (byte_rate, data) {
        (Some(r), Some(d)) if r > 0 => Some(d as f64 / r as f64),
        _ => None,
    }
}

/// The most tokens a transcription may write: ten a second of audio (speech is three to six) plus a margin.
fn transcription_budget(wav: &[u8]) -> u32 {
    wav_seconds(wav).map_or(1024, |s| ((s * 10.0).ceil() as u32).saturating_add(32).clamp(48, 4096))
}

/// How sure the audio model was of a transcription, from the probabilities of the tokens it wrote: the mean
/// probability (0..1), the mean log-probability and the smallest probability. Captions can hide or mark a line the
/// model was unsure of (noise, music, a garbled stretch).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Confidence {
    pub mean_prob: f64,
    pub mean_logprob: f64,
    pub min_prob: f64,
    /// how many tokens it wrote (a one-word answer on noise can look sure: few tokens say little)
    pub tokens: usize,
    /// the answer hit the token budget: a model repeating itself on a tone or a hum (its probabilities then look
    /// high, so this says more than they do)
    pub cut: bool,
}

impl Confidence {
    /// From the chat API's `choices[0].logprobs` ({"content": [{"token", "logprob"}, …]}); None without tokens.
    pub fn from_logprobs(logprobs: &Value) -> Option<Confidence> {
        let lps: Vec<f64> =
            logprobs["content"].as_array()?.iter().filter_map(|t| t["logprob"].as_f64()).filter(|l| l.is_finite()).map(|l| l.min(0.0)).collect();
        if lps.is_empty() {
            return None;
        }
        let n = lps.len() as f64;
        let mean_prob = lps.iter().map(|l| l.exp()).sum::<f64>() / n;
        let mean_logprob = lps.iter().sum::<f64>() / n;
        let min_prob = lps.iter().copied().fold(0.0_f64, f64::min).exp();
        Some(Confidence { mean_prob, mean_logprob, min_prob, tokens: lps.len(), cut: false })
    }

    /// The fields added to the transcription's JSON line: "confianca", "logprob_medio", "prob_minima" (4 decimals)
    /// "tokens" and "cortada".
    pub fn to_json(self) -> Value {
        let r = |x: f64| (x * 10_000.0).round() / 10_000.0;
        json!({"confianca": r(self.mean_prob), "logprob_medio": r(self.mean_logprob), "prob_minima": r(self.min_prob), "tokens": self.tokens, "cortada": self.cut})
    }
}

/// One assistant turn: text and/or tool calls.
#[derive(Debug, Default)]
pub struct Reply {
    pub content: String,
    pub tool_calls: Vec<ToolCall>,
    /// the generation hit the token limit
    pub cut: bool,
    /// tokens of this exchange (the conversation so far plus the reply), as llama-server counts them
    pub tokens: u64,
    /// of them, the prompt (what was sent)
    pub prompt_tokens: u64,
    /// of the prompt, what the server evaluated (the rest came from its prompt cache)
    pub evaluated: u64,
}

#[derive(Debug, Clone)]
pub struct ToolCall {
    pub id: String,
    /// the function name as the model wrote it (API form, see `api_name`)
    pub name: String,
    pub arguments: Value,
    pub raw_arguments: String,
}

#[derive(Clone)]
pub struct Model {
    endpoint: Endpoint,
    pub name: String,
}

/// Where the server is: the Unix socket (default) or an http URL (KALANGO_MODELO_URL, e.g. another machine of
/// the person).
#[derive(Clone)]
enum Endpoint {
    Unix(PathBuf),
    Http(String),
}

impl std::fmt::Display for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Endpoint::Unix(p) => write!(f, "{}", p.display()),
            Endpoint::Http(u) => write!(f, "{u}"),
        }
    }
}

fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(format!("/run/user/{}", unsafe { getuid() })))
        .join("kalango")
}

extern "C" {
    fn getuid() -> u32;
    fn setsid() -> i32;
}

pub fn socket_path() -> PathBuf {
    std::env::var_os("KALANGO_MODELO_SOCKET").map(PathBuf::from).unwrap_or_else(|| runtime_dir().join("modelo.sock"))
}

fn audio_socket_path() -> PathBuf {
    std::env::var_os("KALANGO_MODELO_AUDIO_SOCKET").map(PathBuf::from).unwrap_or_else(|| runtime_dir().join("modelo-audio.sock"))
}

fn vision_socket_path() -> PathBuf {
    std::env::var_os("KALANGO_MODELO_VISAO_SOCKET").map(PathBuf::from).unwrap_or_else(|| runtime_dir().join("modelo-visao.sock"))
}

/// A model file in KALANGO_MODELOS, the person's models folder or the system one.
fn find_model(file: &str) -> Option<PathBuf> {
    std::env::var_os("KALANGO_MODELOS").map(|d| PathBuf::from(d).join(file)).into_iter()
        .chain([data_dir().join("modelos").join(file), PathBuf::from("/usr/share/kalango/modelos").join(file)])
        .find(|p| p.is_file())
}

/// Minimal HTTP/1.1 over a Unix socket (one request per connection).
fn unix_request(path: &Path, method: &str, target: &str, body: &str, timeout: Duration) -> Result<(u16, String), String> {
    let mut s = std::os::unix::net::UnixStream::connect(path).map_err(|e| e.to_string())?;
    s.set_read_timeout(Some(timeout)).ok();
    http_exchange(&mut s, "localhost", method, target, body)
}

/// One HTTP/1.1 request and its whole answer over a connected stream.
fn http_exchange<S: std::io::Read + std::io::Write>(s: &mut S, host: &str, method: &str, target: &str, body: &str) -> Result<(u16, String), String> {
    write!(s, "{method} {target} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
        .map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).map_err(|e| e.to_string())?;
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or("invalid HTTP response")?;
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let mut data = raw[split + 4..].to_vec();
    let status: u16 = head.split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or("invalid HTTP response")?;
    if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        let mut out = Vec::new();
        let mut i = 0;
        while let Some(k) = data[i..].windows(2).position(|w| w == b"\r\n") {
            let size = usize::from_str_radix(String::from_utf8_lossy(&data[i..i + k]).trim(), 16).unwrap_or(0);
            if size == 0 {
                break;
            }
            let start = i + k + 2;
            out.extend_from_slice(&data[start..(start + size).min(data.len())]);
            i = start + size + 2;
            if i >= data.len() {
                break;
            }
        }
        data = out;
    }
    Ok((status, String::from_utf8_lossy(&data).to_string()))
}

/// A connection to the model server that another thread can close (to stop a request in flight).
enum Conn {
    Unix(std::os::unix::net::UnixStream),
    Tcp(std::net::TcpStream),
}

impl Conn {
    fn shutdown(&self) {
        let _ = match self {
            Conn::Unix(s) => s.shutdown(std::net::Shutdown::Both),
            Conn::Tcp(s) => s.shutdown(std::net::Shutdown::Both),
        };
    }
}

/// Stops a request to the model that runs in another thread: closing the connection makes llama-server drop the
/// request and free its slot (it has one), so the person's next request is not queued behind it.
#[derive(Clone, Default)]
pub struct Cancel {
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    conn: std::sync::Arc<std::sync::Mutex<Option<std::sync::Arc<Conn>>>>,
}

impl Cancel {
    pub fn cancel(&self) {
        self.cancelled.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(c) = self.conn.lock().unwrap().take() {
            c.shutdown();
        }
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// `post` that `cancel` can stop, with a hard `timeout` on the wait for the answer.
fn post_cancellable(endpoint: &Endpoint, target: &str, body: &Value, timeout: Duration, cancel: &Cancel) -> Result<Value, String> {
    let _in_use = InUse::mark(endpoint);
    let (conn, host) = match endpoint {
        Endpoint::Unix(p) => (Conn::Unix(std::os::unix::net::UnixStream::connect(p).map_err(|e| e.to_string())?), "localhost".to_string()),
        Endpoint::Http(u) => {
            let host = u.trim_start_matches("http://").trim_end_matches('/').to_string();
            (Conn::Tcp(std::net::TcpStream::connect(&host).map_err(|e| e.to_string())?), host)
        }
    };
    let (mut reader, writer): (Box<dyn ReadWrite>, Conn) = match &conn {
        Conn::Unix(s) => {
            s.set_read_timeout(Some(timeout)).ok();
            (Box::new(s.try_clone().map_err(|e| e.to_string())?), Conn::Unix(s.try_clone().map_err(|e| e.to_string())?))
        }
        Conn::Tcp(s) => {
            s.set_read_timeout(Some(timeout)).ok();
            (Box::new(s.try_clone().map_err(|e| e.to_string())?), Conn::Tcp(s.try_clone().map_err(|e| e.to_string())?))
        }
    };
    *cancel.conn.lock().unwrap() = Some(std::sync::Arc::new(writer));
    if cancel.is_cancelled() {
        return Err("cancelled".into());
    }
    let r = http_exchange(&mut reader, &host, "POST", target, &body.to_string());
    cancel.conn.lock().unwrap().take();
    if cancel.is_cancelled() {
        return Err("cancelled".into());
    }
    let (status, text) = r?;
    if status != 200 {
        return Err(format!("{status}: {text}"));
    }
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

trait ReadWrite: std::io::Read + std::io::Write {}
impl<T: std::io::Read + std::io::Write> ReadWrite for T {}

fn data_dir() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share"))
        .join("kalango")
}

/// Where the model file is: KALANGO_MODELO, the person's models folder, or the system one.
pub fn model_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("KALANGO_MODELO") {
        return Some(p.into());
    }
    // the model the person chose as the default agent (Settings › System › Default apps), when it is still there
    let chosen = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .and_then(|d| std::fs::read(d.join("kalango/configuracoes.json")).ok())
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v["modelo_padrao"].as_str().map(PathBuf::from))
        .filter(|p| p.is_file());
    chosen.or_else(|| find_model(DEFAULT_MODEL))
}

/// What the traces call a model: its id in the system's catalogue, by its file's name, or "modelo local" for a file the
/// person brought (a file's name is their text).
pub fn catalogue_name(stem: &str) -> &'static str {
    static IDS: std::sync::OnceLock<Vec<(String, String)>> = std::sync::OnceLock::new();
    IDS.get_or_init(|| {
        kalango_modelos::catalog::parse_catalog(include_str!("../../../sessao/dist/share/kalango/loja/modelos.json"))
            .unwrap_or_default()
            .into_iter()
            .filter_map(|m| Some((m.main_file()?.nome.strip_suffix(".gguf")?.to_string(), m.id)))
            .collect()
    })
    .iter()
    .find(|(file, _)| file == stem)
    .map_or("modelo local", |(_, id)| id)
}

/// The llama-server binary: KALANGO_LLAMA_SERVER, the system one, PATH, or the development build.
fn server_binary() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("KALANGO_LLAMA_SERVER") {
        return Some(p.into());
    }
    let checkout = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    let mut candidates = vec![PathBuf::from("/usr/lib/kalango/llama-server")];
    candidates.extend(std::env::var_os("PATH").iter().flat_map(std::env::split_paths).map(|d| d.join("llama-server")));
    candidates.push(checkout.join(DEV_SERVER));
    // (a git worktree has no poc/.deps of its own: the main checkout's, which `poc/setup-deps.sh` built)
    candidates.extend(main_checkout(&checkout).map(|m| m.join(DEV_SERVER)));
    candidates.into_iter().find(|p| p.is_file())
}

/// Where `poc/setup-deps.sh` builds llama.cpp's server, inside a checkout.
const DEV_SERVER: &str = "poc/.deps/src/llama.cpp/build/bin/llama-server";

/// The main checkout of a git worktree at `dir` (its `.git` is a file, `gitdir: <main>/.git/worktrees/<name>`), or None.
fn main_checkout(dir: &std::path::Path) -> Option<PathBuf> {
    let git = std::fs::read_to_string(dir.join(".git")).ok()?;
    worktree_main(&git)
}

/// [`main_checkout`] from the text of a worktree's `.git` file.
fn worktree_main(git_file: &str) -> Option<PathBuf> {
    let gitdir = git_file.lines().find_map(|l| l.strip_prefix("gitdir:"))?.trim();
    let (main, _) = gitdir.rsplit_once("/.git/worktrees/")?;
    Some(PathBuf::from(main))
}

fn post(endpoint: &Endpoint, target: &str, body: &Value, timeout: Duration) -> Result<Value, String> {
    let _in_use = InUse::mark(endpoint);
    let (status, text) = match endpoint {
        Endpoint::Unix(p) => unix_request(p, "POST", target, &body.to_string(), timeout)?,
        Endpoint::Http(u) => match ureq::post(&format!("{u}{target}")).timeout(timeout).send_json(body.clone()) {
            Ok(r) => (r.status(), r.into_string().map_err(|e| e.to_string())?),
            Err(ureq::Error::Status(c, r)) => (c, r.into_string().unwrap_or_default()),
            Err(e) => return Err(e.to_string()),
        },
    };
    if status != 200 {
        return Err(format!("{status}: {text}"));
    }
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

/// The body of [`Model::complete_json_at`]: one user message and a JSON schema (a grammar), and no tools: the model
/// can only write the answer.
pub fn json_request(prompt: &str, schema: &Value, temperature: f32) -> Value {
    json!({
        "messages": [{"role": "user", "content": prompt}],
        "temperature": temperature,
        "response_format": {"type": "json_schema", "json_schema": {"name": "resposta", "schema": schema}},
        // a short constrained answer: no reasoning (10× faster)
        "chat_template_kwargs": {"enable_thinking": false},
    })
}

/// A server in use is not idle: marked when a request starts and again when it ends (a request may take minutes).
struct InUse<'a>(Option<&'a Path>);

impl<'a> InUse<'a> {
    fn mark(endpoint: &'a Endpoint) -> InUse<'a> {
        let sock = match endpoint {
            Endpoint::Unix(p) => Some(p.as_path()),
            Endpoint::Http(_) => None,
        };
        if let Some(p) = sock {
            usado(p);
        }
        InUse(sock)
    }
}

impl Drop for InUse<'_> {
    fn drop(&mut self) {
        if let Some(p) = self.0 {
            usado(p);
        }
    }
}

fn healthy(endpoint: &Endpoint) -> bool {
    match endpoint {
        Endpoint::Unix(p) => unix_request(p, "GET", "/health", "", Duration::from_secs(2)).map(|(c, _)| c == 200).unwrap_or(false),
        Endpoint::Http(u) => ureq::get(&format!("{u}/health")).timeout(Duration::from_secs(2)).call().map(|r| r.status() == 200).unwrap_or(false),
    }
}

impl Model {
    /// A model that is not there (a socket path that does not exist), for the engine's tests that never call it.
    #[cfg(test)]
    pub fn detached() -> Model {
        Model { endpoint: Endpoint::Unix("/nonexistent/kalango-test-model.sock".into()), name: "test".into() }
    }

    pub fn location(&self) -> String {
        self.endpoint.to_string()
    }

    /// Uses the running server (the socket, or KALANGO_MODELO_URL) or starts one.
    pub fn ensure(on_status: &dyn Fn(&str)) -> Result<Model, String> {
        Self::ensure_kind(Kind::Text, on_status)
    }

    /// The audio model (speech recognition), started on demand like the text one.
    pub fn ensure_audio(on_status: &dyn Fn(&str)) -> Result<Model, String> {
        Self::ensure_kind(Kind::Audio, on_status)
    }

    /// The vision model, started on demand like the others.
    pub fn ensure_vision(on_status: &dyn Fn(&str)) -> Result<Model, String> {
        Self::ensure_kind(Kind::Vision, on_status)
    }

    /// Any kind, by its id (the command `kalango-agente modelo <id>`).
    pub fn ensure_named(kind: Kind, on_status: &dyn Fn(&str)) -> Result<Model, String> {
        Self::ensure_kind(kind, on_status)
    }

    fn ensure_kind(kind: Kind, on_status: &dyn Fn(&str)) -> Result<Model, String> {
        let file = match kind {
            Kind::Text => model_path(),
            k => find_model(k.files().0),
        };
        let name = file.as_ref().and_then(|p| p.file_stem().map(|s| s.to_string_lossy().to_string())).unwrap_or_else(|| "LFM3".into());
        if kind == Kind::Text {
            if let Ok(url) = std::env::var("KALANGO_MODELO_URL") {
                let endpoint = Endpoint::Http(url.clone());
                return if healthy(&endpoint) { Ok(Model { endpoint, name }) } else { Err(trf("the model at {url} is not answering", &[("url", url)])) };
            }
        }
        let sock = kind.socket();
        let endpoint = Endpoint::Unix(sock.clone());
        if healthy(&endpoint) {
            usado(&sock);
            return Ok(Model { endpoint, name });
        }
        let (model, projector) = match kind {
            Kind::Text => (file.ok_or_else(|| tr("no local model installed (LFM3-1.7B-Q4_K_M.gguf in ~/.local/share/kalango/modelos)").to_string())?, None),
            Kind::Audio => (
                file.ok_or_else(|| trf("the voice model is not installed ({file} in ~/.local/share/kalango/modelos)", &[("file", AUDIO_MODEL.into())]))?,
                Some(find_model(AUDIO_PROJECTOR).ok_or_else(|| trf("the voice model is not installed ({file} in ~/.local/share/kalango/modelos)", &[("file", AUDIO_PROJECTOR.into())]))?),
            ),
            Kind::Vision => (
                file.ok_or_else(|| trf("the vision model is not installed ({file} in ~/.local/share/kalango/modelos)", &[("file", VISION_MODEL.into())]))?,
                Some(find_model(VISION_PROJECTOR).ok_or_else(|| trf("the vision model is not installed ({file} in ~/.local/share/kalango/modelos)", &[("file", VISION_PROJECTOR.into())]))?),
            ),
            k => {
                let (m, p) = k.files();
                let missing = |f: &str| trf("the model is not installed ({file} in ~/.local/share/kalango/modelos)", &[("file", f.to_string())]);
                (file.ok_or_else(|| missing(m))?, p.map(|p| find_model(p).ok_or_else(|| missing(p))).transpose()?)
            }
        };
        // one heavy model at a time when memory is tight: idle extra servers make room first
        if kind != Kind::Text {
            make_room(kind, on_status);
        }
        let bin = server_binary().ok_or_else(|| tr("llama-server not found").to_string())?;
        // One start at a time, across engine runs: a start already under way is seen by its lock (and by its pid
        // file), not only by the socket answering — a second run used to start a second server beside a slow one.
        let _lock = match StartLock::acquire(&sock, START_WAIT, &|| healthy(&endpoint)) {
            Ok(Some(lock)) => lock,
            // (the other run's server answered while this one waited)
            Ok(None) => {
                usado(&sock);
                return Ok(Model { endpoint, name });
            }
            Err(e) => return Err(e),
        };
        if healthy(&endpoint) {
            usado(&sock);
            return Ok(Model { endpoint, name });
        }
        let log_name = log_name(kind);
        // A server of an earlier run still loading (that run gave up waiting): wait for it instead of starting another.
        if let Some(pid) = server_pid(&sock) {
            on_status(tr("the local model is still starting…"));
            return match wait_ready(&endpoint, START_WAIT, || alive(pid, &sock)) {
                Ready::Yes => Ok(Model { endpoint, name }),
                Ready::Stopped => Err(stopped_why(log_name)),
                Ready::Late => Err(tr("the local model did not start within 120 s (it is still loading; the next request uses it)").to_string()),
            };
        }
        on_status(match kind {
            Kind::Text => tr("starting the local model…"),
            Kind::Audio => tr("starting the voice model…"),
            Kind::Vision => tr("starting the vision model…"),
            Kind::Omni => tr("starting the omni model…"),
            Kind::Decision | Kind::DecisionOmni => tr("starting the decision model…"),
        });
        let ctx = match kind {
            Kind::Text => text_context(mem_total_kib()),
            Kind::Audio => AUDIO_CONTEXT,
            Kind::Vision => VISION_CONTEXT,
            Kind::Omni => OMNI_CONTEXT,
            Kind::Decision | Kind::DecisionOmni => DECISION_CONTEXT,
        };
        let decision = matches!(kind, Kind::Decision | Kind::DecisionOmni);
        let mut child = start_server(&bin, &model, projector.as_deref(), &sock, ctx, log_name, decision)?;
        // The pid file is written before waiting, for every kind: a run that gives up waiting leaves a server that
        // the next run finds (and waits for) and that the idle sweep can end — it used to be an orphan nobody reaped.
        let _ = crate::motor::write_atomic(&sock.with_extension("pid"), child.id().to_string().as_bytes());
        // (a mark left by a server of an earlier run would make this new one look idle: the next engine run
        // ended it 0.8 s into its first task — 19/11/2026)
        usado(&sock);
        match wait_ready(&endpoint, START_WAIT, || child.try_wait().map(|s| s.is_none()).unwrap_or(false)) {
            Ready::Yes => Ok(Model { endpoint, name }),
            Ready::Stopped => {
                let _ = std::fs::remove_file(sock.with_extension("pid"));
                Err(stopped_why(log_name))
            }
            Ready::Late => Err(tr("the local model did not start within 120 s (it is still loading; the next request uses it)").to_string()),
        }
    }

    /// Speech to text with the audio model: a WAV recording, the language the person speaks. Also how sure the model
    /// was of what it wrote (from its token probabilities; None when it wrote nothing or the server gave none).
    pub fn transcribe(&self, wav: &[u8], language: &str) -> Result<(String, Option<Confidence>), String> {
        use base64::Engine;
        let data = base64::engine::general_purpose::STANDARD.encode(wav);
        let body = json!({
            "messages": [
                // the model card's recognition prompt
                {"role": "system", "content": format!("Perform ASR in {language}.")},
                {"role": "user", "content": [{"type": "input_audio", "input_audio": {"data": data, "format": "wav"}}]},
            ],
            "temperature": 0,
            // Speech is a few tokens a second: a tone or a hum used to make the model repeat "uh, uh," until the
            // context was full (32 000 tokens, minutes per clip of the live captions).
            "max_tokens": transcription_budget(wav),
            // the probability of each token written (one alternative: the smallest answer that carries it)
            "logprobs": true, "top_logprobs": 1,
        });
        let v = post(&self.endpoint, "/v1/chat/completions", &body, Duration::from_secs(300))?;
        registrar_uso(&self.name, &v);
        let text = v["choices"][0]["message"]["content"].as_str().unwrap_or("").trim().to_string();
        let cut = v["choices"][0]["finish_reason"] == "length";
        Ok((text, Confidence::from_logprobs(&v["choices"][0]["logprobs"]).map(|c| Confidence { cut, ..c })))
    }

    /// Starts this model's server again if it is not running (the idle sweep of another engine run ended it while a
    /// conversation stood still); the same socket, so this handle and its copies keep working.
    pub fn wake(&self, on_status: &dyn Fn(&str)) -> Result<(), String> {
        let Endpoint::Unix(sock) = &self.endpoint else { return Ok(()) };
        if healthy(&self.endpoint) {
            return Ok(());
        }
        let kind = Kind::ALL.into_iter().find(|k| k.socket() == *sock).unwrap_or(Kind::Text);
        Self::ensure_kind(kind, on_status).map(|_| ())
    }

    /// What is in a picture (PNG or JPEG), answering `question` in the person's language. The answer is for the
    /// person to read: it never drives a tool.
    pub fn describe_image(&self, image: &[u8], mime: &str, question: &str) -> Result<String, String> {
        use base64::Engine;
        let data = base64::engine::general_purpose::STANDARD.encode(image);
        let body = json!({
            "messages": [{"role": "user", "content": [
                {"type": "image_url", "image_url": {"url": format!("data:{mime};base64,{data}")}},
                {"type": "text", "text": question},
            ]}],
            "temperature": 0.2,
        });
        let v = post(&self.endpoint, "/v1/chat/completions", &body, Duration::from_secs(300))?;
        registrar_uso(&self.name, &v);
        Ok(v["choices"][0]["message"]["content"].as_str().unwrap_or("").trim().to_string())
    }

    /// One completion constrained to a JSON schema (llama.cpp grammar), parsed.
    pub fn complete_json(&self, prompt: &str, schema: &Value) -> Result<Value, String> {
        self.complete_json_at(prompt, schema, 0.2)
    }

    /// How likely the model's answer to a yes-or-no `prompt` is "yes" (0 to 1): its own odds of the first word, read
    /// from llama-server's log-probabilities, not one sampled answer. A small model forced to pick says the same thing
    /// to almost everything (the Director's "a new subject?" was "no" even after "mudando completamente de assunto");
    /// its odds still tell the cases apart, and the caller sets the bar.
    pub fn yes_probability(&self, prompt: &str) -> Result<f64, String> {
        let body = json!({
            "messages": [{"role": "user", "content": prompt}],
            "temperature": 0.0,
            "max_tokens": 1,
            "logprobs": true,
            "top_logprobs": 10,
            "chat_template_kwargs": {"enable_thinking": false},
        });
        let v = post(&self.endpoint, "/v1/chat/completions", &body, Duration::from_secs(120))?;
        registrar_uso(&self.name, &v);
        yes_share(&v["choices"][0]["logprobs"]["content"][0]["top_logprobs"]).ok_or_else(|| "the model answered neither yes nor no".to_string())
    }

    /// [`Model::complete_json`] at this temperature (0: the same answer every time, for judgements).
    pub fn complete_json_at(&self, prompt: &str, schema: &Value, temperature: f32) -> Result<Value, String> {
        let body = json_request(prompt, schema, temperature);
        let v = post(&self.endpoint, "/v1/chat/completions", &body, Duration::from_secs(120))?;
        registrar_uso(&self.name, &v);
        let text = v["choices"][0]["message"]["content"].as_str().unwrap_or("");
        serde_json::from_str(text).map_err(|e| format!("{e}: {text}"))
    }

    /// One pass of a decision model (d1): typed questions in, probabilities out, no text generated.
    pub fn systemone(&self, body: &Value, timeout: Duration) -> Result<Value, String> {
        // (`post` marks the server in use, with `InUse`, when the request starts and when it ends)
        let v = post(&self.endpoint, "/v1/systemone", body, timeout)?;
        registrar_uso(&self.name, &v);
        Ok(v)
    }

    /// One chat completion with the tools offered.
    /// `required`: the model must call one of the tools offered (llama.cpp's `tool_choice: "required"`, a grammar).
    pub fn chat(&self, messages: &[Value], tools: &[Value], required: bool) -> Result<Reply, String> {
        let mut body = json!({
            "messages": messages,
            // LFM3 recommended sampling for agentic use (model card)
            "temperature": 0.3, "top_p": 0.95, "top_k": 50,
            // no max_tokens: the model stops when it is done or when the context is full
        });
        if !tools.is_empty() {
            body["tools"] = json!(tools);
            if required {
                // a forced call is short: no reasoning before it and a ceiling, so a degenerate generation cannot run for minutes
                body["tool_choice"] = json!("required");
                body["chat_template_kwargs"] = json!({"enable_thinking": false});
                body["max_tokens"] = json!(2048);
            }
        }
        // long answers over a big context take time: up to 30 min per turn
        let v = post(&self.endpoint, "/v1/chat/completions", &body, Duration::from_secs(1800))?;
        registrar_uso(&self.name, &v);
        let msg = &v["choices"][0]["message"];
        let tool_calls = msg["tool_calls"].as_array().cloned().unwrap_or_default().into_iter().enumerate().map(|(i, c)| {
            let raw = c["function"]["arguments"].as_str().map(str::to_string).unwrap_or_else(|| c["function"]["arguments"].to_string());
            ToolCall {
                id: c["id"].as_str().map(str::to_string).unwrap_or_else(|| format!("call_{i}")),
                name: c["function"]["name"].as_str().unwrap_or("").to_string(),
                arguments: serde_json::from_str(&raw).unwrap_or(json!({})),
                raw_arguments: raw,
            }
        }).collect();
        let cut = v["choices"][0]["finish_reason"] == "length";
        let tokens = v["usage"]["total_tokens"].as_u64().unwrap_or(0);
        let prompt_tokens = v["usage"]["prompt_tokens"].as_u64().unwrap_or(0);
        let evaluated = v["timings"]["prompt_n"].as_u64().unwrap_or(prompt_tokens);
        Ok(Reply { content: msg["content"].as_str().unwrap_or("").trim().to_string(), tool_calls, cut, tokens, prompt_tokens, evaluated })
    }

    /// How many tokens the model counts in `text` (llama-server's /tokenize; None when it does not answer).
    pub fn count_tokens(&self, text: &str) -> Option<usize> {
        let v = post(&self.endpoint, "/tokenize", &json!({"content": text}), Duration::from_secs(30)).ok()?;
        v["tokens"].as_array().map(Vec::len)
    }

    /// The server's context, in tokens (its /props; 0 when it does not say).
    pub fn context_size(&self) -> usize {
        let text = match &self.endpoint {
            Endpoint::Unix(p) => unix_request(p, "GET", "/props", "", Duration::from_secs(5)).ok().filter(|(c, _)| *c == 200).map(|(_, t)| t),
            Endpoint::Http(u) => ureq::get(&format!("{u}/props")).timeout(Duration::from_secs(5)).call().ok().and_then(|r| r.into_string().ok()),
        };
        text.and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v["default_generation_settings"]["n_ctx"].as_u64().or(v["n_ctx"].as_u64()))
            .unwrap_or(0) as usize
    }

    /// A list of short lines from `messages` (the conversation's summary), without tools or reasoning, at most
    /// `max_tokens`: the answer is held to {"fatos": [..]} by llama.cpp's grammar, so no prose about the task (the
    /// 1.7B model wrote "We need to rewrite the summary…" into a free-text summary). A list cut by the limit keeps
    /// its complete lines.
    /// The same, stopped at once by `cancel` (the person sent a request) and never waiting longer than `timeout` for
    /// the model.
    pub fn complete_list_cancellable(&self, messages: &[Value], max_items: usize, max_tokens: u32, timeout: Duration, cancel: &Cancel) -> Result<Vec<String>, String> {
        let schema = json!({"type": "object", "properties": {"fatos": {"type": "array", "items": {"type": "string"}, "maxItems": max_items}}, "required": ["fatos"]});
        let body = json!({
            "messages": messages,
            "temperature": 0.2, "top_p": 0.95,
            "max_tokens": max_tokens,
            "response_format": {"type": "json_schema", "json_schema": {"name": "resumo", "schema": schema}},
            "chat_template_kwargs": {"enable_thinking": false},
        });
        let v = post_cancellable(&self.endpoint, "/v1/chat/completions", &body, timeout, cancel)?;
        registrar_uso(&self.name, &v);
        Ok(list_items(v["choices"][0]["message"]["content"].as_str().unwrap_or("")))
    }
}

/// The longest a summary call may take: past it the call fails and the older exchanges just stay as they are.
pub const SUMMARY_TIMEOUT: Duration = Duration::from_secs(60);

/// The items of {"fatos": ["a", "b", …]}, also from an answer the length limit cut (its complete strings).
pub fn list_items(text: &str) -> Vec<String> {
    if let Some(a) = serde_json::from_str::<Value>(text).ok().and_then(|v| v["fatos"].as_array().cloned()) {
        return a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect();
    }
    // (cut: close the array after the last complete string)
    let Some(k) = text.rfind("\",") else { return Vec::new() };
    serde_json::from_str::<Value>(&format!("{}\"]}}", &text[..k])).ok().and_then(|v| v["fatos"].as_array().cloned())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

/// How long a run waits for a server to answer (its own start, or one under way).
const START_WAIT: Duration = Duration::from_secs(120);

/// The log of each kind's server.
fn log_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Text => "modelo.log",
        Kind::Audio => "modelo-audio.log",
        Kind::Vision => "modelo-visao.log",
        Kind::Omni => "modelo-omni.log",
        Kind::Decision => "modelo-decisao.log",
        Kind::DecisionOmni => "modelo-decisao-omni.log",
    }
}

/// Why a server stopped while starting: the last error line of its log.
fn stopped_why(log_name: &str) -> String {
    let log = std::fs::read_to_string(data_dir().join(log_name)).unwrap_or_default();
    let why = log.lines().rfind(|l| l.contains(" E ")).unwrap_or("").trim().to_string();
    trf("the local model stopped while starting: {reason}", &[("reason", why)])
}

enum Ready {
    Yes,
    /// the process ended
    Stopped,
    /// still not answering after the wait
    Late,
}

/// Waits (at most `limit`) for the server to answer, while `running` says its process is still there.
fn wait_ready(endpoint: &Endpoint, limit: Duration, mut running: impl FnMut() -> bool) -> Ready {
    let t0 = Instant::now();
    while t0.elapsed() < limit {
        if healthy(endpoint) {
            return Ready::Yes;
        }
        if !running() {
            return if healthy(endpoint) { Ready::Yes } else { Ready::Stopped };
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    Ready::Late
}

/// The pid of the llama-server this engine started on `sock` (its pid file), if that process is still it: the
/// process must be llama-server with that socket on its command line (a pid reused by anything else is not it).
fn server_pid(sock: &Path) -> Option<i32> {
    let file = sock.with_extension("pid");
    let pid = std::fs::read_to_string(&file).ok()?.trim().parse::<i32>().ok()?;
    // (an older file does not name a server that is starting: a new process with that pid is another one, not waited for)
    let old = std::fs::metadata(&file).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d >= STARTS_WITHIN);
    serves(|| command_line(pid), || !old && just_started(pid), sock).then_some(pid)
}

fn command_line(pid: i32) -> String {
    std::fs::read(format!("/proc/{pid}/cmdline")).map(|b| String::from_utf8_lossy(&b).replace('\0', " ")).unwrap_or_default()
}

/// Whether `pid` is llama-server serving `sock`.
fn alive(pid: i32, sock: &Path) -> bool {
    serves(|| command_line(pid), || just_started(pid), sock)
}

/// How long a process may take, after its pid is known, to show its own command line.
const STARTS_WITHIN: Duration = Duration::from_secs(2);

/// A process just started does not show its own command line yet: its parent already has the pid, and for a moment the line is
/// its parent's, then empty (longer on a busy computer). Taken as a stranger then, a new server would lose its pid file and
/// nothing would end it any more. So while the process is that new, another line is asked for again.
fn serves(command_line: impl Fn() -> String, just_started: impl Fn() -> bool, sock: &Path) -> bool {
    let t0 = Instant::now();
    loop {
        // (asked before the line: one that stops being new in between is read once more)
        let new = just_started() && t0.elapsed() < STARTS_WITHIN;
        let cmd = command_line();
        // (a zombie has an empty command line)
        if cmd.contains("llama-server") && cmd.contains(&sock.display().to_string()) {
            return true;
        }
        if !new {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Whether `pid` started less than `STARTS_WITHIN` ago and has not ended (a zombie has).
fn just_started(pid: i32) -> bool {
    let read = |p: String| std::fs::read_to_string(p).unwrap_or_default();
    let stat = read(format!("/proc/{pid}/stat"));
    // (the name, between parentheses, may have any character; the state is the third field and the start the 22nd, proc(5))
    let rest: Vec<&str> = stat.rsplit_once(") ").map(|(_, r)| r.split_whitespace().collect()).unwrap_or_default();
    let (Some(state), Some(start)) = (rest.first(), rest.get(19).and_then(|s| s.parse::<f64>().ok())) else { return false };
    // SAFETY: sysconf takes no pointer.
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
    let up = read("/proc/uptime".into()).split_whitespace().next().and_then(|s| s.parse::<f64>().ok()).unwrap_or(f64::MAX);
    !matches!(*state, "Z" | "X") && up - start / ticks < STARTS_WITHIN.as_secs_f64()
}

/// The lock held while one engine run starts the server of a socket (flock on a file beside it: released when the
/// run ends, even if it crashes).
struct StartLock(
    // (held, never read: closing the file releases the lock)
    #[allow(dead_code)] std::fs::File,
);

impl StartLock {
    /// Takes the lock, waiting at most `limit` for a start under way in another run. `Ok(None)`: `ready` became true
    /// while waiting (the other run's server answers).
    fn acquire(sock: &Path, limit: Duration, ready: &dyn Fn() -> bool) -> Result<Option<StartLock>, String> {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        if let Some(dir) = sock.parent() {
            let _ = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir);
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(sock.with_extension("iniciando"))
            .map_err(|e| e.to_string())?;
        let t0 = Instant::now();
        loop {
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                return Ok(Some(StartLock(file)));
            }
            if ready() {
                return Ok(None);
            }
            if t0.elapsed() >= limit {
                return Err(tr("another start of the local model is still under way").to_string());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

/// The model servers this engine started end after this long without use (each engine run checks, except probes),
/// so their memory goes back to the GPU — the text model too: one started for the Kalango Cast's Director used to
/// live forever.
const OCIOSO: Duration = Duration::from_secs(10 * 60);

/// Marks a server as just used (next to its socket).
fn usado(sock: &Path) {
    touch_used(sock)
}

/// [`usado`]: the mark next to `sock`.
pub(crate) fn touch_used(sock: &Path) {
    // (never through a link planted at its name: `crate::motor::write_atomic`)
    let _ = crate::motor::write_atomic(&sock.with_extension("usado"), b"");
}

/// A server last used (or started) longer than `limit` ago.
fn idle(sock: &Path, limit: Duration) -> bool {
    let ultimo = std::fs::metadata(sock.with_extension("usado")).or_else(|_| std::fs::metadata(sock.with_extension("pid"))).and_then(|m| m.modified()).ok();
    ultimo.and_then(|t| t.elapsed().ok()).is_some_and(|e| e > limit)
}

/// Ends the servers that have been idle for `OCIOSO` — only those this engine started (their pid file, and the
/// process must be llama-server with that socket), never one answering a request, and never `keep` (the one this run
/// is about to use: ending it would only mean starting it again).
pub fn encerrar_ociosos(keep: Option<Kind>) {
    sweep(Kind::ALL.into_iter().filter(|k| Some(*k) != keep).map(Kind::socket));
}

/// [`encerrar_ociosos`] over these sockets.
fn sweep(socks: impl Iterator<Item = PathBuf>) {
    for sock in socks {
        let pidf = sock.with_extension("pid");
        if !pidf.exists() {
            continue;
        }
        let Some(pid) = server_pid(&sock) else {
            let _ = std::fs::remove_file(&pidf);
            continue;
        };
        if idle(&sock, OCIOSO) && !busy(&sock) {
            unsafe { libc::kill(pid, libc::SIGTERM) };
            let _ = std::fs::remove_file(&pidf);
            let _ = std::fs::remove_file(sock.with_extension("usado"));
        }
    }
}

/// Whether the server on `sock` is working on a request now (llama-server's /slots); unknown counts as not busy.
fn busy(sock: &Path) -> bool {
    let Ok((200, text)) = unix_request(sock, "GET", "/slots", "", Duration::from_secs(2)) else { return false };
    serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| v.as_array().cloned())
        .is_some_and(|slots| slots.iter().any(|s| s["is_processing"] == true))
}

/// Whether the server of `kind` answers now (without starting it).
pub fn running(kind: Kind) -> bool {
    healthy(&Endpoint::Unix(kind.socket()))
}

/// MemAvailable from /proc/meminfo, in KiB.
fn mem_available_kib() -> u64 {
    std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|m| m.lines().find(|l| l.starts_with("MemAvailable:")).and_then(|l| l.split_whitespace().nth(1)?.parse().ok()))
        .unwrap_or(u64::MAX)
}

/// Whether `need` more bytes fit while keeping a margin for the desktop (1 GiB plus the model's cache).
pub fn fits(need: u64) -> bool {
    mem_available_kib().saturating_mul(1024) > need.saturating_mul(2) + (1 << 30)
}

/// Before starting `kind`: when its files do not fit in the free memory, ends the other extra servers this engine
/// started (never the text model, which the agent always uses) — one heavy model at a time.
fn make_room(kind: Kind, on_status: &dyn Fn(&str)) {
    if fits(kind.size()) {
        return;
    }
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    for other in Kind::ALL.into_iter().filter(|k| *k != Kind::Text && *k != kind) {
        let sock = other.socket();
        let pidf = sock.with_extension("pid");
        let Some(pid) = std::fs::read_to_string(&pidf).ok().and_then(|s| s.trim().parse::<i32>().ok()) else { continue };
        if alive(pid, &sock) {
            on_status(&trf("little free memory: ending the {kind} model first", &[("kind", other.id().to_string())]));
            unsafe { kill(pid, 15) };
            let _ = std::fs::remove_file(&pidf);
            let _ = std::fs::remove_file(sock.with_extension("usado"));
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}

/// The token use, one JSON line per reply of the model ({"t", "tipo", "tokens", "tok_s", "modelo"}): the desktop's
/// "Tokens hoje" and "Modelo local" read it. A short line appended at once is never mixed with another engine's.
pub fn uso_path() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state"))
        .join("kalango/uso-tokens.jsonl")
}

/// Writes one reply's use (what was read and written, and how fast) to the log.
fn registrar_uso(modelo: &str, v: &Value) {
    if cfg!(test) {
        return;
    }
    let u = &v["usage"];
    let tokens = u["prompt_tokens"].as_u64().unwrap_or(0) + u["completion_tokens"].as_u64().unwrap_or(0);
    if tokens == 0 {
        return;
    }
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let mut linha = json!({"t": t, "tipo": "local", "tokens": tokens, "modelo": modelo});
    if let Some(s) = v["timings"]["predicted_per_second"].as_f64() {
        linha["tok_s"] = json!((s * 10.0).round() / 10.0);
    }
    let p = uso_path();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = f.write_all(format!("{linha}\n").as_bytes());
    }
}

/// Starts llama-server in the background, detached from this process (it serves later requests too), on the
/// Unix socket only. The whole context; --fit puts on the GPU as many layers and as much of the cache as the free
/// memory allows and leaves the rest on the CPU.
fn start_server(bin: &Path, model: &Path, projector: Option<&Path>, sock: &Path, ctx: u32, log_name: &str, decision: bool) -> Result<std::process::Child, String> {
    use std::os::unix::fs::PermissionsExt;
    let dir = sock.parent().ok_or("socket without folder")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(sock);
    let log = data_dir().join(log_name);
    let _ = std::fs::create_dir_all(data_dir());
    let out = std::fs::File::create(&log).map_err(|e| e.to_string())?;
    let launcher = server_launcher(bin);
    let mut cmd = kalango_proc::command(&launcher[0]);
    cmd.args(&launcher[1..]);
    cmd.args(["--model"]).arg(model)
        .arg("--host").arg(sock)
        .args(["--jinja", "--ctx-size", &ctx.to_string(), "--fit", "on", "--parallel", "1"])
        .stdin(Stdio::null()).stdout(out.try_clone().map_err(|e| e.to_string())?).stderr(out);
    if let Some(p) = projector {
        cmd.arg("--mmproj").arg(p);
    }
    if decision {
        // a decision prompt is evaluated in one batch (images and audio included)
        cmd.args(["--batch-size", &ctx.to_string(), "--ubatch-size", &ctx.to_string()]);
    }
    // its own session, so closing the terminal or the shell does not take the model down
    use std::os::unix::process::CommandExt;
    unsafe {
        cmd.pre_exec(|| {
            setsid();
            Ok(())
        });
    }
    cmd.spawn().map_err(|e| e.to_string())
}

/// The command line that starts the model server, before its own arguments: the server itself, or — for an engine that
/// the session's shell runs (it is then in kalango-shell.service, in session.slice, which the systemd-oomd does not
/// watch) with the person's systemd answering — `systemd-run --user --scope` making a scope of its own for it in
/// app.slice, as the shell does with every app. The model is the heaviest thing on the machine: under memory pressure
/// the oomd may end it (the next request starts it again), and a restart of the shell no longer ends it with the
/// shell's unit. Anywhere else (a test, a development session, kalango-fluxosd in the agents' slice) nothing changes.
/// The scope is `kalango-modelo-<the engine's pid>-<nanoseconds>.scope`.
fn server_launcher(bin: &Path) -> Vec<std::ffi::OsString> {
    let cgroup = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    let answers = std::env::var_os("XDG_RUNTIME_DIR").is_some_and(|d| {
        use std::os::unix::fs::FileTypeExt;
        std::fs::metadata(Path::new(&d).join("systemd/private")).is_ok_and(|m| m.file_type().is_socket())
    });
    let run = std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).map(|d| d.join("systemd-run")).find(|f| f.is_file()));
    let token = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0)
    );
    server_command(bin, &cgroup, answers, run.as_deref(), &token)
}

/// [`server_launcher`] with what it reads given: this process's `/proc/self/cgroup`, whether the person's systemd
/// answers at `$XDG_RUNTIME_DIR/systemd/private` (where systemd-run reaches it first), systemd-run's path.
pub fn server_command(bin: &Path, cgroup: &str, manager_answers: bool, run: Option<&Path>, token: &str) -> Vec<std::ffi::OsString> {
    let for_the_shell = cgroup.lines().filter_map(|l| l.strip_prefix("0::")).any(|p| p.trim_end().ends_with("/kalango-shell.service"));
    match run {
        Some(run) if for_the_shell && manager_answers => {
            let mut a: Vec<std::ffi::OsString> = vec![run.into()];
            a.extend(["--user", "--scope", "--quiet", "--collect", "--expand-environment=no", "--slice=app.slice"].map(Into::into));
            // (a name xdg-desktop-portal reads no app id from: it reads one only from app-…)
            a.push(format!("--unit=kalango-modelo-{token}.scope").into());
            a.push("--".into());
            a.push(bin.into());
            a
        }
        _ => vec![bin.into()],
    }
}

/// Function names in the API cannot contain dots: `arquivos.ler` ↔ `arquivos__ler`.
pub fn api_name(tool: &str) -> String {
    tool.replace('.', "__")
}

pub fn tool_name(api: &str) -> String {
    api.replace("__", ".")
}

/// The share of "yes" in the odds of a first word (`top_logprobs`: [{"token", "logprob"}]) that is "yes" or "no" (any
/// case, spaces around); None when neither is among them.
fn yes_share(top: &Value) -> Option<f64> {
    let odds = |word: &str| -> f64 {
        top.as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["token"].as_str().is_some_and(|k| k.trim().eq_ignore_ascii_case(word)))
            .filter_map(|t| t["logprob"].as_f64())
            .map(f64::exp)
            .sum()
    };
    let (yes, no) = (odds("yes"), odds("no"));
    (yes + no > 0.0).then(|| yes / (yes + no))
}

#[cfg(test)]
mod yes_tests {
    use serde_json::json;

    #[test]
    fn the_odds_of_yes_are_read_from_the_first_word() {
        let top = json!([{"token": "Yes", "logprob": (0.6f64).ln()}, {"token": " no", "logprob": (0.2f64).ln()},
            {"token": "NO", "logprob": (0.1f64).ln()}, {"token": "<think>", "logprob": (0.1f64).ln()}]);
        let p = super::yes_share(&top).unwrap();
        assert!((p - 0.6 / 0.9).abs() < 1e-9, "{p}");
        assert_eq!(super::yes_share(&json!([{"token": "Maybe", "logprob": -0.1}])), None);
        assert_eq!(super::yes_share(&json!(null)), None);
    }
}

#[cfg(test)]
mod context_tests {
    use super::{text_context, CONTEXT};

    #[test]
    fn a_summary_list_is_read_even_when_cut() {
        assert_eq!(super::list_items(r#"{"fatos": ["a", "b"]}"#), vec!["a", "b"]);
        assert_eq!(super::list_items(r#"{"fatos": ["mora em Natal", "armário 4817", "gosta de caf"#), vec!["mora em Natal", "armário 4817"]);
        assert!(super::list_items("We need to rewrite the summary").is_empty());
    }

    #[test]
    fn the_context_fits_the_memory() {
        const GIB: u64 = 1024 * 1024;
        assert_eq!(text_context(6 * GIB), 32_768);
        assert_eq!(text_context(16 * GIB - 1), 65_536);
        assert_eq!(text_context(32 * GIB), 131_072);
        assert_eq!(text_context(64 * GIB), CONTEXT);
        // (no /proc/meminfo: the smallest)
        assert_eq!(text_context(0), 32_768);
    }
}

#[cfg(test)]
mod idle_tests {
    use std::time::{Duration, SystemTime};

    /// A server just started is not idle, even with an old "used" mark of an earlier server beside its socket — the
    /// mark is renewed when it starts (19/11/2026: the vision server was ended 0.8 s into its first task).
    #[test]
    fn a_new_server_is_not_idle() {
        let dir = std::env::temp_dir().join(format!("kalango-ocioso-novo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("modelo-visao.sock");
        let old = std::fs::File::create(sock.with_extension("usado")).unwrap();
        old.set_modified(SystemTime::now() - Duration::from_secs(3600)).unwrap();
        drop(old);
        std::fs::write(sock.with_extension("pid"), "1").unwrap();
        assert!(super::idle(&sock, Duration::from_secs(600)), "the old mark alone makes it look idle");
        super::usado(&sock);
        assert!(!super::idle(&sock, Duration::from_secs(600)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A pid file that points to anything but that llama-server is dropped and the process is left alone.
    #[test]
    fn idle_cleanup_only_ends_its_own_servers() {
        let dir = std::env::temp_dir().join(format!("kalango-ocioso-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("modelo-audio.sock");
        let mut outro = kalango_proc::command("sleep").arg("30").spawn().unwrap();
        std::fs::write(sock.with_extension("pid"), outro.id().to_string()).unwrap();
        super::sweep([sock.clone()].into_iter());
        assert!(outro.try_wait().unwrap().is_none(), "another process was ended");
        assert!(!sock.with_extension("pid").exists());
        outro.kill().unwrap();
        let _ = outro.wait();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The text server this engine started ends when idle like the others (it used to live forever); one used a
    /// moment ago stays.
    #[test]
    fn an_idle_text_server_ends_too() {
        use std::os::unix::process::CommandExt;
        let dir = tempfile::tempdir().unwrap();
        let start = |name: &str, age: u64| {
            let sock = dir.path().join(name);
            let c = kalango_proc::command("sleep").arg0(format!("llama-server --host {}", sock.display())).arg("30").spawn().unwrap();
            std::fs::write(sock.with_extension("pid"), c.id().to_string()).unwrap();
            let mark = std::fs::File::create(sock.with_extension("usado")).unwrap();
            mark.set_modified(SystemTime::now() - Duration::from_secs(age)).unwrap();
            (sock, c)
        };
        let (idle_sock, mut idle) = start("modelo.sock", 3600);
        let (fresh_sock, mut fresh) = start("modelo-visao.sock", 5);
        super::sweep([idle_sock.clone(), fresh_sock.clone()].into_iter());
        let t0 = std::time::Instant::now();
        while idle.try_wait().unwrap().is_none() && t0.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(idle.try_wait().unwrap().is_some(), "the idle text server is still running");
        assert!(!idle_sock.with_extension("pid").exists());
        assert!(fresh.try_wait().unwrap().is_none(), "a server used a moment ago was ended");
        assert!(fresh_sock.with_extension("pid").exists());
        fresh.kill().unwrap();
        let _ = fresh.wait();
    }
}

#[cfg(test)]
mod start_tests {
    use std::os::unix::process::CommandExt;
    use std::time::{Duration, Instant};

    /// One start at a time: a second run waits for the lock, and gets it once the first is done.
    #[test]
    fn a_start_under_way_holds_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("kalango/modelo.sock");
        let first = super::StartLock::acquire(&sock, Duration::from_secs(1), &|| false).unwrap().unwrap();
        let t0 = Instant::now();
        let second = super::StartLock::acquire(&sock, Duration::from_millis(600), &|| false);
        assert!(second.is_err(), "two starts at once");
        assert!(t0.elapsed() >= Duration::from_millis(600));
        // (the server of the first run answering ends the wait at once)
        assert!(matches!(super::StartLock::acquire(&sock, Duration::from_secs(5), &|| true), Ok(None)));
        drop(first);
        assert!(super::StartLock::acquire(&sock, Duration::from_millis(100), &|| false).unwrap().is_some());
    }

    /// A process just started shows its parent's command line, then none, then its own: it is waited for, and only then.
    #[test]
    fn a_command_line_not_there_yet_is_waited_for() {
        let sock = std::path::Path::new("/run/modelo.sock");
        let asked = std::cell::Cell::new(0);
        let late = || {
            asked.set(asked.get() + 1);
            ["kalango-agente mcp ", "", "", "llama-server --host /run/modelo.sock "][asked.get().min(4) - 1].to_string()
        };
        assert!(super::serves(late, || true, sock));
        assert_eq!(asked.replace(0), 4);
        assert!(!super::serves(late, || false, sock));
        assert_eq!(asked.get(), 1, "it ended, or is not new: nothing to wait for");
        let t0 = Instant::now();
        assert!(!super::serves(String::new, || t0.elapsed() < Duration::from_secs(20), sock));
        assert!(t0.elapsed() < Duration::from_secs(10), "never for long");
    }

    /// The sweep of another run leaves the pid file of a server that has just started; one that ended is seen as ended at
    /// once, though its process is not collected yet.
    #[test]
    fn a_server_just_started_keeps_its_pid_file() {
        let dir = tempfile::tempdir().unwrap();
        for n in 0..200 {
            let sock = dir.path().join(format!("modelo-{n}.sock"));
            let mut server = kalango_proc::command("sleep").arg0(format!("llama-server --host {}", sock.display())).arg("30").spawn().unwrap();
            let pid = server.id() as i32;
            std::fs::write(sock.with_extension("pid"), pid.to_string()).unwrap();
            super::sweep([sock.clone()].into_iter());
            assert!(sock.with_extension("pid").exists(), "start {n}");
            assert!(super::just_started(pid));
            server.kill().unwrap();
            let t0 = Instant::now();
            while super::just_started(pid) {
                assert!(t0.elapsed() < Duration::from_secs(1), "ended, not collected: not a new one");
            }
            assert!(!super::alive(pid, &sock));
            server.wait().unwrap();
            assert!(!super::just_started(pid));
        }
        assert!(!super::just_started(1), "this computer's first process is not new");
    }

    /// An old pid file whose pid now belongs to a new process of another kind goes at once: no wait for each such file.
    #[test]
    fn an_old_pid_file_is_not_waited_for() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("modelo.sock");
        let file = sock.with_extension("pid");
        let mut other = kalango_proc::command("sleep").arg("30").spawn().unwrap();
        std::fs::write(&file, other.id().to_string()).unwrap();
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(std::time::SystemTime::now() - Duration::from_secs(60)).unwrap();
        let t0 = Instant::now();
        super::sweep([sock].into_iter());
        let took = t0.elapsed();
        assert!(super::just_started(other.id() as i32), "control: the process is new");
        other.kill().unwrap();
        other.wait().unwrap();
        assert!(!file.exists());
        assert!(took < Duration::from_millis(500), "{took:?}");
    }

    /// The pid file names a server of this socket only while that llama-server runs.
    #[test]
    fn a_pid_file_is_trusted_only_for_its_server() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("modelo-omni.sock");
        let mut server = kalango_proc::command("sleep").arg0(format!("llama-server --host {}", sock.display())).arg("30").spawn().unwrap();
        let mut other = kalango_proc::command("sleep").arg("30").spawn().unwrap();
        std::fs::write(sock.with_extension("pid"), server.id().to_string()).unwrap();
        assert_eq!(super::server_pid(&sock), Some(server.id() as i32));
        assert!(!super::alive(other.id() as i32, &sock));
        assert!(!super::alive(server.id() as i32, &dir.path().join("outro.sock")));
        std::fs::write(sock.with_extension("pid"), other.id().to_string()).unwrap();
        assert_eq!(super::server_pid(&sock), None);
        for c in [&mut server, &mut other] {
            c.kill().unwrap();
            c.wait().unwrap();
        }
        std::fs::write(sock.with_extension("pid"), server.id().to_string()).unwrap();
        assert_eq!(super::server_pid(&sock), None, "a server that ended");
    }

    /// Waiting ends when the process ends, or after the limit while it still runs.
    #[test]
    fn waiting_ends_on_stop_or_limit() {
        let ep = super::Endpoint::Unix(std::path::PathBuf::from("/nonexistent/kalango-teste.sock"));
        assert!(matches!(super::wait_ready(&ep, Duration::from_secs(5), || false), super::Ready::Stopped));
        let t0 = Instant::now();
        assert!(matches!(super::wait_ready(&ep, Duration::from_millis(500), || true), super::Ready::Late));
        assert!(t0.elapsed() < Duration::from_secs(3));
    }
}

#[cfg(test)]
mod confidence_tests {
    use super::Confidence;
    use serde_json::json;

    #[test]
    fn confidence_from_token_probabilities() {
        let v = json!({"content": [{"token": "B", "logprob": 0.0}, {"token": "om", "logprob": (0.5_f64).ln()}]});
        let c = Confidence::from_logprobs(&v).unwrap();
        assert!((c.mean_prob - 0.75).abs() < 1e-9);
        assert!((c.mean_logprob - (0.5_f64).ln() / 2.0).abs() < 1e-9);
        assert!((c.min_prob - 0.5).abs() < 1e-9);
        let j = c.to_json();
        assert_eq!(j["confianca"], 0.75);
        assert_eq!(j["prob_minima"], 0.5);
        assert_eq!(j["logprob_medio"], -0.3466);
        assert_eq!(j["tokens"], 2);
        assert_eq!(j["cortada"], false);
    }

    #[test]
    fn a_transcription_has_a_budget_from_the_audio_length() {
        let wav = |secs: u32| {
            let n = 16_000 * secs * 2;
            let mut b = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
            b.extend_from_slice(&16u32.to_le_bytes());
            b.extend_from_slice(&[1, 0, 1, 0]);
            b.extend_from_slice(&16_000u32.to_le_bytes());
            b.extend_from_slice(&32_000u32.to_le_bytes());
            b.extend_from_slice(&[2, 0, 16, 0]);
            b.extend_from_slice(b"data");
            b.extend_from_slice(&n.to_le_bytes());
            b.resize(b.len() + n as usize, 0);
            b
        };
        assert_eq!(super::wav_seconds(&wav(4)), Some(4.0));
        assert_eq!(super::transcription_budget(&wav(4)), 72);
        assert_eq!(super::transcription_budget(&wav(1)), 48);
        assert_eq!(super::transcription_budget(&wav(600)), 4096);
        // (not a WAV: a fixed budget)
        assert_eq!(super::wav_seconds(b"ID3 not a wav"), None);
        assert_eq!(super::transcription_budget(b"x"), 1024);
        // a header that claims more data than there is counts what is there
        let mut cut = wav(4);
        cut.truncate(44 + 32_000);
        assert_eq!(super::wav_seconds(&cut), Some(1.0));
    }

    #[test]
    fn no_tokens_no_confidence() {
        assert_eq!(Confidence::from_logprobs(&json!({"content": []})), None);
        assert_eq!(Confidence::from_logprobs(&json!(null)), None);
        // (a server without probabilities, or odd values: nothing is made up)
        assert_eq!(Confidence::from_logprobs(&json!({"content": [{"token": "a"}]})), None);
        let c = Confidence::from_logprobs(&json!({"content": [{"logprob": "x"}, {"logprob": -1.0}]})).unwrap();
        assert!((c.mean_prob - (-1.0_f64).exp()).abs() < 1e-9);
    }
}

#[cfg(test)]
mod server_tests {
    use super::{main_checkout, worktree_main};
    use std::path::PathBuf;

    /// From a git worktree the model server is found where the main checkout built it (`poc/setup-deps.sh`).
    #[test]
    fn a_worktree_finds_the_main_checkouts_server() {
        assert_eq!(worktree_main("gitdir: /src/kalangoos/.git/worktrees/agentes\n"), Some(PathBuf::from("/src/kalangoos")));
        assert_eq!(worktree_main("gitdir: relative/x\n"), None);
        assert_eq!(worktree_main(""), None);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".git"), "gitdir: /src/kalangoos/.git/worktrees/agentes\n").unwrap();
        assert_eq!(main_checkout(dir.path()), Some(PathBuf::from("/src/kalangoos")));
        std::fs::create_dir_all(dir.path().join("plain/.git")).unwrap();
        assert_eq!(main_checkout(&dir.path().join("plain")), None, "a main checkout is no worktree");
    }
}

#[cfg(test)]
mod catalogue_tests {
    #[test]
    fn a_model_is_called_by_its_catalogue_id_and_the_persons_file_by_no_name() {
        for (file, id) in [(super::DEFAULT_MODEL, "lfm3-1.7b"), (super::VISION_MODEL, "lfm3-vl-2b"), (super::AUDIO_MODEL, "lfm3-audio-2b")] {
            assert_eq!(super::catalogue_name(file.strip_suffix(".gguf").unwrap()), id);
        }
        for theirs in ["ajuste-da-empresa-da-ana", "lfm3-1.7b", "LFM3", ""] {
            assert_eq!(super::catalogue_name(theirs), "modelo local");
        }
    }
}

#[cfg(test)]
mod descriptor_tests {
    use std::os::unix::fs::PermissionsExt;

    /// Runs alone, in the process `nothing_the_engine_was_started_with_reaches_its_long_lived_children` starts with a
    /// descriptor of its own left open: what each child of the engine has open is written in the test's folder.
    #[test]
    #[ignore = "run by nothing_the_engine_was_started_with_reaches_its_long_lived_children"]
    fn children_say_what_they_have_open() {
        let dir = std::path::PathBuf::from(std::env::var_os("XDG_DATA_HOME").unwrap());
        let server = dir.join("server");
        std::fs::write(&server, "#!/bin/sh\nexec ls -l /proc/self/fd\n").unwrap();
        std::fs::set_permissions(&server, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut child = super::start_server(&server, &dir.join("m.gguf"), None, &dir.join("run/m.sock"), 512, "server.log", false).unwrap();
        assert!(child.wait().unwrap().success());
        std::fs::copy(super::data_dir().join("server.log"), dir.join("server.txt")).unwrap();
        // the same for a connector (it is started through kalangod, here a script that only lists and ends)
        let _ = crate::conectores::Conector::abrir(&dir.join("teste.toml"));
    }

    #[test]
    fn nothing_the_engine_was_started_with_reaches_its_long_lived_children() {
        let dir = tempfile::tempdir().unwrap();
        let kalangod = dir.path().join("kalangod");
        std::fs::write(&kalangod, format!("#!/bin/sh\nls -l /proc/self/fd > {}/connector.txt\n", dir.path().display())).unwrap();
        std::fs::set_permissions(&kalangod, std::fs::Permissions::from_mode(0o700)).unwrap();
        let held = std::sync::Arc::new(std::fs::File::create(dir.path().join("SOMEONES-LOCK")).unwrap().into());
        let mut engine = kalango_proc::command(std::env::current_exe().unwrap());
        engine.args(["--ignored", "--exact", "modelo::descriptor_tests::children_say_what_they_have_open"])
            .env("XDG_DATA_HOME", dir.path()).env("XDG_RUNTIME_DIR", dir.path()).env("HOME", dir.path()).env("KALANGOD_BIN", &kalangod);
        kalango_proc::pass(&mut engine, held);
        let out = engine.output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
        for child in ["server.txt", "connector.txt"] {
            let open = std::fs::read_to_string(dir.path().join(child)).unwrap();
            assert!(open.contains("/proc/"), "{child}: {open}");
            assert!(!open.contains("SOMEONES-LOCK"), "{child} holds what the engine was started with: {open}");
        }
    }
}

#[cfg(test)]
mod scope_tests {
    use super::server_command;
    use std::path::Path;

    #[test]
    fn the_shells_model_server_gets_a_scope_of_its_own_in_app_slice() {
        let bin = Path::new("/usr/lib/kalango/llama-server");
        let run = Some(Path::new("/usr/bin/systemd-run"));
        let shell = "0::/user.slice/user-1000.slice/user@1000.service/session.slice/kalango-shell.service\n";
        let argv: Vec<String> = server_command(bin, shell, true, run, "42").iter().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(
            argv,
            [
                "/usr/bin/systemd-run",
                "--user",
                "--scope",
                "--quiet",
                "--collect",
                "--expand-environment=no",
                "--slice=app.slice",
                "--unit=kalango-modelo-42.scope",
                "--",
                "/usr/lib/kalango/llama-server"
            ]
        );
        // anywhere else the server as it is: no systemd answering, no systemd-run, the agents' slice, a development
        // session
        let alone = vec![std::ffi::OsString::from(bin)];
        assert_eq!(server_command(bin, shell, false, run, "42"), alone);
        assert_eq!(server_command(bin, shell, true, None, "42"), alone);
        let agents = "0::/user.slice/user-1000.slice/user@1000.service/kalango-agentes.slice/kalango-fluxosd.service\n";
        assert_eq!(server_command(bin, agents, true, run, "42"), alone);
        let dev = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/vte-spawn-1.scope\n";
        assert_eq!(server_command(bin, dev, true, run, "42"), alone);
        // (and this very test, wherever it runs: never systemd-run against the real systemd)
        let own = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
        assert_eq!(server_command(bin, &own, true, run, "42"), alone);
    }

    #[test]
    fn the_server_starts_through_the_launcher() {
        let src = include_str!("modelo.rs");
        let start = &src[src.find("fn start_server(").unwrap()..];
        let start = &start[..start.find("\n}\n").unwrap()];
        assert!(start.contains("let launcher = server_launcher(bin);") && start.contains("kalango_proc::command(&launcher[0])"), "{start}");
        assert!(!start.contains("command(bin)"), "{start}");
    }
}
