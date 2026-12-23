//! Estado e controles reais do sistema para os Controles e o "Hoje": rede (NetworkManager), Bluetooth (BlueZ),
//! som (PipeWire/WirePlumber), modo de energia (power-profiles-daemon), baterias (UPower), brilho (backlight),
//! CPU (/proc/stat) e GPU (nvidia-smi). As leituras rodam fora da thread da interface.
//!
//! Hoje usa as ferramentas de linha de comando de cada serviço (nmcli, bluetoothctl, wpctl, powerprofilesctl,
//! upower); a troca por D-Bus direto não muda a interface deste módulo.

use gtk::glib;
use gtk::glib::variant::ToVariant;
use std::path::Path;
use std::process::Command;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rede {
    pub wifi_ligado: bool,
    pub conectada: Option<String>,
    pub sinal: u8,
    pub aviao: bool,
    pub cabo: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dispositivo {
    pub nome: String,
    pub tipo: String,
    pub bateria: Option<u8>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bluetooth {
    pub existe: bool,
    pub ligado: bool,
    pub conectados: Vec<Dispositivo>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Som {
    pub nivel: f64,
    pub mudo: bool,
    pub existe: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sistema {
    pub rede: Rede,
    pub bt: Bluetooth,
    pub som: Som,
    /// `power-saver`, `balanced`, `performance` (vazio = sem power-profiles-daemon)
    pub perfil: String,
    pub perfis: Vec<String>,
    /// bateria do computador (notebook), em %, e se está carregando
    pub bateria: Option<(u8, bool)>,
    /// brilho de 0 a 1 (None = a tela não oferece)
    pub brilho: Option<f64>,
    /// night light: available (wlsunset installed) and on
    pub luz_noturna: Option<bool>,
    /// tried, and this screen has no gamma control
    pub luz_noturna_indisponivel: bool,
    /// the person's agent engines: how many, and how many are paused
    pub agentes: (usize, usize),
}

/// Runs a command and gives up on it after `limit` (killed and reaped). The status polls run on GLib's shared pool
/// of blocking threads: one command that never returns (bluetoothctl waiting for a controller that isn't there)
/// held a thread for good, and once the pool was used up nothing else queued there ran — the lock screen's password
/// check stayed on "Checking…" (215 of them in a VM after 30 minutes, and the shell at 1 GB).
pub fn output_timeout(cmd: &mut Command, limit: std::time::Duration) -> std::io::Result<std::process::Output> {
    use std::io::Read;
    use std::process::Stdio;
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    // (read while it runs: a big output — pw-dump's whole graph — would fill the pipe and stall the command)
    let reader = |p: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut v = Vec::new();
            if let Some(mut p) = p {
                let _ = p.read_to_end(&mut v);
            }
            v
        })
    };
    let out = reader(child.stdout.take().map(|o| Box::new(o) as Box<dyn Read + Send>));
    let err = reader(child.stderr.take().map(|e| Box::new(e) as Box<dyn Read + Send>));
    let end = std::time::Instant::now() + limit;
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        if std::time::Instant::now() >= end {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, kalango_i18n::tr("It took too long and was stopped.")));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    // (a child it left behind keeps the pipe open: the readers end with the command's own end of it closed, which
    // is the usual case; the status commands here start no daemons)
    let stdout = out.join().unwrap_or_default();
    let stderr = err.join().unwrap_or_default();
    Ok(std::process::Output { status, stdout, stderr })
}

/// How long a status command may take (nmcli, bluetoothctl, wpctl…): they answer in milliseconds when they work.
pub const STATUS_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

/// How long a command that talks to another device may take: pairing waits for the other side. Cut at the limit of a status
/// command, it goes on by itself and the screen says it failed. (Joining a network has its own: configuracoes_rede.)
pub const CONNECT_LIMIT: std::time::Duration = std::time::Duration::from_secs(100);

fn sh(prog: &str, args: &[&str]) -> Option<String> {
    // (NetworkManager's command can be a stand-in: the session test's)
    let prog = match prog {
        "nmcli" => crate::configuracoes_rede::nmcli(),
        "bluetoothctl" if !crate::configuracoes_bluetooth::adapter_present() => return None,
        "bluetoothctl" => crate::configuracoes_bluetooth::bluetoothctl(),
        "wpctl" => crate::configuracoes_som::comando("wpctl"),
        "powerprofilesctl" => crate::configuracoes_energia::powerprofilesctl(),
        p => p.to_string(),
    };
    let o = output_timeout(kalango_proc::command(prog).args(args).env("LC_ALL", "C"), STATUS_LIMIT).ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

fn tem(prog: &str) -> bool {
    std::env::var_os("PATH").map(|p| std::env::split_paths(&p).any(|d| d.join(prog).is_file())).unwrap_or(false)
}

pub fn ler() -> Sistema {
    let mut s = Sistema::default();
    // rede
    if let Some(g) = sh("nmcli", &["-t", "-f", "WIFI,WWAN", "radio"]) {
        let f: Vec<&str> = g.trim().split(':').collect();
        s.rede.wifi_ligado = f.first() == Some(&"enabled");
    }
    if let Some(a) = sh("nmcli", &["-t", "-f", "NETWORKING", "general"]) {
        s.rede.aviao = a.trim() == "disabled";
    }
    if let Some(d) = sh("nmcli", &["-t", "-f", "TYPE,STATE,CONNECTION", "device"]) {
        for l in d.lines() {
            let f: Vec<&str> = l.splitn(3, ':').collect();
            if f.len() == 3 && f[1] == "connected" {
                match f[0] {
                    "wifi" => s.rede.conectada = Some(f[2].to_string()),
                    "ethernet" => s.rede.cabo = true,
                    _ => {}
                }
            }
        }
    }
    if s.rede.conectada.is_some() {
        if let Some(w) = sh("nmcli", &["-t", "-f", "IN-USE,SIGNAL", "device", "wifi", "list", "--rescan", "no"]) {
            s.rede.sinal = w.lines().find(|l| l.starts_with('*')).and_then(|l| l.split(':').nth(1)?.parse().ok()).unwrap_or(0);
        }
    }
    // Bluetooth
    if let Some(b) = sh("bluetoothctl", &["show"]) {
        s.bt.existe = b.contains("Controller");
        s.bt.ligado = b.contains("Powered: yes");
    }
    if s.bt.ligado {
        if let Some(d) = sh("bluetoothctl", &["devices", "Connected"]) {
            for l in d.lines() {
                let f: Vec<&str> = l.splitn(3, ' ').collect();
                if f.len() == 3 {
                    let info = sh("bluetoothctl", &["info", f[1]]).unwrap_or_default();
                    let tipo = info.lines().find_map(|l| l.trim().strip_prefix("Icon: ")).unwrap_or("").to_string();
                    let bateria = info.lines().find_map(|l| l.split('(').nth(1)?.strip_suffix(')')?.parse().ok());
                    s.bt.conectados.push(Dispositivo { nome: f[2].to_string(), tipo, bateria });
                }
            }
        }
    }
    // som
    if let Some(v) = sh("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"]) {
        s.som.existe = true;
        s.som.nivel = v.split_whitespace().nth(1).and_then(|x| x.parse().ok()).unwrap_or(0.0);
        s.som.mudo = v.contains("MUTED");
    }
    // energia
    if let Some(p) = sh("powerprofilesctl", &["get"]) {
        s.perfil = p.trim().to_string();
        s.perfis = sh("powerprofilesctl", &["list"]).unwrap_or_default().lines()
            .filter_map(|l| l.trim().trim_start_matches('*').trim().strip_suffix(':').map(str::to_string)).collect();
    }
    // bateria do computador
    if let Some(u) = sh("upower", &["-i", "/org/freedesktop/UPower/devices/DisplayDevice"]) {
        let presente = u.lines().any(|l| l.trim() == "power supply:         yes" || l.contains("power supply:") && l.contains("yes"));
        let pct = u.lines().find_map(|l| l.trim().strip_prefix("percentage:").map(|x| x.trim().trim_end_matches('%').replace(',', ".")));
        let carregando = u.lines().any(|l| l.contains("state:") && (l.contains("charging") && !l.contains("discharging") || l.contains("fully-charged")));
        if presente && u.contains("is-present:          yes") {
            if let Some(p) = pct.and_then(|p| p.parse::<f64>().ok()) {
                s.bateria = Some((p.round() as u8, carregando));
            }
        }
    }
    s.luz_noturna = tem("wlsunset").then(night_light_on);
    s.luz_noturna_indisponivel = night_light_unavailable();
    s.agentes = {
        let pids = agent_pids();
        let paused = pids.iter().filter(|p| is_stopped(**p)).count();
        (pids.len(), paused)
    };
    // brilho
    s.brilho = backlight(Path::new(BACKLIGHTS)).map(|l| f64::from(l.value) / f64::from(l.max));
    s
}

// ------------------------------------------------------------------ ações (todas sem shell)

pub fn wifi(ligar: bool) {
    let _ = sh("nmcli", &["radio", "wifi", if ligar { "on" } else { "off" }]);
}

pub fn aviao(ligar: bool) {
    // modo avião: desliga toda a rede sem fio e o Bluetooth
    let _ = sh("nmcli", &["radio", "all", if ligar { "off" } else { "on" }]);
    let _ = sh("bluetoothctl", &["power", if ligar { "off" } else { "on" }]);
}

pub fn bluetooth(ligar: bool) {
    let _ = sh("bluetoothctl", &["power", if ligar { "on" } else { "off" }]);
}

pub fn volume(nivel: f64) {
    let _ = sh("wpctl", &["set-volume", "-l", "1.0", "@DEFAULT_AUDIO_SINK@", &format!("{:.2}", nivel.clamp(0.0, 1.0))]);
    crate::configuracoes_som::ao_mudar_volume();
}

pub fn mudo(m: bool) {
    let _ = sh("wpctl", &["set-mute", "@DEFAULT_AUDIO_SINK@", if m { "1" } else { "0" }]);
}

pub fn perfil(p: &str) {
    let _ = sh("powerprofilesctl", &["set", p]);
}

const BACKLIGHTS: &str = "/sys/class/backlight";

/// The light behind this computer's own screen.
#[derive(Debug, PartialEq)]
struct Backlight {
    name: String,
    value: u32,
    max: u32,
}

/// The one to use when there are several (a laptop with two graphics cards): the kernel asks for the firmware's first, then
/// the platform's, and the card's own last.
fn backlight(dir: &Path) -> Option<Backlight> {
    let one = |p: std::path::PathBuf| {
        let read = |f: &str| std::fs::read_to_string(p.join(f)).ok().map(|t| t.trim().to_string());
        let order = ["firmware", "platform"].iter().position(|k| read("type").as_deref() == Some(*k)).unwrap_or(2);
        let light = Backlight { name: p.file_name()?.to_str()?.into(), value: read("brightness")?.parse().ok()?, max: read("max_brightness")?.parse().ok().filter(|m| *m > 0)? };
        Some((order, light))
    };
    std::fs::read_dir(dir).ok()?.flatten().filter_map(|e| one(e.path())).min_by(|a, b| (a.0, &a.1.name).cmp(&(b.0, &b.1.name))).map(|(_, l)| l)
}

/// Asks logind, which lets the person of the session in front change it: the file itself is root's.
fn set_light(kind: &str, name: &str, value: u32) -> Result<(), String> {
    let bus = gtk::gio::bus_get_sync(gtk::gio::BusType::System, gtk::gio::Cancellable::NONE).map_err(|e| e.to_string())?;
    bus.call_sync(Some("org.freedesktop.login1"), "/org/freedesktop/login1/session/auto", "org.freedesktop.login1.Session", "SetBrightness",
        Some(&(kind, name, value).to_variant()), None, gtk::gio::DBusCallFlags::NONE, 2000, gtk::gio::Cancellable::NONE).map(|_| ()).map_err(|e| e.to_string())
}

/// The level of a light for `v` (0 to 1): never off, nor so low that the screen cannot be read.
fn light_level(v: f64, max: u32) -> u32 {
    ((v.clamp(0.05, 1.0) * f64::from(max)).round() as u32).clamp(1, max.max(1))
}

/// The level so many points (of a hundred) from this one: at least one level away (a light of 7 levels has none 5 points
/// away), and never off.
fn light_step(value: u32, max: u32, points: f64) -> u32 {
    let by = ((points.abs() / 100.0 * f64::from(max)).round() as u32).max(1);
    if points > 0.0 {
        value.saturating_add(by).min(max.max(1))
    } else if points < 0.0 {
        // (one already below the lowest we give does not go up when it is asked to go down)
        value.saturating_sub(by).max(light_level(0.0, max).min(value)).max(1)
    } else {
        value
    }
}

/// Sets the light to what `level` says, and what it is then (0 to 1): None when this screen has no light of the
/// computer's to change, an error when it has one and it did not change.
fn change_light(level: impl Fn(&Backlight) -> u32) -> Result<Option<f64>, String> {
    let Some(l) = backlight(Path::new(BACKLIGHTS)) else { return Ok(None) };
    let to = level(&l);
    set_light("backlight", &l.name, to).inspect_err(|e| eprintln!("kalango-shell: brilho: {e}"))?;
    Ok(Some(f64::from(to) / f64::from(l.max)))
}

/// The screen's light at `v` (0 to 1).
pub fn brilho(v: f64) -> Result<Option<f64>, String> {
    change_light(|l| light_level(v, l.max))
}

/// The brightness keys: so many points (of a hundred) more or less.
pub fn brighten(points: f64) -> Result<Option<f64>, String> {
    change_light(|l| light_step(l.value, l.max, points))
}

// ------------------------------------------------------------------ luz noturna

static NIGHT_LIGHT: std::sync::Mutex<Option<std::process::Child>> = std::sync::Mutex::new(None);
/// The compositor has no gamma control on this screen (wlsunset quits at once): night light is unavailable.
static NO_GAMMA: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn night_light_unavailable() -> bool {
    NO_GAMMA.load(std::sync::atomic::Ordering::Relaxed)
}

fn night_light_on() -> bool {
    let mut g = NIGHT_LIGHT.lock().unwrap();
    match g.as_mut().map(|c| c.try_wait()) {
        Some(Ok(None)) => true,
        Some(_) => {
            *g = None;
            false
        }
        None => false,
    }
}

/// Night light: warm colors (the person's warmth, 3500 K unless chosen in Settings › Display) through the
/// compositor's gamma control (wlsunset). Off restores the colors (wlsunset resets the gamma when it ends).
pub fn luz_noturna(on: bool) {
    let temp = crate::configuracoes::ajustes()["luz_noturna_temperatura"].as_u64().map(|t| t.clamp(2500, 5500) as u32).unwrap_or(3500);
    luz_noturna_com(on, temp);
}

/// With this warmth (kelvin): again when it changes.
pub fn luz_noturna_com(on: bool, temp: u32) {
    night_light_with("wlsunset", on, temp);
}

pub fn luz_noturna_ligada() -> bool {
    night_light_on()
}

fn night_light_with(bin: &str, on: bool, temp: u32) {
    let mut g = NIGHT_LIGHT.lock().unwrap();
    if let Some(mut c) = g.take() {
        let _ = c.kill();
        let _ = c.wait();
    }
    if on {
        // low and high temperatures almost equal: warm all the time, until the shell turns it off
        let debug = std::env::var_os("KALANGO_SHELL_DEBUG").is_some();
        let err = if debug { std::process::Stdio::inherit() } else { std::process::Stdio::null() };
        let (t, t2) = (temp.to_string(), (temp + 1).to_string());
        *g = kalango_proc::command(bin).args(["-t", t.as_str(), "-T", t2.as_str()]).stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null()).stderr(err).spawn().ok();
        // without gamma control (a nested session, some virtual screens) wlsunset quits right away
        std::thread::sleep(std::time::Duration::from_millis(500));
        if let Some(Ok(Some(_))) = g.as_mut().map(|c| c.try_wait()) {
            *g = None;
            NO_GAMMA.store(true, std::sync::atomic::Ordering::Relaxed);
            if debug {
                eprintln!("debug controles: luz noturna indisponível: o compositor não oferece controle de gama nesta tela");
            }
        }
    }
}

/// Seconds until the next 06:00 (night light turns itself off then).
pub fn until_morning() -> u64 {
    let now = glib::DateTime::now_local();
    let Ok(now) = now else { return 8 * 3600 };
    let mut six = glib::DateTime::from_local(now.year(), now.month(), now.day_of_month(), 6, 0, 0.0).unwrap_or(now.clone());
    if six.to_unix() <= now.to_unix() {
        six = six.add_days(1).unwrap_or(six);
    }
    (six.to_unix() - now.to_unix()).max(60) as u64
}

// ------------------------------------------------------------------ pausar agentes

/// The person's agent engines (`kalango-agente --json`): the side bar conversation and the command bar's answers.
pub fn agent_pids() -> Vec<i32> {
    let me = std::fs::metadata("/proc/self").map(|m| { use std::os::unix::fs::MetadataExt; m.uid() }).unwrap_or(u32::MAX);
    let mut out = Vec::new();
    for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse::<i32>() else { continue };
        let owner = { use std::os::unix::fs::MetadataExt; e.metadata().map(|m| m.uid()).unwrap_or(u32::MAX) };
        if owner != me {
            continue;
        }
        let Ok(cmd) = std::fs::read(format!("/proc/{pid}/cmdline")) else { continue };
        let args: Vec<&[u8]> = cmd.split(|b| *b == 0).collect();
        let exe_ok = args.first().map(|a| a.ends_with(b"kalango-agente")).unwrap_or(false);
        if exe_ok && args.iter().any(|a| *a == b"--json") {
            out.push(pid);
        }
    }
    out
}

pub fn is_stopped(pid: i32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()
        .and_then(|s| s.rsplit_once(") ").map(|(_, rest)| rest.starts_with('T') || rest.starts_with('t'))).unwrap_or(false)
}

/// Pause (freeze where it is) or resume one process.
pub fn pausar_processo(pid: i32, pause: bool) {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    const SIGCONT: i32 = 18;
    const SIGSTOP: i32 = 19;
    if pid > 0 {
        unsafe {
            kill(pid, if pause { SIGSTOP } else { SIGCONT });
        }
    }
}

/// Pause (freeze where they are) or resume the person's agents.
pub fn pausar_agentes(pause: bool) {
    for pid in agent_pids() {
        pausar_processo(pid, pause);
    }
}

// ------------------------------------------------------------------ desempenho

/// Uso de CPU entre duas leituras de /proc/stat.
#[derive(Default, Clone, Copy)]
pub struct Cpu {
    total: u64,
    ocioso: u64,
}

impl Cpu {
    pub fn ler() -> Cpu {
        let t = std::fs::read_to_string("/proc/stat").unwrap_or_default();
        let v: Vec<u64> = t.lines().next().unwrap_or("").split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
        Cpu { total: v.iter().sum(), ocioso: v.get(3).copied().unwrap_or(0) + v.get(4).copied().unwrap_or(0) }
    }
    pub fn uso_desde(&self, antes: &Cpu) -> f64 {
        let dt = self.total.saturating_sub(antes.total) as f64;
        if dt == 0.0 { 0.0 } else { 1.0 - self.ocioso.saturating_sub(antes.ocioso) as f64 / dt }
    }
}

pub fn nucleos_ghz() -> (usize, f64) {
    let info = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let mhz: Vec<f64> = info.lines().filter_map(|l| l.strip_prefix("cpu MHz")?.split(':').nth(1)?.trim().parse().ok()).collect();
    let n = mhz.len().max(1);
    (n, mhz.iter().cloned().fold(0.0, f64::max) / 1000.0)
}

/// (uso %, temperatura °C, nome) da GPU NVIDIA.
pub fn gpu() -> Option<(u8, u8, String)> {
    let o = sh("nvidia-smi", &["--query-gpu=utilization.gpu,temperature.gpu,name", "--format=csv,noheader,nounits"])?;
    let f: Vec<&str> = o.lines().next()?.split(", ").collect();
    Some((f.first()?.trim().parse().ok()?, f.get(1)?.trim().parse().ok()?, f.get(2)?.trim().replace("NVIDIA GeForce ", "")))
}

#[cfg(test)]
mod tests {
    use super::{light_level, light_step};

    #[test]
    fn a_brightness_key_always_moves_the_light_and_never_puts_it_out() {
        for max in (2..=24).chain([100, 255, 937, 19200]) {
            let mut at = max;
            let mut seen = vec![at];
            loop {
                let next = light_step(at, max, -5.0);
                assert!(next >= 1, "{max}: off");
                if next == at {
                    break;
                }
                assert!(next < at, "{max}: {at} went to {next}");
                at = next;
                seen.push(at);
            }
            assert_eq!(at, light_level(0.0, max), "{max}: the lowest");
            assert!(seen.len() <= 24, "{max}: {} keys to go down", seen.len());
            while at < max {
                let next = light_step(at, max, 5.0);
                assert!(next > at && next <= max, "{max}: {at} went to {next}");
                at = next;
            }
            assert_eq!(light_step(max, max, 5.0), max);
        }
        // a light that something else left lower than we do, or off
        assert_eq!(light_step(3, 100, -5.0), 3);
        assert_eq!(light_step(0, 100, -5.0), 1);
        assert_eq!(light_step(0, 7, 5.0), 1);
        assert_eq!(light_step(50, 100, 0.0), 50);
        assert_eq!((light_level(0.0, 7), light_level(0.5, 7), light_level(1.0, 7), light_level(0.0, 100)), (1, 4, 7, 5));
    }
    #[test]
    fn pausing_freezes_only_agent_engines_and_resumes_them() {
        // a stand-in engine: a process whose name and arguments look like `kalango-agente --json`
        use std::os::unix::process::CommandExt;
        // "; true" keeps the shell itself running (no exec of the last command)
        let mut child = kalango_proc::command("/bin/sh").arg0("/usr/libexec/kalango-agente")
            .args(["-c", "sleep 30; true", "x", "--json"]).spawn().unwrap();
        let mut other = kalango_proc::command("/bin/sleep").arg("30").spawn().unwrap();
        let pid = child.id() as i32;
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(super::agent_pids().contains(&pid));
        assert!(!super::agent_pids().contains(&(other.id() as i32)));
        super::pausar_agentes(true);
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(super::is_stopped(pid));
        assert!(!super::is_stopped(other.id() as i32));
        super::pausar_agentes(false);
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(!super::is_stopped(pid));
        let _ = child.kill();
        let _ = other.kill();
        let _ = child.wait();
        let _ = other.wait();
    }

    #[test]
    fn night_light_runs_and_stops_or_reports_no_gamma() {
        let dir = std::env::temp_dir().join(format!("kalango-noturna-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ok = dir.join("wlsunset-ok");
        let sem_gama = dir.join("wlsunset-sem-gama");
        // written by a child: a script this process held open for writing could be inherited by another test's fork
        // and fail to run ("text file busy") when the tests run in parallel
        crate::pam::tests::escrever_por_filho(&ok, "#!/bin/sh\nexec sleep 30\n");
        crate::pam::tests::escrever_por_filho(&sem_gama, "#!/bin/sh\necho 'gamma_control_manager missing' >&2\nexit 1\n");
        // a screen with gamma control: it keeps running until turned off
        super::night_light_with(ok.to_str().unwrap(), true, 3500);
        assert!(super::night_light_on() && !super::night_light_unavailable());
        super::night_light_with(ok.to_str().unwrap(), false, 3500);
        assert!(!super::night_light_on());
        // a screen without: it says so, and nothing is left running
        super::night_light_with(sem_gama.to_str().unwrap(), true, 3500);
        assert!(!super::night_light_on() && super::night_light_unavailable());
        super::NO_GAMMA.store(false, std::sync::atomic::Ordering::Relaxed);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn morning_is_within_a_day() {
        let s = super::until_morning();
        assert!((60..=24 * 3600).contains(&s));
    }
}

#[cfg(test)]
mod timeout_tests {
    use super::output_timeout;
    use std::time::{Duration, Instant};

    #[test]
    fn the_light_of_the_screen_is_the_one_the_kernel_prefers() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(super::backlight(d.path()), None);
        for (name, kind, value, max) in [("amdgpu_bl1", "raw", "10", "255"), ("nvidia_0", "raw", "5", "100"), ("ideapad", "platform", "7", "15"), ("broken", "firmware", "7", "0")] {
            let p = d.path().join(name);
            std::fs::create_dir(&p).unwrap();
            for (f, t) in [("type", kind), ("brightness", value), ("max_brightness", max)] {
                std::fs::write(p.join(f), format!("{t}\n")).unwrap();
            }
        }
        let name = || super::backlight(d.path()).map(|l| (l.name, l.value, l.max));
        assert_eq!(name(), Some(("ideapad".into(), 7, 15)));
        std::fs::remove_dir_all(d.path().join("ideapad")).unwrap();
        assert_eq!(name(), Some(("amdgpu_bl1".into(), 10, 255)));
    }

    #[test]
    fn a_command_that_never_answers_is_given_up() {
        let t = Instant::now();
        let r = output_timeout(kalango_proc::command("sleep").arg("30"), Duration::from_millis(300));
        assert_eq!(r.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
        assert!(t.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn a_big_output_does_not_stall_it() {
        let o = output_timeout(kalango_proc::command("head").args(["-c", "200000", "/dev/zero"]), Duration::from_secs(5)).unwrap();
        assert_eq!(o.stdout.len(), 200_000);
    }

    #[test]
    fn a_quick_command_gives_its_output() {
        let o = output_timeout(kalango_proc::command("echo").arg("oi"), Duration::from_secs(5)).unwrap();
        assert!(o.status.success());
        assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "oi");
    }
}
