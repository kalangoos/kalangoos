//! The vault in a file, as the programs use it: each `kalangod` a process of its own.

use std::io::Write;
use std::path::Path;
use std::process::{Child, Output, Stdio};

fn start(home: &Path, args: &[&str]) -> Child {
    kalango_proc::command(env!("CARGO_BIN_EXE_kalangod"))
        .args(["cofre"])
        .args(args)
        .env("HOME", home)
        .env_remove("XDG_DATA_HOME")
        .env("KALANGO_COFRE", "arquivo")
        .env("LANG", "C")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn run(home: &Path, args: &[&str]) -> Output {
    start(home, args).wait_with_output().unwrap()
}

#[test]
fn secrets_kept_at_the_same_time_by_several_processes_all_stay() {
    let home = tempfile::tempdir().unwrap();
    let all: Vec<Child> = (0..13).map(|n| start(home.path(), &["guardar", &format!("segredo-{n}")])).collect();
    // (all of them are running and waiting for the value before the first one gets it)
    let all: Vec<Child> = all
        .into_iter()
        .map(|mut c| {
            writeln!(c.stdin.take().unwrap(), "valor").unwrap();
            c
        })
        .collect();
    for c in all {
        let o = c.wait_with_output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
    let o = run(home.path(), &["listar"]);
    assert!(o.status.success());
    assert_eq!(String::from_utf8_lossy(&o.stdout).lines().count(), 13, "{}", String::from_utf8_lossy(&o.stdout));
}

#[test]
fn a_vault_that_cannot_be_read_is_not_an_empty_one() {
    let home = tempfile::tempdir().unwrap();
    let o = run(home.path(), &["listar"]);
    assert!(o.status.success() && o.stdout.is_empty(), "no vault yet: an empty list");
    let vault = home.path().join(".local/share/kalango/cofre.json");
    std::fs::create_dir_all(vault.parent().unwrap()).unwrap();
    std::fs::write(&vault, "{\"um\": \"1").unwrap();
    let o = run(home.path(), &["listar"]);
    assert!(!o.status.success() && o.stdout.is_empty());
    assert!(String::from_utf8_lossy(&o.stderr).contains("cofre.json"), "{}", String::from_utf8_lossy(&o.stderr));
}
