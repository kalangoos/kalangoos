//! The check behind the image's GPL source offer for niri (`imagem/niri-confere.sh`) is a shell script: its own tests
//! (`imagem/testar-niri-confere.sh`, invented niri folders and binaries, only git needed) run here so the CI runs them.
use std::path::Path;
use std::process::Command;

#[test]
fn the_niri_source_check_accepts_the_two_true_cases_and_refuses_the_rest() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = Command::new("bash").arg("imagem/testar-niri-confere.sh").current_dir(&root).output().expect("bash runs");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "imagem/testar-niri-confere.sh:\n{text}\n{}", String::from_utf8_lossy(&out.stderr));
    assert!(text.lines().filter(|l| l.starts_with("ok ")).count() >= 25 && !text.contains("FALHOU"), "{text}");
}
