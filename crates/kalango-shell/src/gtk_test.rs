//! What every test that needs GTK and a screen starts with (the approval screen's too: its crate takes this file).
//! `scripts/testes-gtk.sh` runs them, and fails when GTK starts anywhere else or when a test that asks for it here is not in
//! its list.

use std::io::Write;

/// Whether this run is one of `scripts/testes-gtk.sh` (KALANGO_TESTE_GTK): without it the test is skipped. With
/// KALANGO_TESTE_GTK_LISTA, a file, the test is skipped and its name goes there.
pub fn wanted() -> bool {
    if let Some(list) = std::env::var_os("KALANGO_TESTE_GTK_LISTA") {
        let name = std::thread::current().name().unwrap_or("?").to_string();
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(list).expect("the list of the GTK tests");
        f.write_all(format!("{name}\n").as_bytes()).expect("the list of the GTK tests");
        return false;
    }
    let wanted = std::env::var_os("KALANGO_TESTE_GTK").is_some();
    if !wanted {
        eprintln!("(sem KALANGO_TESTE_GTK e uma tela: pulado)");
    }
    wanted
}

/// GTK, started for the tests that need a screen, or false when they are to be skipped. GTK not starting is a failure: a
/// test that went back in silence would pass without running.
pub fn started() -> bool {
    if !wanted() {
        return false;
    }
    gtk::init().expect("KALANGO_TESTE_GTK is set and GTK does not start: no screen?");
    true
}
