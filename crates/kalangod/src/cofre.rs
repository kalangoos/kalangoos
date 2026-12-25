//! Cofre de segredos do usuário (tokens de conectores, chaves de API), fora dos arquivos de configuração.
//!
//! Guarda no chaveiro do sistema (Secret Service, o mesmo do GNOME, via `secret-tool`), que fica criptografado e
//! destrancado com a sessão. Sem chaveiro (servidor, VM, teste), usa um arquivo 0600 em
//! `~/.local/share/kalango/cofre.json`, protegido: nenhum agente nem conector o alcança, nem a pasta `cofre.json.d` ao lado,
//! onde ficam a trava e o arquivo temporário de cada gravação (que tem todos os segredos).
//! `KALANGO_COFRE=arquivo|chaveiro` força o modo.
//!
//! Os manifestos de conector citam segredos como `cofre:NOME`; o valor só é lido na hora de subir o conector e só
//! vai para o ambiente dele.

use kalango_i18n::{tr, trf};
use serde_json::{Map, Value};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;

fn valid(nome: &str) -> Result<&str, String> {
    let ok = !nome.is_empty() && nome.len() <= 128 && !nome.starts_with('-') && nome.chars().all(|c| c.is_ascii_alphanumeric() || "._:-".contains(c));
    if ok { Ok(nome) } else { Err(trf("invalid secret name: {name}", &[("name", format!("{nome:?}"))])) }
}

enum Modo {
    Chaveiro,
    Arquivo,
}

/// The vault is in the folder of who runs the command. Root with somebody else's HOME (sudo -E) would write as root where
/// that person decides what each name is: refused before anything is touched.
pub fn own_folder() -> Result<(), String> {
    belongs_to(&file(), nix::unistd::geteuid().as_raw())
}

fn belongs_to(file: &Path, me: u32) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    // (each folder on the way that is there: one of another account anywhere decides what the rest of the path is)
    for d in file.ancestors().skip(1).filter(|d| !d.as_os_str().is_empty()) {
        if d.metadata().is_ok_and(|m| m.uid() != me && m.uid() != 0) {
            return Err(trf("{folder} belongs to another account: run this as that person, without sudo", &[("folder", d.display().to_string())]));
        }
    }
    Ok(())
}

fn modo() -> Modo {
    match crate::trusted::text("KALANGO_COFRE").as_deref() {
        Some("arquivo") => Modo::Arquivo,
        Some("chaveiro") => Modo::Chaveiro,
        _ if crate::restore::which("secret-tool") && crate::trusted::variable("DBUS_SESSION_BUS_ADDRESS").is_some() => Modo::Chaveiro,
        _ => Modo::Arquivo,
    }
}

pub fn file() -> PathBuf {
    let base = crate::trusted::variable("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(crate::trusted::variable("HOME").unwrap_or_default()).join(".local/share"));
    base.join("kalango/cofre.json")
}

/// (an error when the file is there and cannot be read: a change would write it again without the other secrets)
fn read_file(f: &Path) -> Result<Map<String, Value>, String> {
    match kalango_files::read_json(f) {
        Ok(Some(Value::Object(m))) => Ok(m),
        Ok(_) => Ok(Map::new()),
        Err(e) => Err(format!("{}: {e}", f.display())),
    }
}

fn change_file(f: &Path, change: impl FnOnce(&mut Map<String, Value>)) -> Result<(), String> {
    let dir = f.parent().unwrap();
    // (whoever writes: a folder of another account decides where the secret ends up, and root would write it for them)
    belongs_to(f, nix::unistd::geteuid().as_raw())?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    kalango_files::Secrets::at(f).change(change).map_err(|e| format!("{}: {e}", f.display()))
}

/// Takes away the temporary file a killed process may have left.
pub fn sweep() {
    if own_folder().is_err() {
        return;
    }
    if let Err(e) = kalango_files::Secrets::at(file()).sweep() {
        eprintln!("kalangod: {}: {e}", file().display());
    }
}

fn secret_tool(args: &[&str], input: Option<&str>) -> Result<String, String> {
    let mut c = kalango_proc::command("secret-tool");
    c.args(args).stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut ch = c.spawn().map_err(|e| format!("secret-tool: {e}"))?;
    if let Some(i) = input {
        ch.stdin.take().unwrap().write_all(i.as_bytes()).map_err(|e| e.to_string())?;
    }
    let o = ch.wait_with_output().map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(String::from_utf8_lossy(&o.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

/// Guarda (ou troca) um segredo. Devolve onde ficou.
pub fn put(nome: &str, valor: &str) -> Result<&'static str, String> {
    let nome = valid(nome)?;
    match modo() {
        Modo::Chaveiro => {
            secret_tool(&["store", &format!("--label=KalangoOS: {nome}"), "app", "kalango", "nome", nome], Some(valor))?;
            Ok(tr("system keyring"))
        }
        Modo::Arquivo => {
            change_file(&file(), |m| {
                m.insert(nome.into(), Value::String(valor.into()));
            })?;
            Ok(tr("protected file"))
        }
    }
}

/// The secrets `kalangod cofre ler` may print: the token of the models' private server, nothing else.
pub const READABLE: &[&str] = &["kalango.modelos.token"];

pub fn get(nome: &str) -> Result<Option<String>, String> {
    let nome = valid(nome)?;
    Ok(match modo() {
        Modo::Chaveiro => secret_tool(&["lookup", "app", "kalango", "nome", nome], None).ok().filter(|v| !v.is_empty()),
        Modo::Arquivo => read_file(&file())?.get(nome).and_then(Value::as_str).map(str::to_string),
    })
}

pub fn delete(nome: &str) -> Result<bool, String> {
    let nome = valid(nome)?;
    let existed = get(nome)?.is_some();
    match modo() {
        Modo::Chaveiro => {
            let _ = secret_tool(&["clear", "app", "kalango", "nome", nome], None);
        }
        Modo::Arquivo => {
            change_file(&file(), |m| {
                m.remove(nome);
            })?;
        }
    }
    Ok(existed)
}

/// Nomes dos segredos guardados (nunca os valores).
pub fn list() -> Result<Vec<String>, String> {
    let mut v: Vec<String> = match modo() {
        // o secret-tool põe os atributos na saída de erro (e os valores na padrão, que são descartados)
        Modo::Chaveiro => kalango_proc::command("secret-tool").args(["search", "--all", "app", "kalango"]).stdin(Stdio::null()).output()
            .map(|o| String::from_utf8_lossy(&o.stderr).lines().filter_map(|l| l.strip_prefix("attribute.nome = ").map(str::to_string)).collect())
            .map_err(|e| format!("secret-tool: {e}"))?,
        Modo::Arquivo => read_file(&file())?.keys().cloned().collect(),
    };
    v.sort();
    v.dedup();
    Ok(v)
}

/// Troca `cofre:NOME` pelo valor guardado; outros valores passam como estão.
pub fn resolve(v: &str) -> Result<String, String> {
    match v.strip_prefix("cofre:") {
        Some(nome) => get(nome)?.ok_or(trf("the secret '{name}' is not in the vault (kalangod cofre guardar {name})", &[("name", nome.to_string())])),
        None => Ok(v.to_string()),
    }
}

/// Lê um valor do terminal sem mostrar o que é digitado (ou da entrada padrão, se não for terminal).
pub fn read_secret_stdin() -> Result<String, String> {
    let fd = 0;
    let tty = unsafe { libc::isatty(fd) } == 1;
    let mut old: libc::termios = unsafe { std::mem::zeroed() };
    if tty {
        eprint!("{}", tr("value (not shown on screen): "));
        unsafe {
            libc::tcgetattr(fd, &mut old);
            let mut t = old;
            t.c_lflag &= !libc::ECHO;
            libc::tcsetattr(fd, libc::TCSANOW, &t);
        }
    }
    let mut s = String::new();
    let r = std::io::stdin().read_line(&mut s);
    if tty {
        unsafe { libc::tcsetattr(fd, libc::TCSANOW, &old) };
        eprintln!();
    }
    r.map_err(|e| e.to_string())?;
    let s = s.trim_end_matches(['\n', '\r']).to_string();
    if s.is_empty() {
        return Err(tr("empty value").into());
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_vault_of_another_account_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let me = nix::unistd::getuid().as_raw();
        let f = d.path().join(".local/share/kalango/cofre.json");
        assert!(belongs_to(&f, me).is_ok());
        assert!(belongs_to(&f, me + 1).unwrap_err().contains(&d.path().display().to_string()));
    }

    #[test]
    fn a_vault_that_cannot_be_read_is_not_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("kalango/cofre.json");
        let put = |k: &str| change_file(&f, |m| {
            m.insert(k.into(), "valor".into());
        });
        put("um").unwrap();
        put("dois").unwrap();
        assert_eq!(read_file(&f).unwrap().len(), 2);
        assert_eq!(f.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        let whole = std::fs::read_to_string(&f).unwrap();
        let half = &whole[..whole.len() / 2];
        std::fs::write(&f, half).unwrap();
        assert!(read_file(&f).is_err() && put("tres").is_err());
        assert_eq!(std::fs::read_to_string(&f).unwrap(), half, "the other secrets may still be taken from it");
    }
}
