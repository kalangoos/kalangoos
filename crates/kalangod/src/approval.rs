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
}

thread_local! {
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

impl Inner {
    /// Takes a request off the list, with what is kept of it. True if it had been answered "always".
    fn take(&mut self, id: u64) -> bool {
        self.pending.remove(&id);
        self.askers.remove(&id);
        self.generation += 1;
        self.always.remove(&id)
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
        Approvals { inner: Mutex::new(Inner { standing, ..Default::default() }), cv: Condvar::new(), store: Some(store) }
    }

    fn save(&self, standing: &[Standing]) {
        if let Some(p) = &self.store {
            let tmp = p.with_extension("json.tmp");
            if std::fs::write(&tmp, serde_json::to_string_pretty(standing).unwrap_or_default()).is_ok() {
                let _ = std::fs::rename(&tmp, p);
            }
        }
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
        let (gone, all) = (g.standing.len() < had, g.standing.clone());
        drop(g);
        if gone {
            self.save(&all);
        }
        gone
    }

    /// The person's "always" answers (all of them for root).
    pub fn standing_for(&self, uid: u32) -> Vec<Standing> {
        self.inner.lock().unwrap().standing.iter().filter(|s| uid == 0 || s.uid == uid).cloned().collect()
    }

    /// Takes back an "always" answer (the n-th of the person's list). Taking one back only removes permission.
    pub fn revoke(&self, uid: u32, n: usize) -> Result<Standing, String> {
        let mut g = self.inner.lock().unwrap();
        let idx: Vec<usize> = g.standing.iter().enumerate().filter(|(_, s)| uid == 0 || s.uid == uid).map(|(i, _)| i).collect();
        let i = *idx.get(n).ok_or(tr("there is no such “always” answer"))?;
        let s = g.standing.remove(i);
        let all = g.standing.clone();
        drop(g);
        self.save(&all);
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
        let id = {
            let mut g = self.inner.lock().unwrap();
            g.next += 1;
            p.id = g.next;
            p.criado = crate::timeline::now();
            p.prazo_s = timeout.as_secs();
            g.pending.insert(p.id, p.clone());
            g.askers.insert(p.id, asker);
            g.generation += 1;
            self.cv.notify_all();
            p.id
        };
        eprintln!("kalangod: {}", pending_line(&p, id));
        let deadline = Instant::now() + timeout;
        let mut g = self.inner.lock().unwrap();
        loop {
            let decision = g.pending.get(&id).and_then(|p| p.decision);
            let left = deadline.saturating_duration_since(Instant::now());
            // (checked also after the answer: who left between her click and here gets nothing, not even the full level
            // that the click opened)
            let there = g.asker(id) != Presence::Gone;
            if decision.is_some() || !there || left.is_zero() {
                let always = g.take(id);
                if !there && decision == Some(true) && p.level == "total" {
                    g.total_grants.entry(p.uid).or_default().retain(|(of, _)| *of != id);
                }
                self.cv.notify_all();
                return match decision {
                    Some(true) if there => (Outcome::Approved, always),
                    Some(false) => (Outcome::Denied, false),
                    None if there => (Outcome::Timeout, false),
                    _ => {
                        eprintln!("kalangod: {}", gone_line(&p));
                        (Outcome::Gone, false)
                    }
                };
            }
            g = self.cv.wait_timeout(g, left.min(Duration::from_millis(500))).unwrap().0;
        }
    }

    pub fn list(&self) -> Vec<Pending> {
        let mut v: Vec<Pending> = self.inner.lock().unwrap().pending.values().cloned().collect();
        v.sort_by_key(|p| p.id);
        v
    }

    /// Espera a lista mudar (ou `max` passar). Devolve a geração atual e os pedidos que ainda esperam decisão.
    pub fn wait_change(&self, since: u64, max: Duration) -> (u64, Vec<Pending>) {
        let deadline = Instant::now() + max;
        let mut g = self.inner.lock().unwrap();
        while g.generation == since {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            g = self.cv.wait_timeout(g, left).unwrap().0;
        }
        let mut v: Vec<Pending> = g.pending.values().filter(|p| p.decision.is_none()).cloned().collect();
        v.sort_by_key(|p| p.id);
        (g.generation, v)
    }

    /// Decide um pedido. Devolve erro se o aprovador não puder decidir.
    #[allow(clippy::too_many_arguments)]
    pub fn decide(&self, id: u64, approve: bool, always: bool, approver: &Peer, requires_tty: bool, trusted: &[std::path::PathBuf], grant_total: Duration) -> Result<String, String> {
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
            g.take(id);
            self.cv.notify_all();
            return Err(tr("the program that asked is no longer there: its request was dropped and nothing was done").into());
        }
        g.pending.get_mut(&id).unwrap().decision = Some(approve);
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
        drop(g);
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
            decision: None, startup: None, de_fora: false, no_always: true, cartao: Some(serde_json::json!({"alternativa": "Only at the lowest"})),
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
                efeito: String::new(), reversivel: true, criado: 0, prazo_s: 0, exe: "/usr/bin/agente".into(), decision: None, startup: None, de_fora: false, no_always: false, cartao: Some(serde_json::json!({"fontes": sources})),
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
            decision: None, startup: None, de_fora: false, no_always: false, cartao: None,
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
                decision: None, startup: None, de_fora: false, no_always: false, cartao: None,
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
            decision: None, startup: None, de_fora: false, no_always: false, cartao: None,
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
            decision: None, startup: None, de_fora: false, no_always: false, cartao: None,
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
