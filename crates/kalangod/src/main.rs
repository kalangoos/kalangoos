//! kalangod · o MCP do sistema KalangoOS.
//!
//! Uso:
//!   kalangod servir [--config ARQ] [--dev PASTA] [--simular]   inicia o serviço (como root em produção)
//!   kalangod mcp                                              ponte stdio ⇄ soquete, para clientes MCP (ex.: Claude Code)
//!   kalangod pendentes                                        aprovações esperando você
//!   kalangod aprovar ID | negar ID                            decide uma aprovação (num terminal: presencial)
//!   kalangod quem                                             como o kalangod enxerga este processo
//!   kalangod tela pessoa|parar|estado                         controle da tela por um agente (niri e o shell chamam)
//!   kalangod ferramentas                                      ferramentas disponíveis para este processo
//!   kalangod conector testar|rodar|entrar MANIFESTO           conector MCP de terceiros (local isolado ou remoto)
//!   kalangod cofre guardar|ler|apagar NOME | cofre listar     segredos dos conectores e do download de modelos (chaveiro do sistema)
//!
//! O soquete padrão é /run/kalango/mcp.sock; KALANGOD_SOCKET muda isso.

#![deny(clippy::disallowed_methods)]

/// The unit tests of this program read English from `tr()` whatever language the machine is set to: the language is fixed
/// before `main` runs, because the catalog is chosen once, at the first use.
#[cfg(test)]
#[used]
#[link_section = ".init_array"]
static ENGLISH_FOR_TESTS: extern "C" fn() = {
    extern "C" fn set() {
        unsafe {
            libc::setenv(c"LANGUAGE".as_ptr(), c"".as_ptr(), 1);
            libc::setenv(c"LC_ALL".as_ptr(), c"C".as_ptr(), 1);
        }
    }
    set
};

mod accounts;
mod allowlist;
mod approval;
mod apt;
mod cofre;
mod d1_marks;
mod deb822;
mod deb_files;
mod remoto;
mod conector;
mod guard;
mod guest;
mod guest_system;
mod limits;
mod peer;
mod person_fs;
mod policy;
mod redes;
mod remote_control;
mod restore;
mod sandbox;
mod screen;
mod screen_control;
mod server;
mod startup;
mod sweep;
mod timeline;
mod tools;
mod trusted;

use kalango_i18n::{tr, trf};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

fn socket_path() -> PathBuf {
    crate::trusted::variable("KALANGOD_SOCKET").map(PathBuf::from).unwrap_or_else(|| "/run/kalango/mcp.sock".into())
}

fn rpc(method: &str, params: Value) -> Result<Value, String> {
    let s = UnixStream::connect(socket_path()).map_err(|e| trf("kalangod is not running at {socket}: {error}", &[("socket", socket_path().display().to_string()), ("error", e.to_string())]))?;
    let mut w = s.try_clone().map_err(|e| e.to_string())?;
    writeln!(w, "{}", json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})).map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
    if let Some(e) = v.get("error") {
        return Err(e["message"].as_str().unwrap_or("erro").to_string());
    }
    Ok(v["result"].clone())
}

/// Ponte para clientes MCP que falam por stdio.
fn bridge() -> std::io::Result<()> {
    // (the service went away, or is starting again: the agent hears it now, by its bridge ending, and can connect again)
    let closed = || {
        eprintln!("kalangod mcp: {}", std::io::Error::from(std::io::ErrorKind::ConnectionReset));
        std::process::exit(1);
    };
    carry(std::io::stdin().lock(), std::io::stdout(), UnixStream::connect(socket_path())?, crate::peer::nobody_behind_me, closed)
}

/// Carries the client's lines to kalangod and its answers back, until the client's side ends; then until kalangod has
/// answered what it had already been sent. Nothing there waits for the person (kalangod drops what it was asking as soon
/// as `ended` says so, or this side closes), and an action that takes long still has its answer carried.
///
/// The client's side is read all the time, never only when kalangod takes more: while it asks the person it takes nothing,
/// and with the socket full of the client's next calls the end of the client would go unseen, its card still on the screen.
/// `closed` is called when it is kalangod that ends the connection, once its last answer was carried: this thread is
/// waiting for the client then, and would only find out at its next call.
fn carry(
    from_client: impl BufRead, mut to_client: impl Write + Send + 'static, s: UnixStream, ended: impl FnOnce(), closed: impl FnOnce() + Send + 'static,
) -> std::io::Result<()> {
    let client_left = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let left = client_left.clone();
    let mut to_sock = s.try_clone()?;
    let from_sock = s;
    let answers = std::thread::spawn(move || {
        for line in BufReader::new(from_sock).lines().map_while(Result::ok) {
            if writeln!(to_client, "{line}").and_then(|_| to_client.flush()).is_err() {
                return;
            }
        }
        if !left.load(std::sync::atomic::Ordering::SeqCst) {
            closed();
        }
    });
    let (queue, lines) = std::sync::mpsc::channel::<Vec<u8>>();
    let calls = std::thread::spawn(move || {
        let sent = lines.iter().try_for_each(|line| to_sock.write_all(&line));
        // (kalangod closes the connection after the last answer)
        let _ = to_sock.shutdown(std::net::Shutdown::Write);
        sent
    });
    // (bytes, not text: what is not UTF-8 is for kalangod to refuse, not the end of the client)
    for mut line in from_client.split(b'\n').map_while(Result::ok) {
        line.push(b'\n');
        if queue.send(line).is_err() {
            break; // kalangod closed the connection
        }
    }
    // The agent is gone: kalangod drops what it was asking the person for it, and asks nothing more (`approval::Asker`).
    // What it had been sent and needs nobody is still done and answered.
    client_left.store(true, std::sync::atomic::Ordering::SeqCst);
    ended();
    drop(queue);
    let sent = calls.join().unwrap_or(Ok(()));
    let _ = answers.join();
    sent
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let res: Result<(), String> = match a.as_slice() {
        ["__auxiliar"] => sandbox::helper_main(),
        // Kalango Mind as the caller (`tools::conhecimento`): one request to the service, with the caller's uid and gid
        ["__mind", sock, ms] => tools::conhecimento::helper_main(sock, ms),
        ["__tarefa", plano] => limits::task_main(plano),
        ["convidado-limpar"] => {
            trusted::clean_environment();
            guest::clean(|uid| rpc("kalango/convidado_saiu", json!({"uid": uid})).map(drop)).map(|()| println!("{}", kalango_i18n::tr("the guest left, and nothing of it stays")))
        }
        ["placa-reserva"] => {
            trusted::clean_environment();
            std::process::exit(tools::driver::fallback());
        }
        ["servir", rest @ ..] => {
            // (a relative path on the command line is from where kalangod was started, which it leaves)
            let started_in = std::env::current_dir().unwrap_or_else(|_| "/".into());
            trusted::clean_environment();
            let mut cfg = policy::Config::system_default();
            let mut i = 0;
            while i < rest.len() {
                match rest[i] {
                    "--config" => {
                        cfg = policy::Config::load(&started_in.join(rest.get(i + 1).copied().unwrap_or(""))).unwrap_or_else(|e| {
                            eprintln!("kalangod: {e}");
                            std::process::exit(2)
                        });
                        i += 1;
                    }
                    "--dev" => {
                        cfg = policy::Config::dev(&started_in.join(rest.get(i + 1).copied().unwrap_or("/tmp/kalangod")));
                        i += 1;
                    }
                    "--simular" => cfg.dry_run = true,
                    "--sem-terminal" => cfg.approval_requires_tty = false,
                    o => {
                        eprintln!("{}", trf("unknown option: {option}", &[("option", o.to_string())]));
                        std::process::exit(2)
                    }
                }
                i += 1;
            }
            server::serve(cfg).map_err(|e| e.to_string())
        }
        ["mcp"] => bridge().map_err(|e| trf("kalangod is not running at {socket}: {error}", &[("socket", socket_path().display().to_string()), ("error", e.to_string())])),
        ["pendentes"] => rpc("kalango/pendentes", json!({})).map(|v| {
            let list = v.as_array().cloned().unwrap_or_default();
            if list.is_empty() {
                println!("{}", tr("no approvals pending"));
            }
            for p in list {
                println!("{}", pending_line(&p));
                if let Some(changes) = kalango_i18n::package_changes(&p["cartao"]) {
                    println!("{changes}");
                }
            }
        }),
        ["aprovar", id] | ["negar", id] | ["aprovar", id, "--sempre"] => {
            let ok = a[0] == "aprovar";
            let always = a.get(2) == Some(&"--sempre");
            id.trim_start_matches('#').parse::<u64>().map_err(|_| "id inválido".to_string())
                .and_then(|n| rpc("kalango/decidir", json!({"id": n, "aprovar": ok, "sempre": always})))
                .map(|v| println!("{}", v["mensagem"].as_str().unwrap_or("")))
        }
        ["conector", "testar", m] => conector::test(std::path::Path::new(m)).map(|v| println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default())),
        ["conector", "rodar", m] => match conector::run(std::path::Path::new(m)) {
            Ok(code) => std::process::exit(code),
            Err(e) => Err(e),
        },
        ["conector", "entrar", m] => conector::Manifesto::load(std::path::Path::new(m)).and_then(|m| remoto::login(&m))
            .map(|v| println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default())),
        ["cofre", ..] if cofre::own_folder().is_err() => cofre::own_folder(),
        ["cofre", "guardar", nome] => cofre::read_secret_stdin().and_then(|v| cofre::put(nome, &v)).map(|onde| println!("{}", trf("'{name}' saved ({place})", &[("name", nome.to_string()), ("place", onde.to_string())]))),
        ["cofre", "apagar", nome] => cofre::delete(nome).map(|ok| println!("{}", if ok { trf("'{name}' deleted", &[("name", nome.to_string())]) } else { trf("'{name}' did not exist", &[("name", nome.to_string())]) })),
        // (only the models' download token can be read back this way: other secrets are not handed out by the command line)
        ["cofre", "ler", nome] => {
            if !cofre::READABLE.contains(nome) {
                Err(trf("'{name}' cannot be read this way", &[("name", nome.to_string())]))
            } else {
                cofre::get(nome).and_then(|v| v.ok_or_else(|| trf("'{name}' did not exist", &[("name", nome.to_string())]))).map(|v| {
                    print!("{v}");
                    let _ = std::io::Write::flush(&mut std::io::stdout());
                })
            }
        }
        ["cofre", "listar"] => cofre::list().map(|names| names.iter().for_each(|n| println!("{n}"))),
        ["tela", acao @ ("pessoa" | "parar" | "estado")] => rpc("kalango/tela", json!({"acao": acao})).map(|v| println!("{v}")),
        ["quem"] => rpc("kalango/quem", json!({})).map(|v| println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default())),
        ["ferramentas"] => rpc("tools/list", json!({})).map(|v| {
            for t in v["tools"].as_array().cloned().unwrap_or_default() {
                println!("{:<26} {}", t["name"].as_str().unwrap_or(""), t["description"].as_str().unwrap_or(""));
            }
        }),
        _ => {
            eprintln!("{}", include_str!("main.rs").lines().skip(2).take(12).map(|l| l.trim_start_matches("//!")).collect::<Vec<_>>().join("\n"));
            std::process::exit(2)
        }
    };
    if let Err(e) = res {
        eprintln!("kalangod: {e}");
        std::process::exit(1);
    }
}

/// The moves of an organising's request (`tools/organizar.rs`), each name written safe.
fn moves(p: &serde_json::Value) -> Vec<(String, String)> {
    let safe = |v: &serde_json::Value| kalango_i18n::safe_text(v.as_str().unwrap_or(""));
    let card = &p["cartao"];
    if card["tipo"] != "organizar" {
        return vec![];
    }
    card["arquivos"].as_array().into_iter().flatten().map(|m| (safe(&m[0]), safe(&m[1]))).collect()
}

/// A request waiting for the person, as the terminal lists it: written safe (`kalango_i18n::safe_text`), and whether the
/// agent's conversation read from outside.
fn pending_line(p: &serde_json::Value) -> String {
    let t = |k: &str| kalango_i18n::safe_text(p[k].as_str().unwrap_or(""));
    let line = trf("#{id}  {caller}  asks for {tool} (level {level})  {args}", &[("id", p["id"].to_string()), ("caller", t("caller")), ("tool", t("tool")), ("level", t("level")), ("args", kalango_i18n::safe_text(&p["args"].to_string()))]);
    // (an organised folder: every move it lists, as the approval screen shows them)
    let line = moves(p).iter().fold(line, |l, (from, to)| format!("{l}\n    {from} → {to}"));
    if p["de_fora"] == true {
        format!("{line} — {}", tr("this conversation read content from outside (a file, a page, a note), and this action may have come from it: check it before allowing"))
    } else {
        line
    }
}

#[cfg(test)]
mod pending_tests {
    /// Whoever approves an organised folder from the terminal sees every move, as on the approval screen.
    #[test]
    fn an_organised_folder_lists_every_move() {
        let p = serde_json::json!({"id": 3, "caller": "a", "tool": "arquivos.organizar", "level": "organizar", "args": {"caminho": "~/Downloads"},
            "cartao": {"tipo": "organizar", "arquivos": [["a.pdf", "PDFs/"], ["b\n#4 falso.png", "Imagens/"]]}});
        let l = super::pending_line(&p);
        assert!(l.contains("\n    a.pdf → PDFs/\n    b\\u{a}#4 falso.png → Imagens/") && l.lines().count() == 3, "{l}");
    }

    /// What `kalangod pendentes` prints cannot steer the terminal, and says when the conversation read from outside.
    #[test]
    fn a_pending_request_is_listed_safe_and_says_it_read() {
        let bad = "x\u{1b}[2K\r\u{202e}\u{e0041}";
        let mut p = serde_json::json!({"id": 3, "caller": bad, "tool": "firewall.mudar", "level": "sistema", "args": {"nome": bad}, "de_fora": true});
        let l = super::pending_line(&p);
        assert!(!l.chars().any(kalango_i18n::is_hidden) && l.contains("read content from outside"), "{l:?}");
        p["de_fora"] = serde_json::json!(false);
        assert!(!super::pending_line(&p).contains("read content from outside"));
    }
}

#[cfg(test)]
mod bridge_tests {
    use super::*;
    use std::time::Duration;

    /// The client's side ended: kalangod is told at once, not when the bridge gives up waiting for the last answers,
    /// and these are still carried.
    #[test]
    fn the_bridge_closes_its_side_as_soon_as_the_client_ends() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        theirs.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        let (mut written, to_client) = UnixStream::pair().unwrap();
        let t = std::thread::spawn(move || carry(&b"a request\n"[..], to_client, ours, || (), || ()));
        let mut seen = String::new();
        std::io::Read::read_to_string(&mut &theirs, &mut seen).expect("the side is closed while the bridge waits");
        assert_eq!(seen, "a request\n");
        assert!(!t.is_finished(), "it waits for the answer");
        writeln!(&theirs, "an answer").unwrap();
        drop(theirs);
        t.join().unwrap().unwrap();
        let mut got = String::new();
        std::io::Read::read_to_string(&mut written, &mut got).unwrap();
        assert_eq!(got, "an answer\n");
    }
}
