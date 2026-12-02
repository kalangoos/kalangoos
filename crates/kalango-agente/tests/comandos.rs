//! The command line, run as a program: what an unknown command, a probe or a real command does to the model servers.
//! No model is needed: the "server" here is an idle stand-in process (a `sleep` whose command line names
//! llama-server and its socket, as the engine checks), in a runtime folder of the test's own.

use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant, SystemTime};

fn engine(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kalango-agente"))
        .args(args)
        .env("XDG_RUNTIME_DIR", dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .env_remove("KALANGO_MODELO_SOCKET")
        .env_remove("KALANGO_MODELO_AUDIO_SOCKET")
        .env_remove("KALANGO_MODELO_VISAO_SOCKET")
        // (nowhere to reach kalangod: a run that wrongly went to the general agent fails instead of acting)
        .env("KALANGOD_SOCKET", dir.join("sem-kalangod.sock"))
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// An idle stand-in for the voice server this engine started: its pid file, and a "used" mark an hour old.
fn idle_audio_server(dir: &Path) -> Child {
    let sock = dir.join("kalango/modelo-audio.sock");
    std::fs::create_dir_all(sock.parent().unwrap()).unwrap();
    let child = Command::new("sleep").arg0(format!("llama-server --host {}", sock.display())).arg("60").spawn().unwrap();
    std::fs::write(sock.with_extension("pid"), child.id().to_string()).unwrap();
    let mark = std::fs::File::create(sock.with_extension("usado")).unwrap();
    mark.set_modified(SystemTime::now() - Duration::from_secs(3600)).unwrap();
    child
}

fn ended(child: &mut Child) -> bool {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(5) {
        if child.try_wait().unwrap().is_some() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

fn stop(mut child: Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// The old free-text form and a command of a newer build are errors (exit 2) that touch nothing: the idle server is
/// still there afterwards and no agent ran.
#[test]
fn an_unknown_command_fails_before_touching_anything() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = idle_audio_server(dir.path());
    for args in [&["libere", "espaço"][..], &["--json", "diretor-v9"], &["--json", "--desligadas=x", "faça", "algo"]] {
        let out = engine(dir.path(), args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
        assert!(text.contains("unknown command"), "{text}");
        assert!(!text.contains("\"tipo\":\"pronto\""), "{text}");
    }
    let out = engine(dir.path(), &["--json", "diretor-v9"]);
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["tipo"], "erro");
    assert_eq!(v["codigo"], "comando-desconhecido");
    assert!(!ended(&mut server), "an unknown command ended the idle server");
    stop(server);
}

/// `perguntar` without a request is a usage error, also before anything is touched.
#[test]
fn a_request_needs_its_text() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = idle_audio_server(dir.path());
    let out = engine(dir.path(), &["perguntar"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(!ended(&mut server));
    stop(server);
}

/// `capacidades` answers what this build understands and changes nothing: the idle server is still there.
#[test]
fn capabilities_are_a_pure_query() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = idle_audio_server(dir.path());
    for args in [&["--json", "capacidades"][..], &["capacidades"]] {
        let out = engine(dir.path(), args);
        assert!(out.status.success(), "{out:?}");
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["tipo"], "capacidades");
        assert!(v["comandos"].as_array().unwrap().iter().any(|c| c == "diretor"), "{v}");
        assert_eq!(v["protocolos"]["capacidades"], 1);
    }
    assert!(!ended(&mut server), "capacidades ended the idle server");
    assert!(!dir.path().join("data").exists() && !dir.path().join("state").exists(), "capacidades wrote files");
    stop(server);
}

/// A client can tell this build has `diretor` by reading the file, without running it.
#[test]
fn the_binary_carries_its_markers() {
    let bin = std::fs::read(env!("CARGO_BIN_EXE_kalango-agente")).unwrap();
    for m in ["kalango-agente:comando:diretor", "kalango-agente:comando:capacidades"] {
        assert!(bin.windows(m.len()).any(|w| w == m.as_bytes()), "{m} is not in the binary");
    }
}

/// (the control: a real command does end the idle server — so the tests above see a real difference)
#[test]
fn a_real_command_ends_idle_servers() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = idle_audio_server(dir.path());
    // `modelo nada`: a known command (it fails later, on the unknown kind, after the sweep)
    let out = engine(dir.path(), &["modelo", "nada"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(ended(&mut server), "the idle server was left running");
}
