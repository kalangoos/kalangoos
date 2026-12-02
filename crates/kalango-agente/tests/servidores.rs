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
