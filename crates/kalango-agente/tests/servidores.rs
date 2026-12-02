//! The model servers with the real LFM3-Audio (llama.cpp), in a runtime folder of the test's own: two engine runs
//! that both need the server while it is not running start ONE server between them (the start lock), and its pid
//! file is there for the idle sweep. Each server the test started is ended by its exact pid at the end.

use std::path::Path;
use std::process::{Command, Stdio};

/// The pids of the llama-servers whose command line names `sock`.
fn servers_of(sock: &Path) -> Vec<i32> {
    let mut out = Vec::new();
    for e in std::fs::read_dir("/proc").unwrap().flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse::<i32>() else { continue };
        let Ok(cmd) = std::fs::read(format!("/proc/{pid}/cmdline")) else { continue };
        let cmd = String::from_utf8_lossy(&cmd).replace('\0', " ");
        if cmd.contains("llama-server") && cmd.contains(&sock.display().to_string()) {
            out.push(pid);
        }
    }
    out
}

fn end(pids: &[i32]) {
    for pid in pids {
        eprintln!("(ending the test's llama-server, pid {pid})");
        let _ = Command::new("kill").arg(pid.to_string()).status();
    }
}

#[test]
fn two_cold_starts_make_one_server() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("kalango/modelo-audio.sock");
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    let models = std::env::var_os("KALANGO_MODELOS").map(std::path::PathBuf::from).unwrap_or_else(|| home.join(".local/share/kalango/modelos"));
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_kalango-agente"))
            .args(["--json", "modelo", "audio"])
            .env("XDG_RUNTIME_DIR", dir.path())
            .env("XDG_STATE_HOME", dir.path().join("state"))
            // (the server's log goes to the test's folder; the models are read from where they are installed)
            .env("XDG_DATA_HOME", dir.path().join("data"))
            .env("KALANGO_MODELOS", &models)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let (a, b) = (run(), run());
    let (a, b) = (a.wait_with_output().unwrap(), b.wait_with_output().unwrap());
    let servers = servers_of(&sock);
    eprintln!("a: {a:?}\nb: {b:?}\nservers: {servers:?}");
    let pid_file = std::fs::read_to_string(sock.with_extension("pid")).ok();
    end(&servers);
    assert!(a.status.success() && b.status.success(), "{a:?} {b:?}");
    assert_eq!(servers.len(), 1, "two runs started {} servers", servers.len());
    assert_eq!(pid_file.and_then(|p| p.trim().parse::<i32>().ok()), Some(servers[0]), "the pid file names the server");
    for o in [&a, &b] {
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(v["tipo"], "pronto");
    }
}

/// One HTTP exchange over the server's Unix socket.
fn http(sock: &Path, method: &str, target: &str, body: &str) -> String {
    use std::io::{Read, Write};
    let mut s = std::os::unix::net::UnixStream::connect(sock).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(300))).unwrap();
    let head = format!(
        "{method} {target} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes()).unwrap();
    s.write_all(body.as_bytes()).unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    out
}

fn age_mark(sock: &Path) {
    let f = std::fs::File::options().create(true).truncate(false).write(true).open(sock.with_extension("usado")).unwrap();
    f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600)).unwrap();
}

/// The idle sweep never ends a server answering a request, even when its "used" mark is old; once the request is
/// over, the idle server is ended.
#[test]
fn the_sweep_spares_a_busy_server() {
    use std::time::{Duration, Instant};
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("kalango/modelo-audio.sock");
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    let models = std::env::var_os("KALANGO_MODELOS").map(std::path::PathBuf::from).unwrap_or_else(|| home.join(".local/share/kalango/modelos"));
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_kalango-agente"))
            .args(args)
            .env("XDG_RUNTIME_DIR", dir.path())
            .env("XDG_STATE_HOME", dir.path().join("state"))
            .env("XDG_DATA_HOME", dir.path().join("data"))
            .env("KALANGO_MODELOS", &models)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    let out = run(&["--json", "modelo", "audio"]);
    let servers = servers_of(&sock);
    assert!(out.status.success() && servers.len() == 1, "{out:?} {servers:?}");
    // a long answer (the end of text ignored), in the background
    let sock2 = sock.clone();
    let body = serde_json::json!({
        "messages": [{"role": "user", "content": "Conte de 1 a 3000, separando por vírgulas."}],
        "max_tokens": 1500, "ignore_eos": true, "temperature": 0,
    })
    .to_string();
    let long = std::thread::spawn(move || http(&sock2, "POST", "/v1/chat/completions", &body));
    let t0 = Instant::now();
    while !http(&sock, "GET", "/slots", "").contains("\"is_processing\":true") && t0.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(100));
    }
    age_mark(&sock);
    // `modelo nada`: a run that sweeps every server (it fails afterwards, on the unknown kind)
    let _ = run(&["modelo", "nada"]);
    let during = servers_of(&sock);
    let answer = long.join().unwrap();
    age_mark(&sock);
    let _ = run(&["modelo", "nada"]);
    let t1 = Instant::now();
    while !servers_of(&sock).is_empty() && t1.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let after = servers_of(&sock);
    end(&after);
    if during.is_empty() {
        end(&servers);
    }
    assert_eq!(during, servers, "the sweep ended a server answering a request");
    assert!(answer.starts_with("HTTP/1.1 200"), "{}", answer.chars().take(300).collect::<String>());
    assert!(after.is_empty(), "the idle server was left running");
}

/// A 16 kHz mono 16-bit WAV of `secs` seconds of a 440 Hz tone (no speech in it).
fn tone_wav(path: &Path, secs: f32) {
    let n = (16_000.0 * secs) as u32;
    let mut b = Vec::with_capacity(44 + 2 * n as usize);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + 2 * n).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&16_000u32.to_le_bytes());
    b.extend_from_slice(&32_000u32.to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(2 * n).to_le_bytes());
    for i in 0..n {
        let x = (i as f32 * 440.0 * std::f32::consts::TAU / 16_000.0).sin() * 12_000.0;
        b.extend_from_slice(&(x as i16).to_le_bytes());
    }
    std::fs::write(path, b).unwrap();
}

/// `--json transcrever` keeps its fields and adds how sure the model was ("confianca", "logprob_medio",
/// "prob_minima", "tokens"), from the real LFM3-Audio's token probabilities. With KALANGO_FALA_WAV (a clip of clear
/// speech), the speech must score above the tone.
#[test]
fn a_transcription_says_how_sure_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("kalango/modelo-audio.sock");
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    let models = std::env::var_os("KALANGO_MODELOS").map(std::path::PathBuf::from).unwrap_or_else(|| home.join(".local/share/kalango/modelos"));
    let tone = dir.path().join("tom.wav");
    tone_wav(&tone, 4.0);
    let transcribe = |wav: &Path| -> serde_json::Value {
        let out = Command::new(env!("CARGO_BIN_EXE_kalango-agente"))
            .args(["--json", "transcrever"])
            .arg(wav)
            .env("XDG_RUNTIME_DIR", dir.path())
            .env("XDG_STATE_HOME", dir.path().join("state"))
            .env("XDG_DATA_HOME", dir.path().join("data"))
            .env("KALANGO_MODELOS", &models)
            .env("LANGUAGE", "pt_BR")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        eprintln!("{wav:?}: {}", String::from_utf8_lossy(&out.stdout));
        serde_json::from_slice(&out.stdout).unwrap_or_default()
    };
    let t = transcribe(&tone);
    let speech = std::env::var_os("KALANGO_FALA_WAV").map(|p| transcribe(Path::new(&p)));
    end(&servers_of(&sock));
    assert_eq!(t["tipo"], "transcricao", "{t}");
    assert!(t["texto"].is_string());
    if !t["texto"].as_str().unwrap().is_empty() {
        let c = t["confianca"].as_f64().unwrap();
        assert!((0.0..=1.0).contains(&c), "{t}");
        assert!(t["prob_minima"].as_f64().unwrap() <= c && t["logprob_medio"].as_f64().unwrap() <= 0.0, "{t}");
        assert!(t["tokens"].as_u64().unwrap() > 0);
    }
    if let Some(s) = speech {
        assert!(s["confianca"].as_f64().unwrap() > t["confianca"].as_f64().unwrap_or(0.0), "speech {s} vs tone {t}");
    }
}
