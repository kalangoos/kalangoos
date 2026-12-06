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
    idle_server(dir, "modelo-audio.sock")
}

/// An idle stand-in for a server this engine started on the socket `name`.
fn idle_server(dir: &Path, name: &str) -> Child {
    let sock = dir.join("kalango").join(name);
    std::fs::create_dir_all(sock.parent().unwrap()).unwrap();
    let child = Command::new("sleep").arg0(format!("llama-server --host {}", sock.display())).arg("60").spawn().unwrap();
    std::fs::write(sock.with_extension("pid"), child.id().to_string()).unwrap();
    // (the stand-in counts once its command line is there)
    let t0 = Instant::now();
    while !std::fs::read(format!("/proc/{}/cmdline", child.id())).unwrap_or_default().starts_with(b"llama-server")
        && t0.elapsed() < Duration::from_secs(5)
    {
        std::thread::sleep(Duration::from_millis(10));
    }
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
    for m in ["kalango-agente:comando:diretor", "kalango-agente:comando:capacidades", "kalango-agente:comando:traduzir"] {
        assert!(bin.windows(m.len()).any(|w| w == m.as_bytes()), "{m} is not in the binary");
    }
}

/// Model files and a llama-server for the start tests: empty files (no model runs here) and a script that only
/// notes that it was started, then fails.
fn fake_install(dir: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let models = dir.join("modelos");
    std::fs::create_dir_all(&models).unwrap();
    for f in ["LFM3-Omni-2B-Q4_K_M.gguf", "mmproj-LFM3-Omni-2B-Q8_0.gguf"] {
        std::fs::write(models.join(f), b"").unwrap();
    }
    let started = dir.join("iniciou");
    let bin = dir.join("llama-server");
    std::fs::write(&bin, format!("#!/bin/sh\necho $$ >> {}\nexit 1\n", started.display())).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    (models, bin)
}

fn start_omni(dir: &Path, models: &Path, bin: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kalango-agente"))
        .args(["modelo", "omni"])
        .env("XDG_RUNTIME_DIR", dir)
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .env("KALANGO_MODELOS", models)
        .env("KALANGO_LLAMA_SERVER", bin)
        .env("LANGUAGE", "en")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// A server an earlier run left loading (its pid file, its process still there) is waited for, never doubled by a
/// second one; when it ends, the run says so.
#[test]
fn a_server_still_loading_is_not_started_twice() {
    let dir = tempfile::tempdir().unwrap();
    let (models, bin) = fake_install(dir.path());
    let sock = dir.path().join("kalango/modelo-omni.sock");
    std::fs::create_dir_all(sock.parent().unwrap()).unwrap();
    // (a "server" still loading: it never answers, and is gone after 3 s)
    let mut loading = Command::new("sleep").arg0(format!("llama-server --host {}", sock.display())).arg("3").spawn().unwrap();
    std::fs::write(sock.with_extension("pid"), loading.id().to_string()).unwrap();
    let out = start_omni(dir.path(), &models, &bin);
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(err.contains("still starting") && err.contains("stopped while starting"), "{err}");
    assert!(!dir.path().join("iniciou").exists(), "a second server was started");
    let _ = loading.wait();
    // (the control: with nothing under way, the run starts one, and its pid file is written before the wait)
    let out = start_omni(dir.path(), &models, &bin);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(std::fs::read_to_string(dir.path().join("iniciou")).unwrap().lines().count(), 1);
}

/// The idle text server ends too (it used to live forever); the server the run is about to use is left alone, and a
/// probe (`modelo lista`) ends nothing.
#[test]
fn the_idle_sweep_covers_the_text_server() {
    let dir = tempfile::tempdir().unwrap();
    let mut text = idle_server(dir.path(), "modelo.sock");
    let mut audio = idle_audio_server(dir.path());
    let out = engine(dir.path(), &["--json", "modelo", "lista"]);
    assert!(out.status.success(), "{out:?}");
    assert!(!ended(&mut text) && !ended(&mut audio), "a probe ended a server");
    // a transcription (of a file that is not there: it fails after the sweep) keeps the voice server
    let out = engine(dir.path(), &["--json", "transcrever", "/nao/existe.wav"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(ended(&mut text), "the idle text server was left running");
    assert!(!ended(&mut audio), "the server about to be used was ended");
    stop(audio);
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
