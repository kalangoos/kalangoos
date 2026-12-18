//! What the command line asks for, decided before anything is touched.
//!
//! An unknown first word used to fall through to a full agent turn with tools (the general agent, through
//! kalangod): a client written for a newer engine (the Kalango Cast's `diretor`, every 4 s) ran the general agent on
//! an older build. Now free text needs the explicit `perguntar` (or `ask`), and an unknown command is an error before
//! the idle servers, the model or kalangod are touched. `capacidades` says what this build understands, with no side
//! effect at all.

use crate::modelo::Kind;
use serde_json::{json, Value};

/// The commands this build understands, with the version of each one's protocol (raised when its input or output
/// changes in a way a client may want to know about).
pub const COMMANDS: &[(&str, u32)] = &[
    ("capacidades", 1),
    ("perguntar", 1),
    ("ask", 1),
    ("ver", 1),
    // 2: the JSON line may carry "confianca", "logprob_medio", "prob_minima", "tokens" and "cortada"
    // 3: the language asked for is the caller's locale (LANGUAGE, LC_ALL, LC_MESSAGES, LANG) for every language of
    //    TRANSCRIPTION_LANGUAGES, not only the ones this build has a catalog for
    ("transcrever", 3),
    ("permissoes", 1),
    ("permissao", 1),
    ("memoria", 1),
    ("perfil", 1),
    ("coluna", 1),
    ("revogar", 1),
    ("pasta", 1),
    ("limite", 1),
    ("bloquear-site", 1),
    ("inicio", 1),
    ("aprovacao-d1", 1),
    ("recomendar", 1),
    ("pausar", 1),
    ("resumo", 1),
    ("diretor", 1),
    ("diretor-gravacao", 1),
    ("traduzir", 1),
    ("widgets", 1),
    ("agora", 1),
    ("emoji-palavras", 1),
    ("musica-mix", 1),
    ("ajuda", 1),
    ("calendario-pedido", 1),
    ("calendario-pauta", 1),
    ("discos-pedido", 1),
    ("commit-mensagem", 1),
    ("agente-de-descricao", 1),
    ("arquivo-resumo", 1),
    ("documento-resumo", 1),
    ("documento-pergunta", 1),
    ("video-pedido", 1),
    ("video-resumo", 1),
    ("apps-pedido", 1),
    ("atalho", 1),
    ("sugestoes-texto", 1),
    ("conta", 1),
    ("comando", 1),
    ("erro-terminal", 1),
    ("monitor", 1),
    ("travado", 1),
    ("espaco", 1),
    ("intencoes", 1),
    ("colar-como", 1),
    ("avisos", 1),
    ("modelo", 1),
];

/// The version of the `capacidades` answer itself.
pub const CAPABILITIES_PROTOCOL: u32 = 1;

/// Fixed strings kept in the binary, so a client can tell what a build supports by reading the file, without running
/// it (an older build has no `capacidades` and refuses — or, before that, misread — an unknown command). Each is one
/// contiguous literal, used by `capacidades` so it is never left out of the binary.
pub const MARKERS: &[&str] = &[
    "kalango-agente:comando:diretor",
    "kalango-agente:comando:capacidades",
    "kalango-agente:comando:perguntar",
    "kalango-agente:comando:traduzir",
    "kalango-agente:comando:diretor-gravacao",
];

/// The languages `transcrever` asks the voice model for, by the prefix of the caller's locale: (prefix, the name the
/// model's prompt uses). `capacidades` lists them, so a client offers only these.
pub const TRANSCRIPTION_LANGUAGES: &[(&str, &str)] = &[("pt", "Portuguese"), ("en", "English"), ("es", "Spanish")];

/// The language `transcrever` asks for: the first of `LANGUAGE` (its first entry), `LC_ALL`, `LC_MESSAGES` and `LANG`
/// (the order gettext reads them in) that is set, by its prefix; English when it is none of
/// [`TRANSCRIPTION_LANGUAGES`]. Not the interface's catalog: this build has only pt_BR, so "es_ES" used to become
/// English and a Spanish piece was transcribed as English (the Kalango Cast's "Español" captions).
pub fn transcription_language(var: impl Fn(&str) -> Option<String>) -> &'static str {
    let set = ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|v| var(v).filter(|x| !x.trim().is_empty()));
    let first = set.as_deref().and_then(|l| l.split(':').next()).unwrap_or("");
    let prefix = first.split(['_', '.', '@', '-']).next().unwrap_or("").to_ascii_lowercase();
    TRANSCRIPTION_LANGUAGES.iter().find(|(p, _)| *p == prefix).map_or("English", |(_, name)| name)
}

/// What one run is.
#[derive(Debug, PartialEq, Eq)]
pub enum Cmd<'a> {
    /// `capacidades`: the list, nothing else
    Capabilities,
    /// no command: a conversation, one request per line on stdin
    Conversation,
    /// `perguntar <text…>` / `ask <text…>`: one request to the general agent
    Ask(String),
    /// `perguntar --partes {"parts": […]}`: one request from a program of the shell (the search's answer as she types,
    /// a routine), with where each part came from (`request::from_parts`): only `typed` and `dictated` are her words
    AskParts(String),
    /// one of [`COMMANDS`], handled by name
    Named(&'a str),
}

/// The run that `rest` (the arguments after `--json`, `--conversa` and the routine's options) asks for, or why not.
pub fn classify<'a>(rest: &[&'a str]) -> Result<Cmd<'a>, String> {
    let Some(&first) = rest.first() else { return Ok(Cmd::Conversation) };
    match first {
        "capacidades" => Ok(Cmd::Capabilities),
        "perguntar" | "ask" if rest.get(1) == Some(&"--partes") => {
            let parts = rest[2..].join(" ");
            if parts.trim().is_empty() {
                Err(format!("usage: kalango-agente {first} --partes '{{\"parts\": […]}}'"))
            } else {
                Ok(Cmd::AskParts(parts))
            }
        }
        "perguntar" | "ask" => {
            let text = rest[1..].join(" ");
            if text.trim().is_empty() {
                Err(format!("usage: kalango-agente {first} <request>"))
            } else {
                Ok(Cmd::Ask(text))
            }
        }
        c if COMMANDS.iter().any(|(n, _)| *n == c) => Ok(Cmd::Named(c)),
        c => Err(format!("unknown command '{}' (free text needs `perguntar`; `capacidades` lists the commands)", short(c))),
    }
}

/// (an unknown word is echoed back bounded and on one line)
fn short(s: &str) -> String {
    let one: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).take(40).collect();
    if s.chars().count() > 40 {
        format!("{one}…")
    } else {
        one
    }
}

/// Whether this run may end idle model servers. A probe never does: asking what a build supports, or which models
/// run, must not change what runs.
pub fn ends_idle_servers(cmd: &Cmd, rest: &[&str]) -> bool {
    match cmd {
        Cmd::Capabilities => false,
        Cmd::Named("modelo") => rest.get(1) != Some(&"lista"),
        _ => true,
    }
}

/// The model server this run is about to use: the idle sweep leaves it alone (ending it only to start it again).
pub fn model_in_use(cmd: &Cmd, rest: &[&str]) -> Option<Kind> {
    match cmd {
        Cmd::Capabilities => None,
        Cmd::Named("transcrever") => Some(Kind::Audio),
        Cmd::Named("ver") => Some(Kind::Vision),
        // (the d1 that the approval screen asks for a recommendation)
        Cmd::Named("recomendar") => Some(Kind::Decision),
        Cmd::Named("modelo") => rest.get(1).map_or(Some(Kind::Text), |id| Kind::from_id(id)),
        _ => Some(Kind::Text),
    }
}

/// The answer of `capacidades` (always JSON: it is for programs).
pub fn capabilities() -> Value {
    let protocolos: serde_json::Map<String, Value> = COMMANDS.iter().map(|(n, v)| (n.to_string(), json!(v))).collect();
    json!({
        "tipo": "capacidades",
        "programa": "kalango-agente",
        "versao": env!("CARGO_PKG_VERSION"),
        "protocolo": CAPABILITIES_PROTOCOL,
        "comandos": COMMANDS.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
        "protocolos": protocolos,
        "marcas": MARKERS,
        "transcrever_idiomas": TRANSCRIPTION_LANGUAGES.iter().map(|(p, _)| *p).collect::<Vec<_>>(),
        "traduzir_idiomas": crate::traducao::LANGUAGES.iter().map(|(p, _)| *p).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_text_needs_the_explicit_command() {
        assert_eq!(classify(&["perguntar", "libere", "espaço"]), Ok(Cmd::Ask("libere espaço".into())));
        assert_eq!(classify(&["ask", "free up space"]), Ok(Cmd::Ask("free up space".into())));
        // a program's request with its parts' origins; with none, a usage error
        assert_eq!(classify(&["perguntar", "--partes", "{\"parts\": []}"]), Ok(Cmd::AskParts("{\"parts\": []}".into())));
        assert!(classify(&["perguntar", "--partes"]).is_err());
        assert!(classify(&["perguntar"]).is_err());
        assert!(classify(&["perguntar", "  "]).is_err());
        // the old form is an error now, not a turn of the general agent with tools
        let e = classify(&["libere", "espaço", "no", "disco"]).unwrap_err();
        assert!(e.contains("unknown command 'libere'"), "{e}");
        // a command of a newer build is an error too, never the general agent
        assert!(classify(&["diretor-v2"]).is_err());
        assert!(classify(&["--nao-existe"]).is_err());
    }

    #[test]
    fn known_commands_and_the_conversation() {
        assert_eq!(classify(&[]), Ok(Cmd::Conversation));
        assert_eq!(classify(&["capacidades"]), Ok(Cmd::Capabilities));
        assert_eq!(classify(&["diretor"]), Ok(Cmd::Named("diretor")));
        assert_eq!(classify(&["transcrever", "a.wav"]), Ok(Cmd::Named("transcrever")));
    }

    #[test]
    fn an_unknown_word_is_echoed_short() {
        let e = classify(&[&"x".repeat(500)]).unwrap_err();
        assert!(e.chars().count() < 160, "{e}");
        let e = classify(&["a\nb"]).unwrap_err();
        assert!(!e.contains('\n'));
    }

    #[test]
    fn probes_do_not_end_servers() {
        assert!(!ends_idle_servers(&Cmd::Capabilities, &["capacidades"]));
        assert!(!ends_idle_servers(&Cmd::Named("modelo"), &["modelo", "lista"]));
        assert!(ends_idle_servers(&Cmd::Named("modelo"), &["modelo", "audio"]));
        assert!(ends_idle_servers(&Cmd::Named("diretor"), &["diretor"]));
        assert!(ends_idle_servers(&Cmd::Conversation, &[]));
    }

    #[test]
    fn the_server_about_to_be_used_is_kept() {
        assert_eq!(model_in_use(&Cmd::Named("transcrever"), &["transcrever", "a.wav"]), Some(Kind::Audio));
        assert_eq!(model_in_use(&Cmd::Named("ver"), &["ver", "a.png"]), Some(Kind::Vision));
        assert_eq!(model_in_use(&Cmd::Named("recomendar"), &["recomendar"]), Some(Kind::Decision));
        assert_eq!(model_in_use(&Cmd::Named("diretor"), &["diretor"]), Some(Kind::Text));
        assert_eq!(model_in_use(&Cmd::Named("modelo"), &["modelo", "omni"]), Some(Kind::Omni));
        assert_eq!(model_in_use(&Cmd::Named("modelo"), &["modelo", "nada"]), None);
        assert_eq!(model_in_use(&Cmd::Ask("x".into()), &["perguntar", "x"]), Some(Kind::Text));
    }

    #[test]
    fn capabilities_list_every_command() {
        let v = capabilities();
        assert_eq!(v["tipo"], "capacidades");
        assert_eq!(v["protocolo"], CAPABILITIES_PROTOCOL);
        let cmds: Vec<&str> = v["comandos"].as_array().unwrap().iter().map(|c| c.as_str().unwrap()).collect();
        assert_eq!(cmds.len(), COMMANDS.len());
        assert!(cmds.contains(&"diretor") && cmds.contains(&"transcrever") && cmds.contains(&"perguntar"));
        assert_eq!(v["protocolos"]["diretor"], 1);
        assert!(v["marcas"].as_array().unwrap().iter().any(|m| m == "kalango-agente:comando:diretor"));
    }

    /// The language asked for is the caller's: Spanish too (no catalog), in gettext's order (LANGUAGE first), and
    /// English for a locale it does not know.
    #[test]
    fn the_transcription_language_is_the_callers() {
        let with = |pairs: &'static [(&'static str, &'static str)]| move |v: &str| pairs.iter().find(|(k, _)| *k == v).map(|(_, x)| x.to_string());
        assert_eq!(transcription_language(with(&[("LC_ALL", "es_ES.UTF-8")])), "Spanish");
        assert_eq!(transcription_language(with(&[("LC_ALL", "pt_BR.UTF-8")])), "Portuguese");
        assert_eq!(transcription_language(with(&[("LANG", "en_US.UTF-8")])), "English");
        assert_eq!(transcription_language(with(&[("LANGUAGE", "es:pt_BR"), ("LC_ALL", "pt_BR.UTF-8")])), "Spanish");
        assert_eq!(transcription_language(with(&[("LANGUAGE", ""), ("LC_ALL", "es_MX.UTF-8")])), "Spanish");
        assert_eq!(transcription_language(with(&[("LC_ALL", "fr_FR.UTF-8")])), "English");
        assert_eq!(transcription_language(with(&[])), "English");
        let v = capabilities();
        assert_eq!(v["transcrever_idiomas"], json!(["pt", "en", "es"]));
        assert_eq!(v["protocolos"]["transcrever"], 3);
        assert_eq!(v["traduzir_idiomas"], json!(["pt", "en", "es", "fr", "de", "it"]));
        assert_eq!(v["protocolos"]["traduzir"], 1);
    }

    /// Every marker names a command of the table (a marker of a command this build lacks would mislead clients).
    #[test]
    fn markers_name_real_commands() {
        for m in MARKERS {
            if let Some(c) = m.strip_prefix("kalango-agente:comando:") {
                assert!(COMMANDS.iter().any(|(n, _)| *n == c), "{m}");
            }
        }
    }

    /// The table and main.rs agree: every command main.rs handles by name is in the table (else `classify` would
    /// refuse it), and every command of the table is handled.
    #[test]
    fn the_table_matches_main() {
        let main = include_str!("main.rs");
        let mut handled: Vec<String> = Vec::new();
        for pat in ["rest.first() == Some(&\"", "Some(&\""] {
            let mut s = main;
            while let Some(i) = s.find(pat) {
                s = &s[i + pat.len()..];
                let name: String = s.chars().take_while(|c| *c != '"').collect();
                if pat.starts_with("rest")
                    || main.contains(&format!("matches!(rest.first(), Some(&\"{name}\")"))
                    || main.contains(&format!("| Some(&\"{name}\"))"))
                {
                    handled.push(name);
                }
            }
        }
        handled.retain(|n| n != "--conversa");
        assert!(handled.len() > 30, "{handled:?}");
        for n in &handled {
            assert!(COMMANDS.iter().any(|(c, _)| c == n), "main.rs handles {n}, missing from COMMANDS");
        }
        for (c, _) in COMMANDS {
            if !matches!(*c, "capacidades" | "perguntar" | "ask") {
                assert!(handled.iter().any(|n| n == c), "{c} is in COMMANDS but main.rs does not handle it");
            }
        }
    }
}
