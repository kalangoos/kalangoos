//! What every test that needs GTK and a screen starts with.

/// Whether this run has GTK for the tests that need a screen (`scripts/testes-gtk.sh`). Without KALANGO_TESTE_GTK they are
/// skipped; with it, GTK not starting is a failure: a test that went back in silence would pass without running.
pub fn started() -> bool {
    if std::env::var_os("KALANGO_TESTE_GTK").is_none() {
        eprintln!("(sem KALANGO_TESTE_GTK e uma tela: pulado)");
        return false;
    }
    gtk::init().expect("KALANGO_TESTE_GTK is set and GTK does not start: no screen?");
    true
}
