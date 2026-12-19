//! Ferramentas expostas pelo MCP do sistema. Cada uma declara nível, efeito e se é reversível (o contrato).

#[cfg(test)]
mod system_read_tests;
pub mod admin;
pub mod arquivos;
pub mod importar;
pub mod observar;
pub mod sistema;
pub mod navegador;
pub mod live_browser;
pub mod gpu;
pub mod gatilho_internet;
pub mod plataforma;
pub mod plataforma_contrato;
pub mod flow_draft;
pub mod maquinas;
pub mod suporte_remoto;
pub mod web;
pub mod tela;
pub mod craft;
pub mod conhecimento;

use crate::peer::Peer;
use crate::policy::{CallerRule, Config, Effect, Level};
use crate::timeline::Timeline;
pub use kalango_i18n::{n_, tr, trf};
use serde_json::{json, Value};

pub struct Ctx<'a> {
    pub cfg: &'a Config,
    pub peer: &'a Peer,
    pub rule: &'a CallerRule,
    pub timeline: &'a Timeline,
    /// an address of the person's network they approved for this call (web tools only)
    pub lan: Option<(String, u16)>,
    /// the server's state (the screen tools' sessions, approvals and grants); None when undoing
    pub state: Option<&'a crate::server::State>,
    /// the startup files (`startup.rs`) this very call was approved for: only these are writable by the file helper
    pub startup_ok: Vec<std::path::PathBuf>,
}

/// Resultado de uma ferramenta.
pub struct Out {
    pub value: Value,
    pub summary: String,
    /// Chamada que desfaz esta ação: `{"ferramenta": ..., "argumentos": {...}}`.
    pub inverse: Option<Value>,
}

impl Out {
    pub fn read(value: Value, summary: impl Into<String>) -> Out {
        Out { value, summary: summary.into(), inverse: None }
    }
}

pub type Run = fn(&Ctx, &Value) -> Result<Out, String>;

pub struct Tool {
    pub name: &'static str,
    pub description: &'static str,
    pub level: Level,
    pub effect: Effect,
    pub reversible: bool,
    pub schema: fn() -> Value,
    pub run: Run,
}

pub fn all() -> Vec<Tool> {
    let mut v = observar::tools();
    v.extend(arquivos::tools());
    v.extend(sistema::tools());
    v.extend(admin::tools());
    v.extend(importar::tools());
    v.extend(web::tools());
    v.extend(maquinas::tools());
    v.extend(gpu::tools());
    v.extend(tela::tools());
    v.extend(plataforma::tools());
    v.extend(craft::tools());
    v.extend(gatilho_internet::tools());
    v.extend(suporte_remoto::tools());
    v.extend(conhecimento::tools());
    v
}

pub fn find(name: &str) -> Option<Tool> {
    all().into_iter().find(|t| t.name == name)
}

/// Descrição MCP (`tools/list`), com o contrato nas anotações.
pub fn describe(t: &Tool) -> Value {
    json!({
        "name": t.name,
        // description in the system language, with the contract (level, effect, reversibility)
        "description": format!("{} [{}]", tr(t.description), [
            trf("level {level}", &[("level", t.level.name().to_string())]),
            match t.effect { Effect::Leitura => tr("read only"), Effect::Escreve => tr("writes"), Effect::Destrutiva => tr("destructive") }.to_string(),
        ].into_iter().chain(if t.reversible { Some(tr("reversible").to_string()) } else if t.effect == Effect::Leitura { None } else { Some(tr("irreversible").to_string()) }).collect::<Vec<_>>().join("; ")),
        "inputSchema": (t.schema)(),
        "annotations": {
            "readOnlyHint": t.effect == Effect::Leitura,
            "destructiveHint": t.effect == Effect::Destrutiva,
            "idempotentHint": t.effect == Effect::Leitura,
            "openWorldHint": false
        },
        "_meta": { "os.kalango/nivel": t.level.name(), "os.kalango/reversivel": t.reversible }
    })
}

// ------------------------------------------------------------------ ajudantes comuns
pub fn obj(props: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": props, "required": required, "additionalProperties": false })
}

/// Whether `args` fit a tool's JSON schema — the subset the tools use: `type` (one or a list), `properties`,
/// `required`, `additionalProperties` (false or a schema), `enum`, `minimum`/`maximum`, `items`. Checked by the server
/// before anything else, so a tool never sees an argument it did not declare (a second name for the same thing, a
/// key its approval rules do not look at). The error names the first thing wrong.
pub fn check_args(schema: &Value, args: &Value) -> Result<(), String> {
    check_at(schema, args, "")
}

fn check_at(schema: &Value, v: &Value, at: &str) -> Result<(), String> {
    let place = || if at.is_empty() { kalango_i18n::tr("the arguments").to_string() } else { format!("'{at}'") };
    if let Some(ty) = schema.get("type") {
        let types: Vec<&str> = match ty {
            Value::String(s) => vec![s.as_str()],
            Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
            _ => vec![],
        };
        let fits = |t: &str| match t {
            "object" => v.is_object(),
            "array" => v.is_array(),
            "string" => v.is_string(),
            "boolean" => v.is_boolean(),
            "integer" => v.is_i64() || v.is_u64(),
            "number" => v.is_number(),
            "null" => v.is_null(),
            _ => true,
        };
        if !types.is_empty() && !types.iter().any(|t| fits(t)) {
            return Err(kalango_i18n::trf("{p} must be {t}", &[("p", place()), ("t", types.join(" or "))]));
        }
    }
    if let Some(options) = schema.get("enum").and_then(Value::as_array) {
        if !options.contains(v) {
            return Err(kalango_i18n::trf("{p} must be one of {o}", &[("p", place()), ("o", Value::Array(options.clone()).to_string())]));
        }
    }
    if let Some(n) = v.as_f64() {
        if schema.get("minimum").and_then(Value::as_f64).is_some_and(|m| n < m) || schema.get("maximum").and_then(Value::as_f64).is_some_and(|m| n > m) {
            return Err(kalango_i18n::trf("{p} is out of range", &[("p", place())]));
        }
    }
    if let (Some(items), Some(list)) = (schema.get("items"), v.as_array()) {
        for (i, x) in list.iter().enumerate() {
            check_at(items, x, &format!("{at}[{i}]"))?;
        }
    }
    if let Some(o) = v.as_object() {
        let props = schema.get("properties").and_then(Value::as_object);
        for k in schema.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
            if !o.contains_key(k) {
                return Err(kalango_i18n::trf("argument '{k}' is required", &[("k", k.to_string())]));
            }
        }
        for (k, x) in o {
            let name = if at.is_empty() { k.clone() } else { format!("{at}.{k}") };
            match props.and_then(|p| p.get(k)) {
                Some(s) => check_at(s, x, &name)?,
                None => match schema.get("additionalProperties") {
                    Some(Value::Bool(false)) => return Err(kalango_i18n::trf("unknown argument '{k}'", &[("k", name)])),
                    Some(s) if s.is_object() => check_at(s, x, &name)?,
                    _ => {}
                },
            }
        }
    }
    Ok(())
}

pub fn none() -> Value {
    obj(json!({}), &[])
}

pub fn s<'v>(args: &'v Value, k: &str) -> Result<&'v str, String> {
    args.get(k).and_then(Value::as_str).ok_or(kalango_i18n::trf("argument '{k}' is required", &[("k", k.to_string())]))
}

/// Executa um programa sem shell (argumentos nunca são interpretados).
pub fn exec(prog: &str, args: &[&str]) -> Result<String, String> {
    let out = kalango_proc::command(prog).args(args).env("LC_ALL", "C").output().map_err(|e| format!("{prog}: {e}"))?;
    if !out.status.success() {
        return Err(format!("{prog} terminou com {}: {}", out.status, String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Nome de pacote, serviço ou chave válido (impede injeção de opções como "--algo").
pub fn safe_name(v: &str) -> Result<&str, String> {
    let ok = !v.is_empty() && !v.starts_with('-') && v.len() < 200 && v.chars().all(|c| c.is_ascii_alphanumeric() || "._+-@:/".contains(c));
    if ok { Ok(v) } else { Err(kalango_i18n::trf("invalid name: {v}", &[("v", format!("{v:?}"))])) }
}

/// A package of the repositories or a unit systemd already has, never a path: `apt-get install` takes `/home/ana/x.deb`
/// and runs its scripts as root, and `systemctl enable` takes `/home/ana/x.service`. The person would be approving what
/// reads as a package or a service, from a file an agent can write (and change after the approval).
pub fn repository_name(v: &str) -> Result<&str, String> {
    if v.contains('/') {
        return Err(kalango_i18n::trf("invalid name: {v}", &[("v", format!("{v:?}"))]));
    }
    safe_name(v)
}

/// A package by its exact name. `apt-get` takes a name it does not know as something else: with a `.` as a regular
/// expression (`x.deb` installs every package that matches), with `+` or `-` at the end as "install" or "remove" the
/// package without it. Such a name goes on only when a package really has it (`g++`, `python3.12`).
pub fn package_name(v: &str) -> Result<&str, String> {
    package_name_in(v, |base| {
        kalango_proc::command("apt-cache").args(["pkgnames", base]).env("LC_ALL", "C").output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).lines().any(|l| l == base))
    })
}

fn package_name_in(v: &str, exists: impl Fn(&str) -> bool) -> Result<&str, String> {
    let (base, arch) = v.split_once(':').map_or((v, None), |(b, a)| (b, Some(a)));
    let plain = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    let ok = base.len() > 1 && base.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && base.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "+-.".contains(c)) && arch.is_none_or(plain)
        && v.len() < 200 && (!(base.contains('.') || base.ends_with(['+', '-'])) || exists(base));
    if ok { Ok(v) } else { Err(kalango_i18n::trf("invalid name: {v}", &[("v", format!("{v:?}"))])) }
}

/// Executa (ou, em simulação, só descreve) um comando que muda o sistema.
pub fn act(c: &Ctx, prog: &str, args: &[&str]) -> Result<String, String> {
    if c.cfg.dry_run {
        return Ok(format!("[simulado] {prog} {}", args.join(" ")));
    }
    exec(prog, args)
}

/// Lista de strings de um argumento.
pub fn strings(a: &Value, k: &str) -> Vec<String> {
    a.get(k).and_then(Value::as_array).map(|v| v.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

/// Refusals known before the person is asked (None of them needs an answer): a GPU that may never be given to a
/// virtual machine (the one that shows the screen, one without IOMMU, one whose group holds other devices).
pub fn precheck(state_dir: &std::path::Path, peer: &Peer, name: &str, args: &Value) -> Result<(), String> {
    match name {
        "gpu.vfio_reservar" => gpu::precheck(args),
        n if n.starts_with("vm.") => maquinas::precheck(state_dir, peer, n, args),
        "remoto.consultar" => suporte_remoto::precheck(peer, name, args),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod check_args_tests {
    use super::*;

    /// Every family of the catalog is in the engine's list (`kalango_d1::SYSTEM_FAMILIES`): the engine, which does not
    /// have the catalog, opens, offers and calls no connector named as one.
    #[test]
    fn every_family_of_the_catalog_is_reserved() {
        let missing: Vec<&str> = all().iter().map(|t| t.name.split('.').next().unwrap()).filter(|f| !kalango_d1::SYSTEM_FAMILIES.contains(f)).collect();
        assert!(missing.is_empty(), "{missing:?}");
    }

    /// The engine runs a `Leitura` tool after a read without asking (an address in its arguments aside), so none may
    /// send an argument out — fetch an address, look a name up — but those the engine treats as the network
    /// (`motor::reaches_network`). Each one below was read for that. A new `Leitura` tool fails here until someone reads
    /// what it does with its arguments and puts it in a list.
    #[test]
    fn a_read_only_tool_sends_none_of_its_arguments_out() {
        let read_only: std::collections::BTreeSet<&str> = all().iter().filter(|t| t.effect == Effect::Leitura).map(|t| t.name).collect();
        let checked: std::collections::BTreeSet<&str> = NETWORK_READS.iter().chain(HER_MACHINES_READS).chain(LOCAL_READS).copied().collect();
        let new: Vec<_> = read_only.difference(&checked).collect();
        let gone: Vec<_> = checked.difference(&read_only).collect();
        assert!(new.is_empty() && gone.is_empty(), "not classified: {new:?}; no longer read only: {gone:?}");
    }

    /// Reads that go to the network with an argument (the engine's `reaches_network`).
    const NETWORK_READS: &[&str] = &["web.buscar", "web.ler"];
    /// A read on another computer: one the person saved in Kalango Remote and opened to agents, never an address of the
    /// call, with a closed list of commands none of which fetches or looks a name up (`suporte_remoto_allowlist.rs`).
    const HER_MACHINES_READS: &[&str] = &["remoto.consultar"];
    /// Reads that send no argument out of this computer: /proc, systemd, dpkg, the disks, kalangod's own records, and the
    /// person's local services (Kalango Mind, VirtualDesk, the agents platform, the creative apps) over their sockets.
    const LOCAL_READS: &[&str] = &[
        "agentes.listar", "arquivos.ler", "arquivos.listar", "atualizacoes.listar", "conhecimento.buscar", "conhecimento.ver", "craft.apps",
        "discos.dispositivos", "discos.saude", "discos.uso", "firewall.estado", "fluxos.adicionar_bloco", "fluxos.ajustar", "fluxos.ligar",
        "fluxos.planejar", "gatilho_internet.chamadas", "gatilho_internet.listar", "gatilho_internet.mostrar", "gpu.listar", "importar.estado",
        "importar.procurar", "kernel.seguranca", "linha_do_tempo.listar", "modelos.listar", "pacotes.listar", "pontos.listar",
        "processos.listar", "rede.conexoes", "rede.interfaces", "rede.wifi", "registros.ler", "relogio.agora", "remoto.maquinas",
        "servicos.estado", "servicos.listar", "sistema.info", "sysctl.ler", "tela.ver", "tunel.estado", "usuarios.listar",
        "vm.captura_de_tela", "vm.listar",
    ];

    /// What reaches any address (the OpenAPI import fetches the one it is given) or grants writing (a folder for the
    /// commands) is not a read: the agents' engine asks it once its conversation read from outside, and checks the
    /// address as a web call. The engine's `de_fora` is part of the folder's schema.
    #[test]
    fn what_fetches_or_grants_is_not_a_read() {
        for name in ["ferramentas.importar_openapi", "tarefas.pedir_pasta"] {
            let d = describe(&find(name).unwrap());
            assert_eq!(d["annotations"]["readOnlyHint"], false, "{name}");
        }
        let s = (find("tarefas.pedir_pasta").unwrap().schema)();
        assert!(check_args(&s, &json!({"pasta": "~/x", "de_fora": true})).is_ok());
    }

    #[test]
    fn arguments_follow_the_schema() {
        let s = obj(json!({"id": {"type": "string"}, "n": {"type": "integer", "minimum": 1, "maximum": 9}, "modo": {"type": "string", "enum": ["a", "b"]},
            "lista": {"type": "array", "items": {"type": "string"}}, "sub": obj(json!({"x": {"type": "boolean"}}), &["x"])}), &["id"]);
        assert!(check_args(&s, &json!({"id": "x"})).is_ok());
        assert!(check_args(&s, &json!({"id": "x", "n": 3, "modo": "b", "lista": ["a"], "sub": {"x": true}})).is_ok());
        assert!(check_args(&s, &json!({})).unwrap_err().contains("id"), "required");
        assert!(check_args(&s, &json!({"maquina": "x"})).is_err(), "another name for the machine is not the declared one");
        assert!(check_args(&s, &json!({"id": "x", "microfone": true})).unwrap_err().contains("microfone"), "undeclared");
        assert!(check_args(&s, &json!({"id": 3})).is_err(), "type");
        assert!(check_args(&s, &json!({"id": "x", "n": 10})).is_err(), "maximum");
        assert!(check_args(&s, &json!({"id": "x", "n": 1.5})).is_err(), "an integer");
        assert!(check_args(&s, &json!({"id": "x", "modo": "c"})).is_err(), "enum");
        assert!(check_args(&s, &json!({"id": "x", "lista": [1]})).is_err(), "items");
        assert!(check_args(&s, &json!({"id": "x", "sub": {}})).is_err(), "nested required");
        assert!(check_args(&s, &json!("x")).is_err(), "not an object");
    }

    #[test]
    fn every_tool_s_schema_can_be_checked() {
        // every schema is an object schema the checker reads, and an empty call is judged by it (no panic)
        for t in all() {
            let s = (t.schema)();
            assert_eq!(s["type"], "object", "{}", t.name);
            let _ = check_args(&s, &json!({}));
        }
    }
}

#[cfg(test)]
mod name_tests {
    use super::package_name_in;

    #[test]
    fn a_package_is_an_exact_name_never_a_pattern() {
        let known = |n: &str| ["g++", "python3.12", "libstdc++6"].contains(&n);
        for good in ["vim", "g++", "python3.12", "libstdc++6", "libc6:amd64", "0ad"] {
            assert!(package_name_in(good, known).is_ok(), "{good}");
        }
        for bad in ["", "x.deb", "v.m", "vim+", "vim-", "-y", "./x.deb", "/home/ana/x.deb", "Vim", "vim*", "vim=1", "vim/stable", "vim:", "vim:amd64-", "x.deb:amd64", "a b"] {
            assert!(package_name_in(bad, known).is_err(), "{bad}");
        }
    }
}
