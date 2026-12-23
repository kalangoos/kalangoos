//! Aprovações pendentes e concessões do nível total.
//!
//! A aprovação é presencial: vem de `kalangod aprovar <id>` num terminal do usuário ou da tela de aprovação do
//! sistema (`kalango-aprovacao`, uma superfície do compositor que nenhum agente desenha). Um agente não consegue
//! aprovar a si mesmo: o aprovador precisa ser outro processo, do mesmo usuário ou root, fora do cgroup dos agentes,
//! e ter terminal de controle ou ser um aprovador gráfico confiável (executável listado na configuração, de dono root
//! e sem escrita para grupo ou outros — um agente não consegue trocá-lo nem se passar por ele, porque o caminho do
//! executável vem do kernel).

use kalango_i18n::{tr, trf};
use crate::peer::Peer;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize)]
pub struct Pending {
    pub id: u64,
    pub tool: String,
    pub level: String,
    pub args: Value,
    pub caller: String,
    pub uid: u32,
    pub pid: i32,
    pub reason: String,
    /// O que a ferramenta faz, efeito e se é reversível: o que a tela de aprovação mostra.
    pub descricao: String,
    pub efeito: String,
    pub reversivel: bool,
    pub criado: u64,
    pub prazo_s: u64,
    /// the caller's executable, as the kernel reports it ("always" answers are tied to it)
    pub exe: String,
    #[serde(skip)]
    pub decision: Option<bool>,
    /// A change to files that run at the person's next login (`startup.rs`): which ones and the exact diff, for the
    /// approval screen.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub startup: Option<Value>,
    /// The agent's conversation read from outside (a page, a file, a note) and this may have come from it: the screen
    /// says so, and "always" is refused (`FromOutside`).
    pub de_fora: bool,
    /// "Always" is refused for this request (the screen shows no such button): each change to a startup file is
    /// seen before it happens.
    pub no_always: bool,
    /// What the approval screen shows for a request that is not a tool call as such: a folder an agent asks its
    /// commands to write in (level "pasta": path, summary, first entries) or a command that installs for the person
    /// (level "instalar": where it writes and why).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cartao: Option<Value>,
    /// The second way to refuse that the card offers, as `wait_change` gives it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub second_action: Option<SecondAction>,
}

/// What the person may do along with a refusal: the card covers the whole screen, so a program that asks again at each
/// refusal would keep everything else, "Parar" included, out of reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecondAction {
    /// Refuse whatever asks from outside the agents' engine, for `REFUSE_OUTSIDE`.
    RefuseOutside,
    /// End the run of the engine that asked, as "Parar" does.
    StopAgent,
}

/// After a refusal, or a request nobody answered, the next card of a program outside the agents' engine waits this long:
/// the screen is free meanwhile, "Parar" included.
const GAP: Duration = Duration::from_secs(3);
/// The second refusal to programs from outside within this time makes the next card offer `SecondAction::RefuseOutside`.
const INSISTING: Duration = Duration::from_secs(120);
/// How long `SecondAction::RefuseOutside` lasts.
pub const REFUSE_OUTSIDE: Duration = Duration::from_secs(600);
/// Where the end of it is kept, beside the "always" answers: the service starting again does not cut it short.
const REFUSING_FILE: &str = "aprovacoes-recusar-fora.json";

thread_local! {
    /// Whether whoever asks on this thread is the agents' engine (`AsEngine`); unsaid, it is a program from outside.
    static ENGINE: std::cell::Cell<Engine> = const { std::cell::Cell::new(Engine::No) };
    static FROM_OUTSIDE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static ASKER: std::cell::RefCell<Option<Asker>> = const { std::cell::RefCell::new(None) };
}

/// While it lives, every request for approval made on this thread is of a conversation that read from outside: a call
/// runs whole on its connection's thread (`server::dispatch`), so whatever asks in it — the level, a startup file, the
/// screen's session, an install, a screen added later — carries the mark, with no way to forget it.
pub struct FromOutside(bool);

/// The log line of a pending request, on one line: the caller, the tool and the reason with its values written safe
/// (`safe_text`) — a line break in them would write a line of its own in the log.
fn pending_line(p: &Pending, id: u64) -> String {
    trf("approval #{id} pending: {caller} asks for {tool} ({reason}) — `kalangod aprovar {id}` or `kalangod negar {id}`", &[("id", id.to_string()), ("caller", kalango_i18n::safe_text(&p.caller)), ("tool", kalango_i18n::safe_text(&p.tool)), ("reason", kalango_i18n::safe_text(&p.reason))])
}

/// The log line of a request dropped because its asker left, on one line as `pending_line`.
fn gone_line(p: &Pending) -> String {
    format!("{} ({})", gone_text(), kalango_i18n::safe_text(&format!("{}: {}", p.caller, p.tool)))
}

impl FromOutside {
    pub fn during(read: bool) -> FromOutside {
        FromOutside(FROM_OUTSIDE.replace(read))
    }

    /// Whether this thread's request is of such a conversation: what asks on another thread takes it along.
    pub fn now() -> bool {
        FROM_OUTSIDE.get()
    }
}

impl Drop for FromOutside {
    fn drop(&mut self) {
        FROM_OUTSIDE.set(self.0);
    }
}

/// While it lives, whether every request made on this thread is of the agents' engine (as `FromOutside`). The server says
/// it from what the kernel reports of the program, never from what the program says.
pub struct AsEngine(Engine);

/// What the program that asks is, for the pace of its cards. Any program can start our engine again and again with a request
/// of its own: only the person's interface and the engine it started are free of `GAP` and of `SecondAction::RefuseOutside`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    No,
    /// Our engine, started by something else (a routine, or any program): its card can stop it, and it waits as the others do.
    Other,
    /// Our engine, started by the person's interface.
    Hers,
    /// The person's interface itself: what she does in Settings or in the Timeline. Its card offers no way to stop it.
    Interface,
    /// kalangod itself, about something it has to tell her: never refused for her, whatever she refuses from outside.
    Kalangod,
}

impl Engine {
    /// The person is behind the request, not a program from outside.
    fn hers(self) -> bool {
        matches!(self, Engine::Hers | Engine::Interface | Engine::Kalangod)
    }

    /// The card may offer to stop who asks.
    fn stops(self) -> bool {
        matches!(self, Engine::Hers | Engine::Other)
    }
}

impl AsEngine {
    pub fn during(engine: Engine) -> AsEngine {
        AsEngine(ENGINE.replace(engine))
    }
}

impl Drop for AsEngine {
    fn drop(&mut self) {
        ENGINE.set(self.0);
    }
}

#[derive(Default)]
struct Inner {
    next: u64,
    pending: HashMap<u64, Pending>,
    /// who waits for each of them
    askers: HashMap<u64, Asker>,
    /// muda a cada pedido novo ou decidido (para quem espera mudanças)
    generation: u64,
    /// uid → the full-level grants, each with the request whose click opened it and when it ends: one taken back (its
    /// asker left) leaves the others as they were
    total_grants: HashMap<u32, Vec<(u64, Instant)>>,
    /// "always" answers: the same agent asking for the same system action with the same arguments is not asked again
    standing: Vec<Standing>,
    /// requests answered "always" whose asker keeps the answer itself (a project folder), not as a standing answer
    always: std::collections::HashSet<u64>,
    /// the requests made by the agents' engine or by the person's interface
    engines: HashMap<u64, Engine>,
    /// uid → until when the cards of programs from outside wait (`GAP`)
    quiet: HashMap<u32, Instant>,
    /// request → until when its card is not shown
    waits: HashMap<u64, Instant>,
    /// request → how long `waits` keeps it off the screen: it does not count against the request
    held: HashMap<u64, Duration>,
    /// uid → the latest refusals to programs from outside (`INSISTING`)
    refusals: HashMap<u32, Vec<Instant>>,
    /// the same, of the person's interface
    own_refusals: HashMap<u32, Vec<Instant>>,
    /// uid → until when (unix time) whatever asks from outside is refused (`REFUSE_OUTSIDE`)
    refusing: BTreeMap<u32, u64>,
}

/// An "always" answer from the person (system level only; the total level is always temporary). It covers one
/// exact request: the same executable (as the kernel reports it), tool and arguments.
#[derive(Debug, Clone, Serialize, serde::Deserialize, PartialEq)]
pub struct Standing {
    pub uid: u32,
    pub exe: String,
    pub tool: String,
    /// canonical JSON of the arguments
    pub args: String,
    pub criado: u64,
    /// for packages, the repository each one came from when the person answered
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sources: BTreeMap<String, String>,
}

impl Standing {
    /// Whether the packages come from where they came. One that was not there (an update of everything) may come from any
    /// of those repositories. (An answer from before this was kept: only from Ubuntu's.)
    fn same_sources(&self, now: &BTreeMap<String, String>) -> bool {
        now.iter().all(|(name, from)| match self.sources.get(name) {
            Some(then) => then == from,
            None => from == "ubuntu" || self.sources.values().any(|s| s == from),
        })
    }
}

#[derive(Default)]
pub struct Approvals {
    inner: Mutex<Inner>,
    cv: Condvar,
    /// where the "always" answers are kept (none in memory-only use)
    store: Option<PathBuf>,
}

fn canonical(v: &Value) -> String {
    // serde_json keeps maps sorted (no preserve_order): the same arguments give the same text
    v.to_string()
}

pub enum Outcome {
    Approved,
    Denied,
    Timeout,
    /// who asked left before an answer (`Asker`): the person let nothing expire, and it is recorded as it was
    Gone,
    /// the person chose to refuse whatever asks from outside the agents' engine for a while (`REFUSE_OUTSIDE`)
    Refused,
    /// too large for a person to review (`MAX_REVIEW_BYTES`): nobody was asked
    TooLarge,
}

/// The most a request may weigh, serialized as the approval screen receives it. A person reviews a request whole —
/// no screen cuts it, and "Allow" waits until its end was seen —, which a megabyte of arguments would make a chore
/// nobody does: a larger one is refused before anyone is asked, and the agent is told to split it.
pub const MAX_REVIEW_BYTES: usize = 64 * 1024;

/// Whether a request is past what a person can review (`MAX_REVIEW_BYTES`).
pub fn too_large_to_review(p: &Pending) -> bool {
    serde_json::to_vec(p).map_or(true, |v| v.len() > MAX_REVIEW_BYTES)
}

/// What the record and the log say of a request whose asker left.
pub fn gone_text() -> &'static str {
    tr("whoever asked left before the answer")
}

/// What a program from outside is told while the person refuses them all.
pub fn refused_text() -> &'static str {
    tr("the person chose to refuse requests from outside programs for a few minutes: nobody was asked and nothing was done; do not try again now")
}

/// What the caller is told of a request too large to review.
pub fn too_large_text() -> String {
    trf("this action is too large for the person to review (over {n} KiB): nothing was asked and nothing was done; split it into smaller actions", &[("n", (MAX_REVIEW_BYTES / 1024).to_string())])
}

/// Whoever asked, for as long as their request waits: an approval is only worth something while they are there. One who
/// left — she pressed "Parar", the agent crashed — takes the request along, or a card approved later would do what was
/// already stopped.
///
/// The connection says it first: kalangod's answer has nowhere to go once the other side hung up or closed its writing
/// side (our clients keep theirs open while they wait; `kalangod mcp` closes it when the agent behind it is gone). The
/// process, its pid with its start time, is the second check, for a connection that another process inherited. The
/// program is the third: a process that became another program (`exec` keeps pid and start time) is not the one the card
/// names.
#[derive(Clone)]
pub struct Asker(std::sync::Arc<dyn Fn() -> Presence + Send + Sync>);

/// What is known of who asked, at one moment.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Presence {
    There,
    /// Stopped ("Pausar agentes"): the request stays, but is not approved meanwhile. A stopped `kalangod mcp` cannot see
    /// that the agent behind it ended, so its open connection says nothing until it runs again.
    Paused,
    Gone,
}

impl Asker {
    /// The one at the other end of a connection just accepted: the start time is taken now, not when they ask, so a pid
    /// given to another process meanwhile is not taken for theirs.
    pub fn connected(stream: &std::os::unix::net::UnixStream, pid: i32) -> std::io::Result<Asker> {
        let (stream, start, program) = (stream.try_clone()?, crate::peer::start_time(pid), crate::peer::program(pid));
        Ok(Asker(std::sync::Arc::new(move || {
            let here = !hung_up(&stream) && !crate::peer::says_nobody_behind(pid) && same_process(pid, start) && crate::peer::program(pid) == program;
            match here {
                false => Presence::Gone,
                true if crate::peer::stopped(pid) => Presence::Paused,
                true => Presence::There,
            }
        })))
    }

    /// kalangod itself, for the one thing it asks on its own: whether to undo what went beyond what was approved. That is
    /// for the person to say whether or not the agent that did it is still there, and approving it gives the agent nothing.
    pub fn kalangod() -> Asker {
        Asker(std::sync::Arc::new(|| Presence::There))
    }

    #[cfg(test)]
    pub fn new(there: impl Fn() -> bool + Send + Sync + 'static) -> Asker {
        Asker(std::sync::Arc::new(move || if there() { Presence::There } else { Presence::Gone }))
    }

    fn presence(&self) -> Presence {
        (self.0)()
    }

    fn there(&self) -> bool {
        self.presence() != Presence::Gone
    }

    /// While the returned value lives, every request for approval made on this thread is theirs (as `FromOutside`).
    pub fn during(self) -> Asking {
        Asking(ASKER.replace(Some(self)))
    }
}

/// See `Asker::during`.
pub struct Asking(Option<Asker>);

impl Drop for Asking {
    fn drop(&mut self) {
        ASKER.set(self.0.take());
    }
}

/// The process of that pid is still the one that started then (one already gone when it was first looked at is gone).
fn same_process(pid: i32, start: Option<u64>) -> bool {
    start.is_some() && crate::peer::start_time(pid) == start
}

/// The other side closed the connection, or its writing side. A question that cannot be asked counts as closed.
fn hung_up(s: &std::os::unix::net::UnixStream) -> bool {
    use std::os::fd::AsRawFd;
    let mut p = libc::pollfd { fd: s.as_raw_fd(), events: libc::POLLRDHUP, revents: 0 };
    loop {
        // SAFETY: one valid pollfd, of a descriptor that `s` keeps open
        match unsafe { libc::poll(&mut p, 1, 0) } {
            0 => return false,
            -1 if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted => {}
            _ => return true,
        }
    }
}

fn recent(refusals: &HashMap<u32, Vec<Instant>>, uid: u32) -> usize {
    refusals.get(&uid).map_or(0, |v| v.iter().filter(|t| t.elapsed() < INSISTING).count())
}

impl Inner {
    /// Takes a request off the list, with what is kept of it. True if it had been answered "always".
    fn take(&mut self, id: u64) -> bool {
        self.pending.remove(&id);
        self.askers.remove(&id);
        self.engines.remove(&id);
        self.held.remove(&id);
        self.waits.remove(&id);
        self.generation += 1;
        self.always.remove(&id)
    }

    /// The cards of programs from outside wait `GAP` from now; what is already asked gets that time back.
    fn hold(&mut self, uid: u32) {
        let now = Instant::now();
        let end = now + GAP;
        self.quiet.insert(uid, end);
        let waiting: Vec<u64> = self.pending.values().filter(|p| p.uid == uid && p.decision.is_none() && !self.hers(p.id)).map(|p| p.id).collect();
        for id in waiting {
            self.wait_until(id, end);
        }
        self.generation += 1;
    }

    /// The card of the request is not shown before `end`; the request gets that time back.
    fn wait_until(&mut self, id: u64, end: Instant) {
        let now = Instant::now();
        let from = self.waits.get(&id).copied().unwrap_or(now).max(now);
        self.keep(id, end.saturating_duration_since(from));
        self.waits.insert(id, end);
    }

    /// Whether the card of the request is the one on the screen: the first of those not waiting. One behind it that ends or
    /// is taken back disturbs nobody, and must not take away the card she is reading.
    fn on_screen(&self, id: u64) -> bool {
        let Some(uid) = self.pending.get(&id).map(|p| p.uid) else { return false };
        let shown = |p: &&Pending| p.uid == uid && p.decision.is_none() && !self.waits.contains_key(&p.id);
        self.pending.values().filter(shown).map(|p| p.id).min() == Some(id)
    }

    /// How many cards from outside were lately on the screen for nothing.
    fn lately(&self, uid: u32) -> usize {
        recent(&self.refusals, uid)
    }

    /// Whether the person's own engine made the request.
    fn hers(&self, id: u64) -> bool {
        self.engines.get(&id).is_some_and(|e| e.hers())
    }

    /// One more card on the screen for nothing: refused, or taken back by who asked. Our engine, started by her, does not count.
    fn insisted(&mut self, id: u64, uid: u32) {
        let of = match self.engines.get(&id) {
            Some(Engine::Hers | Engine::Kalangod) => return,
            Some(Engine::Interface) => &mut self.own_refusals,
            _ => &mut self.refusals,
        };
        let lately = of.entry(uid).or_default();
        lately.retain(|t| t.elapsed() < INSISTING);
        lately.push(Instant::now());
    }

    /// The request stays off the screen for that much longer.
    fn keep(&mut self, id: u64, more: Duration) {
        let held = self.held.entry(id).or_default();
        let before = held.as_secs_f64().ceil() as u64;
        *held += more;
        let after = held.as_secs_f64().ceil() as u64;
        if let Some(p) = self.pending.get_mut(&id) {
            p.prazo_s += after - before;
        }
    }

    /// Lets the cards show whose wait is over. True when there was one: whoever waits for changes has to look again.
    fn release(&mut self) -> bool {
        let (now, had) = (Instant::now(), self.waits.len());
        self.quiet.retain(|_, end| *end > now);
        self.waits.retain(|_, end| *end > now);
        let over = self.waits.len() < had;
        if over {
            self.generation += 1;
        }
        over
    }

    /// How long until `release` has something to do.
    fn next_release(&self) -> Duration {
        let now = Instant::now();
        self.waits.values().map(|end| end.saturating_duration_since(now)).min().unwrap_or(Duration::MAX)
    }

    /// Until when (unix time) the person refuses whatever asks from outside. (An end further away than the whole time, the
    /// clock having been set back, is not one she chose.)
    fn refusing_until(&self, uid: u32) -> Option<u64> {
        let now = crate::timeline::now();
        self.refusing.get(&uid).copied().filter(|end| *end > now && *end - now <= REFUSE_OUTSIDE.as_secs())
    }

    /// The second way to refuse that the card of this request offers.
    fn second_action(&self, p: &Pending) -> Option<SecondAction> {
        let stop = self.engines.get(&p.id).filter(|e| e.stops()).map(|_| SecondAction::StopAgent);
        if self.hers(p.id) {
            return stop;
        }
        if self.lately(p.uid) >= 2 { Some(SecondAction::RefuseOutside) } else { stop }
    }

    /// Who made the request, now (a request with nobody behind it has nobody).
    fn asker(&self, id: u64) -> Presence {
        self.askers.get(&id).map_or(Presence::Gone, Asker::presence)
    }
}

impl Approvals {
    /// With the "always" answers kept in `state_dir/aprovacoes-sempre.json`.
    pub fn open(state_dir: &std::path::Path) -> Approvals {
        let store = state_dir.join("aprovacoes-sempre.json");
        let standing: Vec<Standing> = std::fs::read_to_string(&store).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let refusing = std::fs::read_to_string(store.with_file_name(REFUSING_FILE)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        Approvals { inner: Mutex::new(Inner { standing, refusing, ..Default::default() }), cv: Condvar::new(), store: Some(store) }
    }

    /// Until when (unix time) the person refuses whatever asks from outside the agents' engine.
    pub fn refusing_until(&self, uid: u32) -> Option<u64> {
        self.inner.lock().unwrap().refusing_until(uid)
    }

    /// "Voltar a perguntar": programs from outside ask again. True if they were being refused.
    pub fn ask_again(&self, uid: u32) -> bool {
        let mut g = self.inner.lock().unwrap();
        let was = g.refusing_until(uid).is_some();
        g.refusing.remove(&uid);
        g.refusals.remove(&uid);
        self.save_refusing(&g.refusing);
        was
    }

    fn save_refusing(&self, refusing: &BTreeMap<u32, u64>) {
        if let Err(e) = self.try_save_refusing(refusing) {
            eprintln!("kalangod: {e}");
        }
    }

    fn try_save_refusing(&self, refusing: &BTreeMap<u32, u64>) -> Result<(), String> {
        let Some(p) = self.store.as_ref().map(|p| p.with_file_name(REFUSING_FILE)) else { return Ok(()) };
        let tmp = p.with_extension("json.tmp");
        let text = serde_json::to_string(refusing).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, &p)).map_err(|e| format!("{}: {e}", p.display()))
    }

    fn save(&self, standing: &[Standing]) {
        let _ = self.try_save(standing);
    }

    /// Called with the list still locked: two changes at once must not leave the older one on the disk.
    fn try_save(&self, standing: &[Standing]) -> Result<(), String> {
        let Some(p) = &self.store else { return Ok(()) };
        let tmp = p.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(standing).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, p)).map_err(|e| format!("{}: {e}", p.display()))
    }

    /// The person already answered "always" to exactly this request.
    pub fn is_standing(&self, uid: u32, exe: &str, tool: &str, args: &Value) -> bool {
        let a = canonical(args);
        self.inner.lock().unwrap().standing.iter().any(|s| s.uid == uid && s.exe == exe && s.tool == tool && s.args == a)
    }

    /// As `is_standing`, for a request that changes packages: they also come from where they came.
    pub fn is_standing_for(&self, uid: u32, exe: &str, tool: &str, args: &Value, sources: &BTreeMap<String, String>) -> bool {
        let a = canonical(args);
        self.inner.lock().unwrap().standing.iter().any(|s| s.uid == uid && s.exe == exe && s.tool == tool && s.args == a && s.same_sources(sources))
    }

    /// Takes back the "always" of this request, if there is one: it did something the person had not been shown.
    pub fn forget(&self, uid: u32, exe: &str, tool: &str, args: &Value) -> bool {
        let a = canonical(args);
        let mut g = self.inner.lock().unwrap();
        let had = g.standing.len();
        g.standing.retain(|s| !(s.uid == uid && s.exe == exe && s.tool == tool && s.args == a));
        let gone = g.standing.len() < had;
        if gone {
            self.save(&g.standing);
        }
        gone
    }

    /// The person's "always" answers (all of them for root).
    pub fn standing_for(&self, uid: u32) -> Vec<Standing> {
        self.inner.lock().unwrap().standing.iter().filter(|s| uid == 0 || s.uid == uid).cloned().collect()
    }

    /// The account starts again from nothing (the guest): its requests, its grants and its "always" answers go.
    pub fn forget_account(&self, uid: u32) -> Result<(), String> {
        let mut g = self.inner.lock().unwrap();
        let asked: Vec<u64> = g.pending.values().filter(|p| p.uid == uid).map(|p| p.id).collect();
        for id in asked {
            g.take(id);
        }
        g.total_grants.remove(&uid);
        g.quiet.remove(&uid);
        g.refusals.remove(&uid);
        g.own_refusals.remove(&uid);
        g.refusing.remove(&uid);
        g.standing.retain(|s| s.uid != uid);
        g.generation += 1;
        // (always written, also when there was nothing: a list that could not be saved the last time still is on the disk)
        let saved = (self.try_save_refusing(&g.refusing), self.try_save(&g.standing));
        drop(g);
        self.cv.notify_all();
        saved.0.and(saved.1)
    }

    /// Takes back an "always" answer (the n-th of the person's list). Taking one back only removes permission.
    pub fn revoke(&self, uid: u32, n: usize) -> Result<Standing, String> {
        let mut g = self.inner.lock().unwrap();
        let idx: Vec<usize> = g.standing.iter().enumerate().filter(|(_, s)| uid == 0 || s.uid == uid).map(|(i, _)| i).collect();
        let i = *idx.get(n).ok_or(tr("there is no such “always” answer"))?;
        let s = g.standing.remove(i);
        self.save(&g.standing);
        Ok(s)
    }

    /// Registra o pedido e espera a decisão (ou o tempo esgotar).
    pub fn request(&self, p: Pending, timeout: Duration) -> Outcome {
        self.request_with_always(p, timeout).0
    }

    /// As `request`, also saying whether the person answered "always" (a folder: kept among the project folders).
    pub fn request_with_always(&self, mut p: Pending, timeout: Duration) -> (Outcome, bool) {
        if FROM_OUTSIDE.get() {
            p.de_fora = true;
        }
        p.no_always |= p.de_fora;
        if too_large_to_review(&p) {
            eprintln!("kalangod: {}", trf("refused without asking: {caller} asked for {tool} with a request too large to review", &[("caller", kalango_i18n::safe_text(&p.caller)), ("tool", kalango_i18n::safe_text(&p.tool))]));
            return (Outcome::TooLarge, false);
        }
        // (nobody there, or a request made outside a connection: nothing is shown and nothing can be approved)
        let Some(asker) = ASKER.with_borrow(Clone::clone).filter(Asker::there) else {
            eprintln!("kalangod: {}", gone_line(&p));
            return (Outcome::Gone, false);
        };
        let mut engine = ENGINE.get();
        let id = {
            let mut g = self.inner.lock().unwrap();
            // (whoever manages to pass for her interface does not keep her at the card either: after two refusals it is as any)
            if engine == Engine::Interface && recent(&g.own_refusals, p.uid) >= 2 {
                engine = Engine::No;
            }
            let hers = engine.hers();
            if !hers && g.refusing_until(p.uid).is_some() {
                drop(g);
                eprintln!("kalangod: {} ({})", refused_text(), kalango_i18n::safe_text(&format!("{}: {}", p.caller, p.tool)));
                return (Outcome::Refused, false);
            }
            g.next += 1;
            p.id = g.next;
            p.criado = crate::timeline::now();
            p.prazo_s = timeout.as_secs();
            g.pending.insert(p.id, p.clone());
            g.askers.insert(p.id, asker);
            if engine != Engine::No {
                g.engines.insert(p.id, engine);
            }
            let now = Instant::now();
            // (once they insist, who asks has to stay for a moment before its card shows: one that asks and leaves over and
            // over never gets to flash it)
            let stay = (g.lately(p.uid) >= 2).then_some(now + GAP);
            if let Some(end) = g.quiet.get(&p.uid).copied().filter(|e| *e > now).max(stay).filter(|_| !hers) {
                g.wait_until(p.id, end);
            }
            g.generation += 1;
            self.cv.notify_all();
            p.id
        };
        let hers = engine.hers();
        eprintln!("kalangod: {}", pending_line(&p, id));
        let deadline = Instant::now() + timeout;
        let mut g = self.inner.lock().unwrap();
        loop {
            let decision = g.pending.get(&id).and_then(|p| p.decision);
            if g.release() {
                self.cv.notify_all();
            }
            let left = (deadline + g.held.get(&id).copied().unwrap_or_default()).saturating_duration_since(Instant::now());
            let refused = !hers && decision.is_none() && g.refusing_until(p.uid).is_some();
            // (checked also after the answer: who left between her click and here gets nothing, not even the full level
            // that the click opened)
            let there = g.asker(id) != Presence::Gone;
            if decision.is_some() || !there || refused || left.is_zero() {
                // (who takes a request back with its card on the screen, to ask again, holds the person as one she refused)
                let ended = decision.is_none() && !refused && g.on_screen(id);
                if ended && !there {
                    g.insisted(id, p.uid);
                }
                let always = g.take(id);
                if ended {
                    if there || !hers {
                        g.hold(p.uid);
                    }
                }
                if !there && decision == Some(true) && p.level == "total" {
                    g.total_grants.entry(p.uid).or_default().retain(|(of, _)| *of != id);
                }
                self.cv.notify_all();
                return match decision {
                    Some(true) if there => (Outcome::Approved, always),
                    Some(false) => (Outcome::Denied, false),
                    None if there && refused => (Outcome::Refused, false),
                    None if there => (Outcome::Timeout, false),
                    _ => {
                        eprintln!("kalangod: {}", gone_line(&p));
                        (Outcome::Gone, false)
                    }
                };
            }
            let wait = left.min(Duration::from_millis(500)).min(g.next_release());
            g = self.cv.wait_timeout(g, wait).unwrap().0;
        }
    }

    pub fn list(&self) -> Vec<Pending> {
        let mut v: Vec<Pending> = self.inner.lock().unwrap().pending.values().cloned().collect();
        v.sort_by_key(|p| p.id);
        v
    }

    /// Espera a lista mudar (ou `max` passar). Devolve a geração atual e os pedidos que ainda esperam decisão. What waits
    /// for its turn after a refusal (`GAP`) is not there yet.
    pub fn wait_change(&self, since: u64, max: Duration) -> (u64, Vec<Pending>) {
        let deadline = Instant::now() + max;
        let mut g = self.inner.lock().unwrap();
        g.release();
        while g.generation == since {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let wait = left.min(g.next_release());
            g = self.cv.wait_timeout(g, wait).unwrap().0;
            g.release();
        }
        let shown = |p: &&Pending| p.decision.is_none() && !g.waits.contains_key(&p.id);
        let mut v: Vec<Pending> = g.pending.values().filter(shown).map(|p| Pending { second_action: g.second_action(p), ..p.clone() }).collect();
        v.sort_by_key(|p| p.id);
        (g.generation, v)
    }

    /// As `decide_with`, with nothing more than the answer.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub fn decide(&self, id: u64, approve: bool, always: bool, approver: &Peer, requires_tty: bool, trusted: &[std::path::PathBuf], grant_total: Duration) -> Result<String, String> {
        self.decide_with(id, approve, always, None, approver, requires_tty, trusted, grant_total)
    }

    /// Decide um pedido, with what she chose along with a refusal (only our own approval screen offers it). Devolve erro se
    /// o aprovador não puder decidir.
    #[allow(clippy::too_many_arguments)]
    pub fn decide_with(&self, id: u64, approve: bool, always: bool, second: Option<SecondAction>, approver: &Peer, requires_tty: bool, trusted: &[std::path::PathBuf], grant_total: Duration) -> Result<String, String> {
        let mut g = self.inner.lock().unwrap();
        let p = g.pending.get(&id).cloned().ok_or(trf("approval #{id} does not exist or was already decided", &[("id", id.to_string())]))?;
        // one decision per request: an answer that is already there is never overwritten (a second one, however it comes,
        // could turn a refusal into an approval, or make "only at the lowest" an approval of the level asked)
        if p.decision.is_some() {
            return Err(trf("approval #{id} does not exist or was already decided", &[("id", id.to_string())]));
        }
        if approver.pid == p.pid {
            return Err(tr("a process cannot approve its own request").into());
        }
        if approver.uid != 0 && approver.uid != p.uid {
            return Err(tr("only the person themselves or the administrator approves").into());
        }
        if approver.cgroup.contains("/kalango-agentes.slice") {
            return Err(tr("agents cannot approve requests").into());
        }
        if requires_tty && !approver.has_tty && !trusted_approver(&approver.exe, trusted) {
            return Err(tr("the approval has to be made by you: in a terminal or on the system approval screen (in person)").into());
        }
        let engine = g.engines.get(&id).filter(|e| e.stops()).map(|_| p.pid);
        let hers = g.hers(id);
        if let Some(s) = second {
            // (what the card may offer, not what it would offer this instant: another refusal may have come since it was shown)
            let possible = match s {
                SecondAction::StopAgent => engine.is_some(),
                SecondAction::RefuseOutside => !hers,
            };
            if approve || always || !possible {
                return Err(tr("this request does not offer that").into());
            }
            if requires_tty && !trusted_approver(&approver.exe, trusted) {
                return Err(tr("this is chosen on the system approval screen").into());
            }
        }
        // a card that offers an alternative way to approve (the internet trigger's “only at the lowest level”): that button
        // answers "always" in the protocol, but it is not the standing answer: it is kept for this request only
        let alt = p.cartao.as_ref().is_some_and(|c| c["alternativa"].is_string());
        if always && p.no_always && !alt {
            return Err(tr("this request cannot be answered with “always”: each change is approved on its own").into());
        }
        if always && alt && !approve {
            return Err(tr("the alternative answer approves; to refuse, deny").into());
        }
        if always && !alt && (!approve || !matches!(p.level.as_str(), "sistema" | "pasta")) {
            return Err(tr("“always” is only for approving system changes; full access is always temporary").into());
        }
        // under the lock, before anything is granted or kept
        let asker = g.asker(id);
        if approve && asker == Presence::Paused {
            return Err(tr("the agent that asked is paused: resume it and then approve, or deny").into());
        }
        if asker == Presence::Gone {
            if g.on_screen(id) {
                g.insisted(id, p.uid);
                if !hers {
                    g.hold(p.uid);
                }
            }
            g.take(id);
            self.cv.notify_all();
            return Err(tr("the program that asked is no longer there: its request was dropped and nothing was done").into());
        }
        // (the engine ends before its request is answered: an answer would let it go on, or ask again)
        if let (Some(SecondAction::StopAgent), Some(pid)) = (second, engine) {
            let who = g.askers.get(&id).cloned();
            crate::peer::end_process(pid, || who.as_ref().is_some_and(Asker::there)).map_err(|e| trf("the agent could not be stopped: {e}", &[("e", e.to_string())]))?;
        }
        g.pending.get_mut(&id).unwrap().decision = Some(approve);
        if !approve {
            g.insisted(id, p.uid);
            if second == Some(SecondAction::RefuseOutside) {
                g.refusing.insert(p.uid, crate::timeline::now() + REFUSE_OUTSIDE.as_secs());
                self.save_refusing(&g.refusing);
            }
            g.hold(p.uid);
        }
        if approve && p.level == "total" {
            let now = Instant::now();
            let grants = g.total_grants.entry(p.uid).or_default();
            grants.retain(|(_, end)| *end > now);
            grants.push((id, now + grant_total));
        }
        let mut saved = None;
        if always && (p.level == "pasta" || alt) {
            g.always.insert(id);
        } else if always {
            let s = Standing { uid: p.uid, exe: p.exe.clone(), tool: p.tool.clone(), args: canonical(&p.args), criado: crate::timeline::now(),
                sources: p.cartao.as_ref().and_then(|c| serde_json::from_value(c["fontes"].clone()).ok()).unwrap_or_default() };
            // (given again: the packages come from somewhere else now)
            g.standing.retain(|o| !(o.uid == s.uid && o.exe == s.exe && o.tool == s.tool && o.args == s.args));
            g.standing.push(s);
            saved = Some(g.standing.clone());
        }
        self.cv.notify_all();
        if let Some(all) = saved {
            self.save(&all);
            return Ok(trf("#{id} approved, and from now on this same request is not asked again", &[("id", id.to_string())]));
        }
        Ok(if approve { trf("#{id} approved", &[("id", id.to_string())]) } else { trf("#{id} denied", &[("id", id.to_string())]) })
    }

    pub fn has_total_grant(&self, uid: u32) -> bool {
        self.total_grant(uid).is_some()
    }

    /// How long the person's full-level grant still lasts (the one that ends last).
    fn total_grant(&self, uid: u32) -> Option<Duration> {
        let end = self.inner.lock().unwrap().total_grants.get(&uid)?.iter().map(|(_, end)| *end).max()?;
        end.checked_duration_since(Instant::now()).filter(|d| !d.is_zero())
    }

    pub fn total_grant_left(&self, uid: u32) -> Option<u64> {
        self.total_grant(uid).map(|d| d.as_secs())
    }
}

/// O executável do aprovador está na lista e ninguém além do dono (root, ou o próprio kalangod em desenvolvimento)
/// consegue alterá-lo.
pub fn trusted_approver(exe: &str, trusted: &[std::path::PathBuf]) -> bool {
    use std::os::unix::fs::MetadataExt;
    let exe = std::path::Path::new(exe);
    if !trusted.iter().any(|t| std::fs::canonicalize(t).map(|c| c == exe).unwrap_or(false)) {
        return false;
    }
    let owner_ok = |m: &std::fs::Metadata| m.uid() == 0 || m.uid() == nix::unistd::geteuid().as_raw();
    let Ok(m) = std::fs::metadata(exe) else { return false };
    // o arquivo e a pasta onde ele está: nenhum dos dois pode ser trocado por outro usuário
    let dir_ok = exe.parent().and_then(|d| std::fs::metadata(d).ok()).map(|d| owner_ok(&d) && not_writable_by_others(&d)).unwrap_or(false);
    owner_ok(&m) && not_writable_by_others(&m) && dir_ok
}

/// Nobody but its owner can change it: no write for others, and no write for a group other than root's (members of
/// root's group can change root's files anyway — a system image with /usr at 775 root:root is no weaker).
fn not_writable_by_others(m: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    m.mode() & 0o002 == 0 && (m.mode() & 0o020 == 0 || m.gid() == 0)
}

#[cfg(test)]
mod decision_tests {
    use super::*;

    fn peer(pid: i32, uid: u32) -> Peer {
        Peer { pid, uid, gid: uid, exe: "/usr/bin/kalango-aprovacao".into(), cgroup: "/user.slice".into(), home: "/tmp".into(), passwd_home: "/tmp".into(), user: "teste".into(), has_tty: true }
    }

    fn pending(a: &Approvals, id: u64) {
        let p = Pending {
            id, tool: "gatilho_internet.criar".into(), level: "sistema".into(), args: json_null(), caller: "agente".into(), uid: 1000, pid: 4000,
            reason: "x".into(), descricao: String::new(), efeito: String::new(), reversivel: true, criado: 0, prazo_s: 0, exe: "/usr/bin/agente".into(),
            decision: None, startup: None, de_fora: false, second_action: None, no_always: true, cartao: Some(serde_json::json!({"alternativa": "Only at the lowest"})),
        };
        let mut g = a.inner.lock().unwrap();
        g.pending.insert(id, p);
        g.askers.insert(id, Asker::new(|| true));
    }

    fn json_null() -> Value {
        Value::Null
    }

    #[test]
    fn an_always_for_packages_holds_only_while_they_come_from_the_same_place() {
        let a = Approvals::default();
        let args = serde_json::json!({"nomes": ["x"]});
        let from = |v: &[(&str, &str)]| v.iter().map(|(n, s)| (n.to_string(), s.to_string())).collect::<BTreeMap<_, _>>();
        let holds = |v: &[(&str, &str)]| a.is_standing_for(1000, "/usr/bin/agente", "pacotes.instalar", &args, &from(v));
        let always = |sources: Value| {
            let p = Pending {
                id: 7, tool: "pacotes.instalar".into(), level: "sistema".into(), args: args.clone(), caller: "agente".into(), uid: 1000, pid: 4000, reason: "x".into(), descricao: String::new(),
                efeito: String::new(), reversivel: true, criado: 0, prazo_s: 0, exe: "/usr/bin/agente".into(), decision: None, startup: None, de_fora: false, second_action: None, no_always: false, cartao: Some(serde_json::json!({"fontes": sources})),
            };
            {
                let mut g = a.inner.lock().unwrap();
                g.pending.insert(7, p);
                g.askers.insert(7, Asker::new(|| true));
            }
            a.decide(7, true, true, &peer(1, 1000), false, &["/usr/bin/kalango-aprovacao".into()], Duration::from_secs(1)).unwrap();
        };
        assert!(!holds(&[("x", "ubuntu")]));
        always(serde_json::json!({"x": "ubuntu"}));
        assert!(holds(&[("x", "ubuntu")]) && holds(&[]) && !holds(&[("x", "example.org/repo")]));
        always(serde_json::json!({"x": "example.org/repo"}));
        assert!(holds(&[("x", "example.org/repo")]) && !holds(&[("x", "ubuntu")]) && !holds(&[("x", "example.net/repo")]));
        assert_eq!(a.standing_for(1000).len(), 1, "the new answer takes the place of the old one");
        assert!(holds(&[("new", "example.org/repo")]) && !holds(&[("new", "example.net/repo")]), "a package that was not in it");
        assert!(a.forget(1000, "/usr/bin/agente", "pacotes.instalar", &args) && !holds(&[]) && !a.forget(1000, "/usr/bin/agente", "pacotes.instalar", &args));
        // (kept by an earlier version, without saying where from)
        let old: Standing = serde_json::from_str(r#"{"uid": 1, "exe": "e", "tool": "t", "args": "{}", "criado": 1}"#).unwrap();
        assert!(old.same_sources(&from(&[("x", "ubuntu")])) && !old.same_sources(&from(&[("x", "example.org")])));
    }

    /// What a call of a conversation that read from outside asks carries the mark and refuses "always", whoever built
    /// the request; a call after it, on the same thread, does not.
    /// The log line of a request stays one line, whatever its reason carries.
    #[test]
    fn the_log_line_of_a_request_stays_on_one_line() {
        let p = Pending {
            id: 0, tool: "t".into(), level: "sistema".into(), args: Value::Null, caller: "c".into(), uid: 1000, pid: 1,
            reason: "a\u{202e}b\nok\u{2009}".into(), descricao: String::new(), efeito: String::new(), reversivel: true, criado: 0, prazo_s: 0, exe: "/usr/bin/agente".into(),
            decision: None, startup: None, de_fora: false, second_action: None, no_always: false, cartao: None,
        };
        let l = super::pending_line(&p, 7);
        assert!(!l.chars().any(kalango_i18n::is_hidden) && l.contains("\\u{202e}") && l.contains("\\u{a}") && l.contains("\\u{2009}"), "{l:?}");
    }

    #[test]
    fn a_request_made_after_a_read_says_so_and_refuses_always() {
        for read in [true, false] {
            let a = std::sync::Arc::new(Approvals::default());
            let p = Pending {
                id: 0, tool: "firewall.mudar".into(), level: "sistema".into(), args: json_null(), caller: "agente".into(), uid: 1000, pid: 4000,
                reason: "x".into(), descricao: String::new(), efeito: String::new(), reversivel: true, criado: 0, prazo_s: 0, exe: "/usr/bin/agente".into(),
                decision: None, startup: None, de_fora: false, second_action: None, no_always: false, cartao: None,
            };
            let b = a.clone();
            let asker = std::thread::spawn(move || {
                // (an earlier call of a conversation that read: over, its mark gone)
                drop(FromOutside::during(true));
                let _m = read.then(|| FromOutside::during(true));
                let _a = Asker::new(|| true).during();
                b.request(p, Duration::from_secs(20))
            });
            let shown = loop {
                if let Some(p) = a.list().first() {
                    break p.clone();
                }
                std::thread::sleep(Duration::from_millis(10));
            };
            assert_eq!((shown.de_fora, shown.no_always), (read, read));
            let me = peer(5000, 1000);
            assert_eq!(a.decide(shown.id, true, true, &me, false, &[], Duration::from_secs(1)).is_err(), read);
            if read {
                a.decide(shown.id, true, false, &me, false, &[], Duration::from_secs(1)).unwrap();
            }
            assert!(matches!(asker.join().unwrap(), Outcome::Approved));
            assert_eq!(a.standing_for(1000).is_empty(), read);
        }
    }

    /// A request past what a person can review is refused before she is asked: nothing waits on the screen. One just
    /// under the limit is asked, whole.
    #[test]
    fn a_request_too_large_to_review_is_refused_unasked() {
        let a = Approvals::default();
        let _a = Asker::new(|| true).during();
        let with = |n: usize| Pending {
            id: 0, tool: "arquivos.escrever".into(), level: "usuario".into(), args: serde_json::json!({"conteudo": "x".repeat(n)}), caller: "agente".into(), uid: 1000, pid: 4000,
            reason: "x".into(), descricao: String::new(), efeito: String::new(), reversivel: true, criado: 0, prazo_s: 0, exe: "/usr/bin/agente".into(),
            decision: None, startup: None, de_fora: false, second_action: None, no_always: false, cartao: None,
        };
        let edge = MAX_REVIEW_BYTES - serde_json::to_vec(&with(0)).unwrap().len();
        assert!(!too_large_to_review(&with(edge)) && too_large_to_review(&with(edge + 1)));
        assert!(matches!(a.request(with(edge + 1), Duration::from_secs(30)), Outcome::TooLarge));
        assert!(a.list().is_empty());
        assert!(matches!(a.request(with(edge), Duration::from_millis(30)), Outcome::Timeout));
        assert!(too_large_text().contains("64"));
    }

    /// A request has one decision: the second answer (a refusal after the alternative approval, or the other way round) is
    /// refused and does not overwrite what the person chose first.
    #[test]
    fn a_request_that_was_decided_cannot_be_decided_again() {
        let a = Approvals::default();
        pending(&a, 1);
        let me = peer(5000, 1000);
        let none: &[PathBuf] = &[];
        // the alternative approval (the "always" of the protocol on a card that offers one)
        assert!(a.decide(1, true, true, &me, false, none, Duration::from_secs(1)).is_ok());
        assert_eq!(a.inner.lock().unwrap().pending[&1].decision, Some(true));
        // a refusal afterwards: refused, and the approval stays
        let e = a.decide(1, false, false, &me, false, none, Duration::from_secs(1)).unwrap_err();
        assert!(e.contains("already decided"), "{e}");
        assert_eq!(a.inner.lock().unwrap().pending[&1].decision, Some(true));
        // and a denial first stays a denial
        pending(&a, 2);
        assert!(a.decide(2, false, false, &me, false, none, Duration::from_secs(1)).is_ok());
        assert!(a.decide(2, true, false, &me, false, none, Duration::from_secs(1)).is_err());
        assert_eq!(a.inner.lock().unwrap().pending[&2].decision, Some(false));
    }

    fn asks(level: &str) -> Pending {
        Pending {
            id: 0, tool: "firewall.mudar".into(), level: level.into(), args: Value::Null, caller: "agente".into(), uid: 1000, pid: 4000,
            reason: "x".into(), descricao: String::new(), efeito: String::new(), reversivel: true, criado: 0, prazo_s: 0, exe: "/usr/bin/agente".into(),
            decision: None, startup: None, de_fora: false, second_action: None, no_always: false, cartao: None,
        }
    }

    /// Asks in another thread, as the connection of `who` does, and waits until the request is on the list.
    fn asking(a: &std::sync::Arc<Approvals>, level: &'static str, who: Asker) -> (std::thread::JoinHandle<Outcome>, u64) {
        let b = a.clone();
        let t = std::thread::spawn(move || {
            let _a = who.during();
            b.request(asks(level), Duration::from_secs(60))
        });
        loop {
            if let Some(p) = a.list().first() {
                return (t, p.id);
            }
            assert!(!t.is_finished(), "nobody was asked");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn who_is_gone_before_asking_is_never_shown() {
        let a = Approvals::default();
        let (before, _) = a.wait_change(u64::MAX, Duration::ZERO);
        {
            let _a = Asker::new(|| false).during();
            assert!(matches!(a.request(asks("sistema"), Duration::from_secs(60)), Outcome::Gone));
        }
        // nor a request with no connection behind it
        assert!(matches!(a.request(asks("sistema"), Duration::from_secs(60)), Outcome::Gone));
        assert_eq!(a.wait_change(u64::MAX, Duration::ZERO).0, before, "nothing was ever on the list");
    }

    #[test]
    fn who_leaves_while_waiting_takes_the_request_along() {
        let a = std::sync::Arc::new(Approvals::default());
        let there = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let t2 = there.clone();
        let (t, _) = asking(&a, "sistema", Asker::new(move || t2.load(std::sync::atomic::Ordering::SeqCst)));
        there.store(false, std::sync::atomic::Ordering::SeqCst);
        let since = Instant::now();
        assert!(matches!(t.join().unwrap(), Outcome::Gone));
        assert!(since.elapsed() < Duration::from_secs(20) && a.list().is_empty());
    }

    /// The account of the guest always has the same uid: nothing of one may be there for the next, and nobody else loses theirs.
    #[test]
    fn an_account_that_is_forgotten_leaves_no_grant_and_no_request() {
        let a = std::sync::Arc::new(Approvals::default());
        let far = Instant::now() + Duration::from_secs(600);
        {
            let mut g = a.inner.lock().unwrap();
            for uid in [1000, 1001] {
                g.total_grants.insert(uid, vec![(1, far)]);
                g.refusing.insert(uid, crate::timeline::now() + 300);
                g.refusals.insert(uid, vec![Instant::now(); 2]);
                g.own_refusals.insert(uid, vec![Instant::now(); 2]);
                g.quiet.insert(uid, far);
            }
            g.refusing.remove(&1000);
        }
        let (t, _) = one_more(&a, Engine::Hers, 1, Duration::from_secs(60));
        a.forget_account(1000).unwrap();
        assert!(!matches!(t.join().unwrap(), Outcome::Approved) && a.list().is_empty());
        let g = a.inner.lock().unwrap();
        for map in [&g.refusals, &g.own_refusals] {
            assert_eq!(map.keys().collect::<Vec<_>>(), [&1001]);
        }
        assert_eq!((g.total_grants.keys().collect::<Vec<_>>(), g.quiet.keys().collect::<Vec<_>>()), (vec![&1001], vec![&1001]));
        assert!(g.refusing_until(1000).is_none() && g.refusing_until(1001).is_some());
    }

    /// A request of its own thread, made by a program from outside or by the engine; returns once it is on the list.
    fn one_more(a: &std::sync::Arc<Approvals>, engine: Engine, pid: i32, timeout: Duration) -> (std::thread::JoinHandle<Outcome>, u64) {
        let (b, last) = (a.clone(), a.list().last().map_or(0, |p| p.id));
        let t = std::thread::spawn(move || {
            let (_a, _e) = (Asker::new(|| true).during(), AsEngine::during(engine));
            b.request(Pending { pid, ..asks("sistema") }, timeout)
        });
        loop {
            if let Some(p) = a.list().last().filter(|p| p.id > last) {
                return (t, p.id);
            }
            assert!(!t.is_finished(), "nobody was asked");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The ids of the cards the screen would show now.
    fn cards(a: &Approvals) -> Vec<u64> {
        a.wait_change(u64::MAX, Duration::ZERO).1.iter().map(|p| p.id).collect()
    }

    fn refuse(a: &Approvals, id: u64, second: Option<SecondAction>) -> Result<String, String> {
        a.decide_with(id, false, false, second, &peer(5000, 1000), false, &[], Duration::from_secs(60))
    }

    /// What kalangod itself has to tell her (a package that left without being on the card) shows also while she refuses
    /// everything from outside.
    #[test]
    fn kalangods_own_question_shows_while_programs_from_outside_are_refused() {
        let a = std::sync::Arc::new(Approvals::default());
        let long = Duration::from_secs(60);
        let (t1, first) = one_more(&a, Engine::No, 1, long);
        refuse(&a, first, Some(SecondAction::RefuseOutside)).unwrap();
        assert!(matches!(t1.join().unwrap(), Outcome::Denied));
        let (t2, own) = one_more(&a, Engine::Kalangod, 2, long);
        assert_eq!(cards(&a), [own]);
        assert!(!a.inner.lock().unwrap().engines[&own].stops());
        refuse(&a, own, None).unwrap();
        assert!(matches!(t2.join().unwrap(), Outcome::Denied));
    }

    /// The screen is free for a moment after a refusal: what programs from outside ask waits, in order, and the wait does
    /// not count against it. The engine's own requests show at once.
    #[test]
    fn after_a_refusal_the_cards_from_outside_wait_a_moment() {
        let a = std::sync::Arc::new(Approvals::default());
        let long = Duration::from_secs(60);
        let (t1, first) = one_more(&a, Engine::No, 1, long);
        let (t2, second) = one_more(&a, Engine::No, 2, long);
        assert_eq!(cards(&a), [first, second]);
        let refused = Instant::now();
        refuse(&a, first, None).unwrap();
        assert!(matches!(t1.join().unwrap(), Outcome::Denied));
        assert!(cards(&a).is_empty(), "one that was already waiting");
        // (from another program too)
        let (t3, third) = one_more(&a, Engine::No, 3, long);
        let (t4, engines) = one_more(&a, Engine::Hers, 4, long);
        let (t5, settings) = one_more(&a, Engine::Interface, 5, long);
        assert_eq!(cards(&a), [engines, settings]);
        // the screen waits for changes, and hears when their turn comes
        let mut since = a.wait_change(u64::MAX, Duration::ZERO).0;
        while cards(&a).len() == 2 {
            since = a.wait_change(since, long).0;
        }
        assert!((GAP..GAP + Duration::from_secs(5)).contains(&refused.elapsed()), "{:?}", refused.elapsed());
        assert_eq!(cards(&a), [second, third, engines, settings]);
        let given = |id| a.list().iter().find(|p| p.id == id).unwrap().prazo_s;
        assert_eq!((given(second), given(third), given(engines)), (63, 63, 60), "the wait does not count");
        for id in [second, third, engines, settings] {
            refuse(&a, id, None).unwrap();
        }
        for t in [t2, t3, t4, t5] {
            assert!(matches!(t.join().unwrap(), Outcome::Denied));
        }
    }

    /// A program that takes its request back and asks again does not keep the screen: the card leaves it for a moment, and the
    /// third one offers to refuse them all. One that leaves before its card shows starts no new wait.
    #[test]
    fn asking_and_leaving_over_and_over_is_insisting() {
        let a = std::sync::Arc::new(Approvals::default());
        let ask_and_leave = || {
            let (b, stay) = (a.clone(), std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)));
            let (s, last) = (stay.clone(), a.list().last().map_or(0, |p| p.id));
            let t = std::thread::spawn(move || {
                let _a = Asker::new(move || s.load(std::sync::atomic::Ordering::SeqCst)).during();
                b.request(asks("sistema"), Duration::from_secs(60))
            });
            while a.list().last().is_none_or(|p| p.id == last) {
                std::thread::sleep(Duration::from_millis(5));
            }
            let seen = !cards(&a).is_empty();
            stay.store(false, std::sync::atomic::Ordering::SeqCst);
            assert!(matches!(t.join().unwrap(), Outcome::Gone));
            seen
        };
        let count = || a.inner.lock().unwrap().refusals.get(&1000).map_or(0, Vec::len);
        assert!(ask_and_leave() && count() == 1);
        let end = a.inner.lock().unwrap().quiet[&1000];
        assert!(!ask_and_leave() && count() == 1, "the screen is free, and one nobody saw does not count");
        assert_eq!(a.inner.lock().unwrap().quiet.get(&1000), Some(&end), "nor does it make the others wait more");
        std::thread::sleep(end.saturating_duration_since(Instant::now()) + Duration::from_millis(50));
        assert!(ask_and_leave() && count() == 2);
        let (t, id) = one_more(&a, Engine::No, 5, Duration::from_secs(60));
        let offered = { let g = a.inner.lock().unwrap(); g.second_action(&g.pending[&id]) };
        assert_eq!(offered, Some(SecondAction::RefuseOutside));
        refuse(&a, id, None).unwrap();
        t.join().unwrap();
        // by now who asks has to stay before its card shows, with the screen free too
        let end = a.inner.lock().unwrap().quiet[&1000];
        std::thread::sleep(end.saturating_duration_since(Instant::now()) + Duration::from_millis(50));
        assert!(!ask_and_leave() && count() == 3);
    }

    /// What the person does in Settings comes from her interface: its card never offers to stop it, nor to refuse the others.
    #[test]
    fn the_interface_is_hers_and_is_never_stopped() {
        let a = std::sync::Arc::new(Approvals::default());
        for _ in 0..2 {
            let (t, id) = one_more(&a, Engine::Interface, 1, Duration::from_secs(60));
            assert_eq!(cards(&a), [id]);
            assert_eq!({ let g = a.inner.lock().unwrap(); g.second_action(&g.pending[&id]) }, None);
            for s in [SecondAction::StopAgent, SecondAction::RefuseOutside] {
                refuse(&a, id, Some(s)).unwrap_err();
            }
            refuse(&a, id, None).unwrap();
            t.join().unwrap();
        }
        assert_eq!(a.inner.lock().unwrap().lately(1000), 0, "nothing against the programs from outside");
        // what goes on asking after two refusals is not taken for her any more
        let (t, id) = one_more(&a, Engine::Interface, 1, Duration::from_secs(60));
        assert!(cards(&a).is_empty(), "it waits as the others");
        refuse(&a, id, Some(SecondAction::RefuseOutside)).unwrap();
        t.join().unwrap();
        let _e = (Asker::new(|| true).during(), AsEngine::during(Engine::Interface));
        assert!(matches!(a.request(asks("sistema"), Duration::from_millis(50)), Outcome::Refused));
    }

    /// The card she is reading stays, whatever other programs do behind it: ask and leave over and over, or let theirs expire.
    #[test]
    fn who_leaves_the_queue_does_not_take_the_card_she_reads() {
        let a = std::sync::Arc::new(Approvals::default());
        let (t, honest) = one_more(&a, Engine::No, 1, Duration::from_secs(60));
        for n in 0..8 {
            let b = a.clone();
            let leaves = std::thread::spawn(move || {
                let asked = Instant::now();
                let _a = Asker::new(move || n % 2 == 0 || asked.elapsed() < Duration::from_millis(100)).during();
                b.request(asks("sistema"), Duration::from_millis(200))
            });
            while !leaves.is_finished() {
                assert_eq!(cards(&a).first(), Some(&honest));
                std::thread::sleep(Duration::from_millis(5));
            }
            leaves.join().unwrap();
        }
        assert_eq!((cards(&a), a.list()[0].prazo_s), (vec![honest], 60));
        assert_eq!(a.inner.lock().unwrap().lately(1000), 0, "nobody was held");
        refuse(&a, honest, None).unwrap();
        t.join().unwrap();
    }

    /// Our engine started by another program is that program asking: it waits, it counts, and it is refused with the rest.
    /// Its card offers to stop it until it insists.
    #[test]
    fn the_engine_started_by_another_program_is_from_outside() {
        let a = std::sync::Arc::new(Approvals::default());
        let long = Duration::from_secs(60);
        let offered = |id| { let g = a.inner.lock().unwrap(); g.second_action(&g.pending[&id]) };
        for _ in 0..2 {
            let (t, id) = one_more(&a, Engine::Other, 1, long);
            assert_eq!(offered(id), Some(SecondAction::StopAgent));
            refuse(&a, id, None).unwrap();
            t.join().unwrap();
        }
        let (t, id) = one_more(&a, Engine::Other, 1, long);
        assert!(cards(&a).is_empty());
        assert_eq!(offered(id), Some(SecondAction::RefuseOutside));
        refuse(&a, id, Some(SecondAction::RefuseOutside)).unwrap();
        t.join().unwrap();
        let ask = |engine| {
            let (_a, _e) = (Asker::new(|| true).during(), AsEngine::during(engine));
            a.request(asks("sistema"), Duration::from_millis(50))
        };
        assert!(matches!(ask(Engine::Other), Outcome::Refused));
        for hers in [Engine::Hers, Engine::Interface] {
            assert!(matches!(ask(hers), Outcome::Timeout), "the person's own is still asked");
        }
    }

    /// A request nobody answered frees the screen too, and a short one asked meanwhile still has its whole time on it.
    #[test]
    fn a_card_that_expired_frees_the_screen_and_the_wait_is_given_back() {
        let a = std::sync::Arc::new(Approvals::default());
        let (t, _) = one_more(&a, Engine::No, 1, Duration::from_millis(300));
        assert!(matches!(t.join().unwrap(), Outcome::Timeout));
        let (t, id) = one_more(&a, Engine::No, 1, Duration::from_secs(1));
        assert!(cards(&a).is_empty());
        let asked = Instant::now();
        while cards(&a).is_empty() {
            assert!(!t.is_finished() && a.list()[0].id == id, "it ended before it was shown");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(matches!(t.join().unwrap(), Outcome::Timeout));
        assert!(asked.elapsed() > Duration::from_millis(3500), "{:?}", asked.elapsed());
    }

    /// From the second refusal on the card offers to refuse programs from outside, all of them, for a while: whatever
    /// process and connection they ask with, and after the service starts again. What was allowed stays allowed, the
    /// engine still asks, and "Voltar a perguntar" ends it.
    #[test]
    fn programs_from_outside_are_refused_until_the_end_or_until_she_says() {
        let d = tempfile::tempdir().unwrap();
        let a = std::sync::Arc::new(Approvals::open(d.path()));
        let long = Duration::from_secs(60);
        {
            let mut g = a.inner.lock().unwrap();
            g.total_grants.entry(1000).or_default().push((0, Instant::now() + long));
            g.standing.push(Standing { uid: 1000, exe: "/x".into(), tool: "t".into(), args: "null".into(), criado: 0, sources: BTreeMap::new() });
        }
        let offered = |id| { let g = a.inner.lock().unwrap(); g.second_action(&g.pending[&id]) };
        for n in 0..2 {
            let (t, id) = one_more(&a, Engine::No, n, long);
            assert_eq!(offered(id), None, "refusal {n}");
            refuse(&a, id, None).unwrap();
            t.join().unwrap();
        }
        let (other, _) = one_more(&a, Engine::No, 7, long);
        let (engine, of_engine) = one_more(&a, Engine::Hers, 8, long);
        let (t, id) = one_more(&a, Engine::No, 9, long);
        assert_eq!((offered(id), offered(of_engine)), (Some(SecondAction::RefuseOutside), Some(SecondAction::StopAgent)));
        assert!(refuse(&a, of_engine, Some(SecondAction::RefuseOutside)).is_err(), "not what its card offers");
        refuse(&a, id, Some(SecondAction::RefuseOutside)).unwrap();
        assert!(matches!(t.join().unwrap(), Outcome::Denied));
        assert!(matches!(other.join().unwrap(), Outcome::Refused), "one that was waiting");
        assert!(a.list().iter().any(|p| p.id == of_engine), "the engine's stays");
        let ask = |a: &Approvals, pid| {
            let _a = Asker::new(|| true).during();
            a.request(Pending { pid, exe: format!("/bin/{pid}"), ..asks("sistema") }, Duration::from_millis(50))
        };
        for pid in 10..13 {
            assert!(matches!(ask(&a, pid), Outcome::Refused), "{pid}");
        }
        assert!(a.has_total_grant(1000) && a.is_standing(1000, "/x", "t", &Value::Null));
        let again = Approvals::open(d.path());
        let left = again.refusing_until(1000).unwrap() - crate::timeline::now();
        assert!((REFUSE_OUTSIDE.as_secs() - 30..=REFUSE_OUTSIDE.as_secs()).contains(&left), "{left}");
        assert!(matches!(ask(&again, 13), Outcome::Refused));
        assert_eq!(again.refusing_until(1001), None, "another person's are asked");
        // an end already past, or one that a clock set back made longer than she chose
        for end in [crate::timeline::now(), crate::timeline::now() + 2 * REFUSE_OUTSIDE.as_secs()] {
            again.inner.lock().unwrap().refusing.insert(1000, end);
            assert_eq!(again.refusing_until(1000), None);
        }
        assert!(a.ask_again(1000) && !a.ask_again(1000));
        assert!(matches!(ask(&a, 14), Outcome::Timeout), "asked again");
        assert_eq!(Approvals::open(d.path()).refusing_until(1000), None);
        refuse(&a, of_engine, None).unwrap();
        engine.join().unwrap();
    }

    /// "Negar e parar o agente" ends the engine that asked, and only with a refusal, from our own screen, of its own request.
    #[test]
    fn refusing_the_engine_may_end_its_run() {
        use std::os::unix::process::ExitStatusExt;
        let _spawn = crate::peer::SPAWN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let a = std::sync::Arc::new(Approvals::default());
        let mut c = kalango_proc::command("sleep").arg("60").spawn().unwrap();
        let pid = c.id() as i32;
        while crate::peer::program(pid) == crate::peer::program(std::process::id() as i32) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let (t, id) = one_more(&a, Engine::Hers, pid, Duration::from_secs(60));
        let stop = Some(SecondAction::StopAgent);
        let me = peer(5000, 1000);
        assert!(a.decide_with(id, true, false, stop, &me, false, &[], Duration::from_secs(60)).is_err(), "with an approval");
        assert!(a.decide_with(id, false, false, stop, &me, true, &[], Duration::from_secs(60)).is_err(), "from a terminal");
        assert!(c.try_wait().unwrap().is_none() && a.list()[0].decision.is_none());
        refuse(&a, id, stop).unwrap();
        assert!(matches!(t.join().unwrap(), Outcome::Denied));
        assert_eq!(c.wait().unwrap().signal(), Some(libc::SIGTERM));
        // a pid that is not who asked any more is left alone
        let mut c = kalango_proc::command("sleep").arg("60").spawn().unwrap();
        assert!(crate::peer::end_process(c.id() as i32, || false).is_err());
        assert!(c.try_wait().unwrap().is_none());
        c.kill().unwrap();
        c.wait().unwrap();
        // and a program from outside is never ended
        let (t, id) = one_more(&a, Engine::No, std::process::id() as i32, Duration::from_secs(60));
        assert!(refuse(&a, id, stop).is_err());
        refuse(&a, id, None).unwrap();
        t.join().unwrap();
    }

    /// Nothing is granted or kept for one who is gone when she answers: not the action, not the full level, not "Sempre".
    #[test]
    fn an_answer_to_who_is_gone_grants_and_keeps_nothing() {
        let d = tempfile::tempdir().unwrap();
        let a = Approvals::open(d.path());
        for (id, level, always) in [(1, "total", false), (2, "sistema", true), (3, "pasta", true)] {
            {
                let mut g = a.inner.lock().unwrap();
                g.pending.insert(id, Pending { id, ..asks(level) });
                g.askers.insert(id, Asker::new(|| false));
            }
            let e = a.decide(id, true, always, &peer(5000, 1000), false, &[], Duration::from_secs(60)).unwrap_err();
            assert!(e.contains(tr("the program that asked is no longer there: its request was dropped and nothing was done")), "{e}");
            assert!(!a.has_total_grant(1000) && a.standing_for(0).is_empty() && a.list().is_empty() && a.inner.lock().unwrap().always.is_empty(), "{level}");
        }
        assert!(Approvals::open(d.path()).standing_for(0).is_empty());
    }

    #[test]
    fn who_leaves_between_the_click_and_the_return_gets_nothing() {
        let a = std::sync::Arc::new(Approvals::default());
        // there when she clicks (this thread looks), gone from then on
        let (me, clicked) = (std::thread::current().id(), std::sync::atomic::AtomicBool::new(false));
        let who = Asker::new(move || {
            if std::thread::current().id() == me {
                clicked.store(true, std::sync::atomic::Ordering::SeqCst);
                return true;
            }
            !clicked.load(std::sync::atomic::Ordering::SeqCst)
        });
        let (t, id) = asking(&a, "total", who);
        a.decide(id, true, false, &peer(5000, 1000), false, &[], Duration::from_secs(60)).unwrap();
        assert!(matches!(t.join().unwrap(), Outcome::Gone));
        assert!(!a.has_total_grant(1000) && a.list().is_empty());
    }

    /// Two agents of one person: the one that leaves takes back what its own click opened, not what the other had.
    #[test]
    fn who_leaves_after_the_click_does_not_take_the_full_level_of_another() {
        let a = std::sync::Arc::new(Approvals::default());
        let me = peer(5000, 1000);
        let full = |id, time| a.decide(id, true, false, &me, false, &[], Duration::from_secs(time)).unwrap();
        let (t, id) = asking(&a, "total", Asker::new(|| true));
        full(id, 600);
        assert!(matches!(t.join().unwrap(), Outcome::Approved));
        // the second one is there for her click only (this thread looks)
        let (here, clicked) = (std::thread::current().id(), std::sync::atomic::AtomicBool::new(false));
        let (t, id) = asking(&a, "total", Asker::new(move || {
            if std::thread::current().id() == here {
                clicked.store(true, std::sync::atomic::Ordering::SeqCst);
                return true;
            }
            !clicked.load(std::sync::atomic::Ordering::SeqCst)
        }));
        full(id, 6000);
        assert!(matches!(t.join().unwrap(), Outcome::Gone));
        let left = a.total_grant_left(1000).expect("the first one keeps its grant");
        assert!((500..=600).contains(&left), "until when it was: {left}");
        assert!(a.has_total_grant(1000));
    }

    #[test]
    fn a_pid_given_to_another_process_is_not_who_asked() {
        let me = std::process::id() as i32;
        let start = crate::peer::start_time(me).unwrap();
        assert!(same_process(me, Some(start)));
        assert!(!same_process(me, Some(start - 1)), "the same number, another start");
        assert!(!same_process(me, None), "gone when first looked at");
    }

    /// A live connection stays one while a process its owner started ends; it ends with either side of the socket.
    #[test]
    fn the_connection_says_who_is_there() {
        let _spawn = crate::peer::SPAWN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use std::os::unix::net::UnixStream;
        let me = std::process::id() as i32;
        let (mine, theirs) = UnixStream::pair().unwrap();
        let who = Asker::connected(&mine, me).unwrap();
        kalango_proc::command("true").status().unwrap();
        std::io::Write::write_all(&mut &theirs, b"unread").unwrap();
        assert!(who.there());
        theirs.shutdown(std::net::Shutdown::Write).unwrap();
        assert!(!who.there(), "closed its writing side");
        let (mine, theirs) = UnixStream::pair().unwrap();
        let who = Asker::connected(&mine, me).unwrap();
        assert!(who.there());
        drop(theirs);
        // (a child that a test beside this one is starting has a copy of it until it runs its program)
        assert!((0..1000).any(|_| { std::thread::sleep(Duration::from_millis(5)); !who.there() }), "hung up");
        // the connection is open, held by someone else: the process that made it is gone
        let (mine, _theirs) = UnixStream::pair().unwrap();
        let mut c = kalango_proc::command("sleep").arg("60").spawn().unwrap();
        // (`spawn` may return a moment before the child is the new program)
        while crate::peer::program(c.id() as i32) == crate::peer::program(me) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let who = Asker::connected(&mine, c.id() as i32).unwrap();
        assert!(who.there());
        c.kill().unwrap();
        c.wait().unwrap();
        assert!(!who.there());
    }

    /// The same pid, start time and open connection, and another program: not the one the card names.
    #[test]
    fn who_became_another_program_is_not_who_asked() {
        let _spawn = crate::peer::SPAWN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (mine, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut c = kalango_proc::command("sh").args(["-c", "read x; exec sleep 60"]).stdin(std::process::Stdio::piped()).spawn().unwrap();
        let (pid, shell) = (c.id() as i32, std::fs::canonicalize("/bin/sh").unwrap());
        let is = |p: &std::path::Path| std::fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|e| e == p);
        while !is(&shell) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let (start, who) = (crate::peer::start_time(pid), Asker::connected(&mine, pid).unwrap());
        assert!(who.there());
        std::io::Write::write_all(c.stdin.as_mut().unwrap(), b"\n").unwrap();
        while is(&shell) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(crate::peer::start_time(pid), start, "the start time says nothing of it");
        assert!(!who.there());
        c.kill().unwrap();
        c.wait().unwrap();
    }

    /// An update replaces the file of a program that is running: it is still the one that asked.
    #[test]
    fn who_was_updated_on_disk_meanwhile_is_still_who_asked() {
        let _spawn = crate::peer::SPAWN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let d = tempfile::tempdir().unwrap();
        let (agent, new) = (d.path().join("agent"), d.path().join("new"));
        // copied by another process: a child of a test running beside this one would inherit the file open for writing,
        // and the copy could not be run ("text file busy")
        for to in [&agent, &new] {
            assert!(kalango_proc::command("cp").arg("/bin/sleep").arg(to).status().unwrap().success());
        }
        let (mine, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut c = kalango_proc::command(&agent).arg("60").spawn().unwrap();
        let exe = || std::fs::read_link(format!("/proc/{}/exe", c.id())).unwrap().display().to_string();
        while !exe().ends_with("/agent") {
            std::thread::sleep(Duration::from_millis(5));
        }
        let who = Asker::connected(&mine, c.id() as i32).unwrap();
        std::fs::rename(&new, &agent).unwrap();
        assert!(exe().ends_with(" (deleted)"), "the name changed");
        assert!(who.there());
        c.kill().unwrap();
        c.wait().unwrap();
    }

    /// A paused agent keeps its request, which is refused or left, but not approved until the agent runs again.
    #[test]
    fn a_paused_asker_keeps_the_request_and_gets_no_approval() {
        let a = Approvals::default();
        let now = std::sync::Arc::new(Mutex::new(Presence::Paused));
        let of = |id: u64| {
            let n = now.clone();
            let mut g = a.inner.lock().unwrap();
            g.pending.insert(id, Pending { id, ..asks("total") });
            g.askers.insert(id, Asker(std::sync::Arc::new(move || *n.lock().unwrap())));
        };
        of(1);
        of(2);
        let answer = |id, yes| a.decide(id, yes, false, &peer(5000, 1000), false, &[], Duration::from_secs(60));
        assert!(answer(1, true).unwrap_err().contains(tr("the agent that asked is paused: resume it and then approve, or deny")));
        assert!(!a.has_total_grant(1000) && a.list().len() == 2, "kept, and nothing granted");
        answer(2, false).unwrap();
        *now.lock().unwrap() = Presence::There;
        answer(1, true).unwrap();
    }
}
