//! Agents center › Memória (design "Memória (o que o sistema sabe de você)"): what the agent remembers, as a list
//! the person reads, corrects and deletes; each memory says where it came from (you said it, observed, you marked
//! it, from a folder). On the right: where it is kept, its size, the switches (memory on, learn from what I do,
//! cloud, apart by space, anonymous mode), export and forget everything.
//!
//! The memory belongs to the agent runtime (`kalango-agente memoria …`), which keeps it (encrypted when the system
//! keyring is there) and uses it. "Observed" memories come from here: `observar_habitos` turns the apps the person
//! opens (the launch log of "Sugeridos agora") into habits ("usually opens X between 20h and 2h").
//!
//! The facts with a source and the hypotheses live in Kalango Mind, an app of its own: its card (design "Memória (o que
//! o sistema sabe de você) · com o Kalango Mind") opens it from its desktop entry, or its review queue; without the app
//! it says so and offers the Central de Apps.

use crate::conversa::ui_icon;
use crate::superficies::{caixa, rotulo};
use crate::Shell;
use gtk::prelude::*;
use gtk::{gio, glib, Align, Orientation};
use kalango_i18n::{n_, tr, trf};
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::process::{Command, Stdio};
use std::rc::{Rc, Weak};
use std::time::Duration;

const CATEGORIAS: &[(&str, &str)] = &[
    ("preferencias", n_("PREFERENCES")),
    ("rotinas", n_("ROUTINES")),
    ("projetos", n_("PROJECTS")),
    ("pessoas", n_("PEOPLE")),
];

/// Requests typed in the search field that go to the agent (the rest only filters the list).
const VERBOS: &[&str] = &["esqueç", "esquece", "lembr", "anote", "guarde", "forget", "remember"];

pub fn e_pedido(texto: &str) -> bool {
    let t = texto.trim().to_lowercase();
    VERBOS.iter().any(|v| t.starts_with(v))
}

fn quando(t: i64) -> String {
    let Ok(agora) = glib::DateTime::now_local() else { return String::new() };
    let Ok(d) = glib::DateTime::from_unix_local(t) else { return String::new() };
    let dia = |x: &glib::DateTime| glib::DateTime::from_local(x.year(), x.month(), x.day_of_month(), 0, 0, 0.0).map(|d| d.to_unix()).unwrap_or(0);
    let dias = (dia(&agora) - dia(&d)) / 86_400;
    match dias {
        ..=0 => tr("today").to_string(),
        1 => tr("yesterday").to_string(),
        2..=6 => trf("{n} days ago", &[("n", dias.to_string())]),
        _ => d.format("%-d %b").map(|s| s.to_lowercase()).unwrap_or_default(),
    }
}

fn tamanho(n: u64) -> String {
    if n < 1024 { format!("{n} B") } else if n < 1024 * 1024 { format!("{} KB", n.div_ceil(1024)) } else { format!("{:.1} MB", n as f64 / 1048576.0) }
}

pub struct Memoria {
    pub raiz: gtk::Box,
    lista: gtk::Box,
    resumo: gtk::Label,
    filtros: Vec<gtk::ToggleButton>,
    filtro: Cell<usize>,
    busca: RefCell<String>,
    dados: RefCell<Value>,
    onde: gtk::Label,
    tamanho: gtk::Label,
    chaves: Vec<(&'static str, gtk::Switch)>,
    anonimo: gtk::Switch,
    esquecer_rotulo: gtk::Label,
    confirmando: Cell<bool>,
    editando: Cell<Option<u64>>,
    preenchendo: Cell<bool>,
    /// the memory file as last read (modified time, size): a change elsewhere (the agent) reloads the list
    visto: Cell<(i64, u64)>,
    mind: Rc<MindCard>,
}

/// The memory file's (modified time, size), whichever of the two forms exists.
fn marca_do_arquivo() -> (i64, u64) {
    let pasta = glib::user_data_dir().join("kalango");
    ["memoria.bin", "memoria.json"].iter().filter_map(|n| std::fs::metadata(pasta.join(n)).ok())
        .map(|m| (m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0), m.len()))
        .next().unwrap_or((0, 0))
}

impl Memoria {
    pub fn new(shell: &Rc<Shell>, largura_janela: i32) -> Rc<Memoria> {
        let compacta = largura_janela < 1480;
        let raiz = caixa(Orientation::Horizontal, 0, "");
        raiz.set_vexpand(true);
        // ---- the list
        let corpo = caixa(Orientation::Vertical, 0, "central-corpo");
        corpo.set_hexpand(true);
        let topo = caixa(Orientation::Horizontal, 8, "");
        let t = caixa(Orientation::Vertical, 4, "");
        t.set_hexpand(true);
        let h = rotulo(tr("Memory"), "central-titulo");
        h.set_xalign(0.0);
        t.append(&h);
        let resumo = rotulo("", "central-sub");
        resumo.set_xalign(0.0);
        t.append(&resumo);
        topo.append(&t);
        let mut filtros = Vec::new();
        for nome in [tr("All"), tr("You said"), tr("Observed")] {
            let b = gtk::ToggleButton::with_label(nome);
            b.add_css_class("memoria-filtro");
            b.set_valign(Align::Start);
            b.set_margin_top(6);
            if let Some(p) = filtros.first() {
                b.set_group(Some(p));
            }
            topo.append(&b);
            filtros.push(b);
        }
        corpo.append(&topo);
        let lista = caixa(Orientation::Vertical, 0, "");
        lista.set_margin_top(8);
        let rolagem = gtk::ScrolledWindow::new();
        rolagem.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        rolagem.set_vexpand(true);
        rolagem.set_child(Some(&lista));
        corpo.append(&rolagem);
        raiz.append(&corpo);

        // ---- how it works, on the right
        let painel = caixa(Orientation::Vertical, 0, "central-painel");
        painel.set_size_request(if compacta { 340 } else { 474 }, -1);
        // fixed: what expands inside it must not widen it (GTK passes expand up to the ancestors)
        painel.set_hexpand(false);
        let cab = caixa(Orientation::Horizontal, 8, "");
        cab.append(&ui_icon("cerebro", "#A5A1E2", 14));
        cab.append(&rotulo(tr("HOW MEMORY WORKS"), "central-painel-agente"));
        painel.append(&cab);
        let info = caixa(Orientation::Vertical, 6, "central-cartao");
        info.add_css_class("memoria-info");
        info.set_margin_top(14);
        let linha_info = |nome: &str| {
            let l = caixa(Orientation::Horizontal, 8, "");
            let n = rotulo(nome, "central-agente-sub");
            n.set_hexpand(true);
            n.set_xalign(0.0);
            l.append(&n);
            let v = rotulo("", "memoria-info-valor");
            v.set_xalign(1.0);
            v.set_ellipsize(gtk::pango::EllipsizeMode::Start);
            v.set_max_width_chars(24);
            l.append(&v);
            info.append(&l);
            v
        };
        let onde = linha_info(tr("Where it is kept"));
        let tamanho_v = linha_info(tr("Size"));
        let quem = linha_info(tr("Who uses it"));
        quem.set_text(tr("agents of this account"));
        painel.append(&info);
        let chaves_cartao = caixa(Orientation::Vertical, 0, "central-cartao");
        chaves_cartao.set_margin_top(12);
        let mut chaves = Vec::new();
        for (id, nome, explica) in [
            ("ligada", tr("Memory on"), ""),
            ("aprender", tr("Learn from what I do"), tr("besides what I say")),
            ("nuvem", tr("Use the memory with cloud models"), tr("only the part needed, with a notice")),
            ("por_espaco", tr("Memory kept apart by space"), tr("work does not mix with personal")),
        ] {
            let (l, sw) = Self::linha_chave(nome, explica);
            if id == "nuvem" {
                // no cloud provider in this build: nothing would go to one
                sw.set_sensitive(false);
                l.set_tooltip_text(Some(tr("No cloud provider is set up: the memory only goes to the local model.")));
            }
            chaves_cartao.append(&l);
            chaves.push((id, sw));
        }
        painel.append(&chaves_cartao);
        let anon = caixa(Orientation::Horizontal, 12, "central-cartao");
        anon.set_margin_top(12);
        let olho = ui_icon("olho", "#8E8F99", 16);
        olho.set_valign(Align::Center);
        anon.append(&olho);
        let (l, anonimo) = Self::linha_chave(tr("Anonymous mode"), tr("nothing from this session is remembered"));
        l.set_hexpand(true);
        anon.append(&l);
        painel.append(&anon);
        let mind = MindCard::new(Rc::downgrade(shell), compacta);
        mind.root.set_margin_top(12);
        painel.append(&mind.root);
        let espaco = caixa(Orientation::Vertical, 0, "");
        espaco.set_vexpand(true);
        painel.append(&espaco);
        let nota = rotulo(tr("You can ask “why did you do that?”: the agent says which memories it used."), "central-agente-sub");
        nota.set_xalign(0.0);
        nota.set_wrap(true);
        nota.set_margin_bottom(10);
        painel.append(&nota);
        let botoes = caixa(Orientation::Horizontal, 8, "");
        botoes.set_homogeneous(true);
        let exportar = gtk::Button::new();
        exportar.add_css_class("central-botao");
        let ec = caixa(Orientation::Horizontal, 8, "");
        ec.set_halign(Align::Center);
        ec.append(&ui_icon("baixar", "#E2E2E6", 14));
        ec.append(&rotulo(tr("Export"), ""));
        exportar.set_child(Some(&ec));
        botoes.append(&exportar);
        let esquecer = gtk::Button::new();
        esquecer.add_css_class("central-botao");
        esquecer.add_css_class("perigo");
        let fc = caixa(Orientation::Horizontal, 8, "");
        fc.set_halign(Align::Center);
        fc.append(&ui_icon("lixeira", "#EFA2A6", 14));
        let esquecer_rotulo = rotulo(tr("Forget everything"), "");
        fc.append(&esquecer_rotulo);
        esquecer.set_child(Some(&fc));
        botoes.append(&esquecer);
        painel.append(&botoes);
        raiz.append(&painel);

        let m = Rc::new(Memoria {
            raiz,
            lista,
            resumo,
            filtros,
            filtro: Cell::new(0),
            busca: RefCell::default(),
            dados: RefCell::new(Value::Null),
            onde,
            tamanho: tamanho_v,
            chaves,
            anonimo,
            esquecer_rotulo,
            confirmando: Cell::new(false),
            editando: Cell::new(None),
            preenchendo: Cell::new(false),
            visto: Cell::new((0, 0)),
            mind,
        });
        m.filtros[0].set_active(true);
        for (i, b) in m.filtros.iter().enumerate() {
            let w = Rc::downgrade(&m);
            b.connect_toggled(move |b| {
                if let Some(m) = w.upgrade().filter(|_| b.is_active()) {
                    m.filtro.set(i);
                    m.render();
                }
            });
        }
        for (id, sw) in &m.chaves {
            let (w, id) = (Rc::downgrade(&m), *id);
            sw.connect_state_set(move |_, on| {
                if let Some(m) = w.upgrade().filter(|m| !m.preenchendo.get()) {
                    m.executar(vec!["ajuste".into(), id.into(), if on { "sim" } else { "nao" }.into()]);
                }
                glib::Propagation::Proceed
            });
        }
        let w = Rc::downgrade(&m);
        m.anonimo.connect_state_set(move |_, on| {
            if let Some(m) = w.upgrade().filter(|m| !m.preenchendo.get()) {
                m.executar(vec!["anonimo".into(), if on { "sim" } else { "nao" }.into()]);
            }
            glib::Propagation::Proceed
        });
        let w = Rc::downgrade(&m);
        exportar.connect_clicked(move |_| {
            let Some(m) = w.upgrade() else { return };
            let w = Rc::downgrade(&m);
            crate::arquivos::seletor::salvar_arquivo(tr("Agents"), tr("Export the memory"), "memoria-kalango.json", None, move |p| {
                if let Some(m) = w.upgrade() {
                    m.executar(vec!["exportar".into(), p.display().to_string()]);
                }
            });
        });
        // forgetting everything takes a second click (within 4 s)
        let w = Rc::downgrade(&m);
        esquecer.connect_clicked(move |_| {
            let Some(m) = w.upgrade() else { return };
            if m.confirmando.replace(false) {
                m.esquecer_rotulo.set_text(tr("Forget everything"));
                m.executar(vec!["esquecer-tudo".into()]);
                return;
            }
            m.confirmando.set(true);
            m.esquecer_rotulo.set_text(tr("Click again to forget"));
            let w = Rc::downgrade(&m);
            glib::timeout_add_local_once(Duration::from_secs(4), move || {
                if let Some(m) = w.upgrade().filter(|m| m.confirmando.replace(false)) {
                    m.esquecer_rotulo.set_text(tr("Forget everything"));
                }
            });
        });
        m
    }

    fn linha_chave(nome: &str, explica: &str) -> (gtk::Box, gtk::Switch) {
        let l = caixa(Orientation::Horizontal, 12, "memoria-chave");
        let col = caixa(Orientation::Vertical, 1, "");
        col.set_hexpand(true);
        col.set_valign(Align::Center);
        let n = rotulo(nome, "central-limite-nome");
        n.set_xalign(0.0);
        col.append(&n);
        if !explica.is_empty() {
            let e = rotulo(explica, "central-agente-sub");
            e.set_xalign(0.0);
            col.append(&e);
        }
        l.append(&col);
        let sw = gtk::Switch::new();
        sw.add_css_class("central-switch");
        sw.set_valign(Align::Center);
        l.append(&sw);
        (l, sw)
    }

    /// The search field of the toolbar: the list shows only what contains the text.
    pub fn filtrar(self: &Rc<Self>, texto: &str) {
        *self.busca.borrow_mut() = texto.trim().to_lowercase();
        self.render();
    }

    /// Reloads when the memory file changed since it was read (the agent remembered or forgot something).
    pub fn verificar(self: &Rc<Self>) {
        if marca_do_arquivo() != self.visto.get() {
            self.recarregar();
        }
    }

    pub fn recarregar(self: &Rc<Self>) {
        self.mind.refresh();
        self.visto.set(marca_do_arquivo());
        let w = Rc::downgrade(self);
        let bin = crate::voz::agent_binary();
        crate::lateral::em_segundo_plano(move || {
            kalango_proc::command(&bin).args(["memoria", "listar"]).output().ok().filter(|o| o.status.success()).and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok())
        }, move |v| {
            let Some(m) = w.upgrade() else { return };
            match v {
                Some(v) => {
                    *m.dados.borrow_mut() = v;
                    m.render();
                }
                None => eprintln!("kalango-shell: kalango-agente memoria listar não respondeu"),
            }
        });
    }

    fn executar(self: &Rc<Self>, args: Vec<String>) {
        let w = Rc::downgrade(self);
        let bin = crate::voz::agent_binary();
        crate::lateral::em_segundo_plano(move || {
            let mut a = vec!["memoria".to_string()];
            a.extend(args);
            kalango_proc::command(&bin).args(&a).output().map_err(|e| e.to_string())
                .and_then(|o| if o.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&o.stderr).trim().to_string()) })
        }, move |r| {
            if let Err(e) = r {
                eprintln!("kalango-shell: memória do agente: {e}");
            }
            if let Some(m) = w.upgrade() {
                m.recarregar();
            }
        });
    }

    fn render(self: &Rc<Self>) {
        let v = self.dados.borrow().clone();
        self.preenchendo.set(true);
        let todas = v["lembrancas"].as_array().cloned().unwrap_or_default();
        let n = todas.len();
        let quantas = if n == 1 { tr("1 memory").to_string() } else { trf("{n} memories", &[("n", n.to_string())]) };
        self.resumo.set_text(&format!("{quantas} · {}", tr("kept only on this computer")));
        while let Some(x) = self.lista.first_child() {
            self.lista.remove(&x);
        }
        if let Some(e) = v["erro"].as_str() {
            let l = rotulo(e, "central-sub");
            l.set_xalign(0.0);
            l.set_wrap(true);
            self.lista.append(&l);
        }
        let busca = self.busca.borrow().clone();
        let filtro = self.filtro.get();
        let mut mostradas = 0;
        for (cat, nome) in CATEGORIAS {
            let mut itens: Vec<&Value> = todas.iter().filter(|l| l["categoria"] == *cat)
                .filter(|l| match filtro { 1 => l["origem"] == "voce", 2 => l["origem"] == "observado", _ => true })
                .filter(|l| busca.is_empty() || l["texto"].as_str().unwrap_or("").to_lowercase().contains(&busca)).collect();
            if itens.is_empty() {
                continue;
            }
            itens.sort_by_key(|l| -l["atualizado"].as_i64().unwrap_or(0));
            let s = rotulo(tr(nome), "central-painel-secao");
            s.set_xalign(0.0);
            s.set_margin_top(if mostradas == 0 { 12 } else { 18 });
            s.set_margin_bottom(10);
            self.lista.append(&s);
            for l in itens {
                self.lista.append(&self.item(l));
                mostradas += 1;
            }
        }
        if mostradas == 0 && v["erro"].is_null() {
            let vazio = rotulo(if n == 0 {
                tr("Nothing remembered yet. Tell the agent something about you (“remember that…”) and it shows up here.")
            } else {
                tr("No memory matches.")
            }, "central-sub");
            vazio.set_xalign(0.0);
            vazio.set_wrap(true);
            vazio.set_margin_top(16);
            self.lista.append(&vazio);
        }
        // how it works
        let cifrada = v["cifrada"].as_bool().unwrap_or(false);
        self.onde.set_text(if cifrada { tr("on this computer, encrypted") } else { tr("on this computer") });
        self.onde.set_tooltip_text((!cifrada).then_some(tr("A file only you can read. It is encrypted when the system keyring is available.")));
        self.tamanho.set_text(&tamanho(v["tamanho"].as_u64().unwrap_or(0)));
        for (id, sw) in &self.chaves {
            let padrao = matches!(*id, "ligada" | "aprender");
            sw.set_active(v["ajustes"][*id].as_bool().unwrap_or(padrao));
        }
        self.anonimo.set_active(v["anonimo"].as_bool().unwrap_or(false));
        self.preenchendo.set(false);
        if std::env::var_os("KALANGO_SHELL_DEBUG").is_some() {
            eprintln!("debug central: memória ({n} lembranças, {mostradas} mostradas, cifrada {cifrada}, anônimo {})", v["anonimo"].as_bool().unwrap_or(false));
        }
    }

    /// One memory: its colour bar, the text (or the field while it is edited), where it came from and when, edit and
    /// delete. Deleting slides it out first.
    fn item(self: &Rc<Self>, l: &Value) -> gtk::Revealer {
        let id = l["id"].as_u64().unwrap_or(0);
        let texto = l["texto"].as_str().unwrap_or("").to_string();
        let origem = l["origem"].as_str().unwrap_or("voce");
        let r = gtk::Revealer::new();
        r.set_transition_type(gtk::RevealerTransitionType::SlideUp);
        r.set_transition_duration(220);
        r.set_reveal_child(true);
        let card = caixa(Orientation::Horizontal, 12, "memoria-item");
        card.set_margin_bottom(6);
        let barra = caixa(Orientation::Vertical, 0, "memoria-barra");
        barra.add_css_class(l["categoria"].as_str().unwrap_or("preferencias"));
        barra.set_size_request(3, 28);
        barra.set_valign(Align::Center);
        card.append(&barra);
        let col = caixa(Orientation::Vertical, 4, "");
        col.set_hexpand(true);
        col.set_valign(Align::Center);
        if self.editando.get() == Some(id) {
            let e = gtk::Entry::new();
            e.set_text(&texto);
            e.add_css_class("memoria-edicao");
            let w = Rc::downgrade(self);
            e.connect_activate(move |e| {
                if let Some(m) = w.upgrade() {
                    m.editando.set(None);
                    let t = e.text().trim().to_string();
                    if t.is_empty() {
                        m.render();
                    } else {
                        m.executar(vec!["editar".into(), id.to_string(), t]);
                    }
                }
            });
            let k = gtk::EventControllerKey::new();
            let w = Rc::downgrade(self);
            k.connect_key_pressed(move |_, tecla, _, _| {
                if tecla == gtk::gdk::Key::Escape {
                    if let Some(m) = w.upgrade() {
                        m.editando.set(None);
                        m.render();
                    }
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            e.add_controller(k);
            col.append(&e);
            glib::idle_add_local_once(move || {
                e.grab_focus();
            });
        } else {
            let t = rotulo(&texto, "memoria-texto");
            t.set_xalign(0.0);
            t.set_wrap(true);
            col.append(&t);
        }
        let meta = caixa(Orientation::Horizontal, 8, "");
        let chip = rotulo(&match origem {
            "observado" => tr("observed").to_string(),
            "marcado" => tr("you marked").to_string(),
            "arquivo" => trf("from {folder}", &[("folder", l["fonte"].as_str().unwrap_or("").to_string())]),
            _ => tr("you said").to_string(),
        }, "memoria-origem");
        chip.add_css_class(origem);
        meta.append(&chip);
        let data = if origem == "observado" {
            trf("updated {when}", &[("when", quando(l["atualizado"].as_i64().unwrap_or(0)))])
        } else {
            quando(l["criado"].as_i64().unwrap_or(0))
        };
        meta.append(&rotulo(&data, "central-agente-sub"));
        col.append(&meta);
        card.append(&col);
        let editar = gtk::Button::new();
        editar.add_css_class("memoria-acao");
        editar.set_child(Some(&ui_icon("doc", "#8E8F99", 14)));
        editar.set_tooltip_text(Some(tr("Correct")));
        editar.set_valign(Align::Center);
        let w = Rc::downgrade(self);
        editar.connect_clicked(move |_| {
            if let Some(m) = w.upgrade() {
                m.editando.set(Some(id));
                m.render();
            }
        });
        card.append(&editar);
        let apagar = gtk::Button::new();
        apagar.add_css_class("memoria-acao");
        apagar.add_css_class("perigo");
        apagar.set_child(Some(&ui_icon("lixeira", "#EFA2A6", 14)));
        apagar.set_tooltip_text(Some(tr("Delete")));
        apagar.set_valign(Align::Center);
        crate::central::posicao_debug(&format!("apagar lembrança {id}"), apagar.upcast_ref());
        let (w, rw) = (Rc::downgrade(self), r.downgrade());
        apagar.connect_clicked(move |_| {
            if let Some(r) = rw.upgrade() {
                r.set_reveal_child(false);
            }
            let w = w.clone();
            glib::timeout_add_local_once(Duration::from_millis(240), move || {
                if let Some(m) = w.upgrade() {
                    m.executar(vec!["apagar".into(), id.to_string()]);
                }
            });
        });
        card.append(&apagar);
        r.set_child(Some(&card));
        r
    }
}

/// Kalango Mind's desktop entry (`imagem/mind/os.kalango.Mind.desktop`).
const MIND_DESKTOP: &str = "os.kalango.Mind.desktop";

/// The card's numbers from `kalango-mind --json stats`: what the Mind knows (its assertions: facts, hypotheses,
/// confirmed and records) and the reviews waiting for the person.
pub(crate) fn mind_numbers(json: &str) -> Option<(u64, u64)> {
    let v: Value = serde_json::from_str(json).ok()?;
    Some((v["assertions"].as_u64()?, v["reviews_pending"].as_u64().unwrap_or(0)))
}

/// "1 102" (the design's, in Portuguese), "1,102" in English, "1.102" in German: thousands as the language writes them.
pub(crate) fn grouped(n: u64) -> String {
    grouped_in(n, kalango_i18n::active_locale())
}

pub(crate) fn grouped_in(n: u64, locale: Option<&str>) -> String {
    let lang = locale.unwrap_or("en").split(['_', '-']).next().unwrap_or("en");
    let sep = match lang {
        "de" | "es" | "it" => '.',
        "pt" | "fr" | "ru" => '\u{a0}',
        _ => ',',
    };
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(sep);
        }
        out.push(c);
    }
    out
}

/// The Mind's numbers, only from its service already running: the card never starts it. On the system its socket is
/// systemd's (kalango-knowd.socket, imagem/mind): a connection would start the service, and create the person's
/// store, only because the Central opened. So systemd is asked whether the service runs, and the socket is not
/// touched; without systemd (no socket activation either: a session started by hand) the socket answering is enough.
fn read_mind_numbers() -> Option<(u64, u64)> {
    let runtime = std::path::PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty())?);
    mind_numbers_in(&runtime, mind_service_running())
}

/// Whether the card may ask the Mind: what systemd says of its service; with no systemd, whether its socket answers.
pub(crate) fn may_ask_the_mind(running: Option<bool>, socket_answers: impl FnOnce() -> bool) -> bool {
    running.unwrap_or_else(socket_answers)
}

/// Whether `kalango-knowd.service` is active in the session's systemd (asked on the session bus, never starting
/// anything); None when no systemd answers there.
fn mind_service_running() -> Option<bool> {
    const SYSTEMD: &str = "org.freedesktop.systemd1";
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok()?;
    let call = |path: &str, iface: &str, method: &str, args: glib::Variant| {
        bus.call_sync(Some(SYSTEMD), path, iface, method, Some(&args), None, gio::DBusCallFlags::NO_AUTO_START, 2000, gio::Cancellable::NONE)
    };
    let unit = match call("/org/freedesktop/systemd1", "org.freedesktop.systemd1.Manager", "GetUnit", ("kalango-knowd.service",).to_variant()) {
        Ok(v) => v,
        // no systemd on this bus
        Err(e) if e.matches(gio::DBusError::ServiceUnknown) || e.matches(gio::DBusError::NameHasNoOwner) => return None,
        // systemd answered without the unit loaded (it is not running), or did not answer: not running, as far as
        // the card goes (a socket left untouched)
        Err(_) => return Some(false),
    };
    let path = unit.child_value(0).get::<glib::variant::ObjectPath>()?;
    let state = call(path.as_str(), "org.freedesktop.DBus.Properties", "Get", ("org.freedesktop.systemd1.Unit", "ActiveState").to_variant())
        .ok()
        .and_then(|v| v.child_value(0).as_variant())
        .and_then(|v| v.get::<String>());
    Some(matches!(state.as_deref(), Some("active" | "reloading")))
}

/// (`runtime`: the session's runtime dir, where the service's socket is; `running`: what systemd says)
fn mind_numbers_in(runtime: &std::path::Path, running: Option<bool>) -> Option<(u64, u64)> {
    if !may_ask_the_mind(running, || std::os::unix::net::UnixStream::connect(runtime.join("kalango/know.sock")).is_ok()) {
        return None;
    }
    let bin = glib::find_program_in_path("kalango-mind")?;
    let mut cmd = kalango_proc::command(bin);
    cmd.args(["--json", "stats"]).stdin(Stdio::null()).stderr(Stdio::null());
    mind_numbers(&output_within(cmd, std::time::Duration::from_secs(3))?)
}

/// A command's output when it ends well within `limit`; past it the command is stopped (a service that hangs leaves
/// no thread waiting on it).
fn output_within(mut cmd: Command, limit: std::time::Duration) -> Option<String> {
    use std::io::Read;
    let mut child = cmd.stdout(Stdio::piped()).spawn().ok()?;
    let end = std::time::Instant::now() + limit;
    loop {
        match child.try_wait().ok()? {
            Some(status) => {
                let mut out = String::new();
                child.stdout.take()?.read_to_string(&mut out).ok()?;
                return status.success().then_some(out);
            }
            None if std::time::Instant::now() >= end => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            None => std::thread::sleep(std::time::Duration::from_millis(25)),
        }
    }
}

/// The Kalango Mind card: its icon and name, how much it knows, where the facts live; "Abrir o Kalango Mind" (its
/// desktop entry) and its review queue. Without the app: what it is, and the Central de Apps.
struct MindCard {
    root: gtk::Box,
    icon: gtk::Image,
    glyph: gtk::Image,
    count: gtk::Label,
    text: gtk::Label,
    open: gtk::Button,
    queue: gtk::Button,
    installed: Cell<bool>,
    /// Which read of the numbers counts: the last one asked (an older one coming back later is dropped).
    reading: Cell<u64>,
    shell: Weak<Shell>,
}

impl MindCard {
    /// `narrow`: in the narrow panel (340 px), the buttons one under the other.
    fn new(shell: Weak<Shell>, narrow: bool) -> Rc<MindCard> {
        let root = caixa(Orientation::Vertical, 10, "central-cartao");
        root.add_css_class("memoria-mind");
        let head = caixa(Orientation::Horizontal, 8, "");
        let icon = gtk::Image::new();
        icon.set_pixel_size(18);
        icon.set_valign(Align::Center);
        head.append(&icon);
        // (no app, no icon of its own: the memory's glyph, drawn on its 16 px grid in the icon's 18 px place)
        let glyph = ui_icon("cerebro", "#A5A1E2", 16);
        glyph.set_margin_start(1);
        glyph.set_margin_end(1);
        glyph.set_margin_top(1);
        glyph.set_margin_bottom(1);
        glyph.set_valign(Align::Center);
        head.append(&glyph);
        let name = rotulo("Kalango Mind", "memoria-mind-nome");
        name.set_xalign(0.0);
        name.set_hexpand(true);
        head.append(&name);
        let count = rotulo("", "memoria-mind-selo");
        count.set_valign(Align::Center);
        count.set_visible(false);
        head.append(&count);
        root.append(&head);
        let text = rotulo("", "memoria-mind-texto");
        text.set_xalign(0.0);
        text.set_wrap(true);
        // (a small natural width: it wraps at the card's width, never widens the panel)
        text.set_max_width_chars(24);
        text.set_hexpand(true);
        root.append(&text);
        // side by side as the design draws them; on the narrow panel one under the other (side by side they are wider than
        // its 267 px for them, and would widen it). In the wide one (about 400 px) the longest pair of the 8 languages,
        // French and Russian, is about 305
        let buttons = caixa(if narrow { Orientation::Vertical } else { Orientation::Horizontal }, 8, "");
        let open = gtk::Button::with_label("");
        open.add_css_class("wifi-botao");
        open.add_css_class("principal");
        let queue = gtk::Button::with_label("");
        queue.add_css_class("wifi-botao");
        queue.add_css_class("memoria-mind-fila");
        for b in [&open, &queue] {
            b.set_halign(Align::Start);
            buttons.append(b);
        }
        root.append(&buttons);
        crate::central::posicao_debug_sempre("memoria abrir o mind", open.upcast_ref());
        crate::central::posicao_debug_sempre("memoria fila do mind", queue.upcast_ref());
        let c = Rc::new(MindCard { root, icon, glyph, count, text, open, queue, installed: Cell::new(false), reading: Cell::new(0), shell });
        let w = Rc::downgrade(&c);
        c.open.connect_clicked(move |_| {
            if let Some(c) = w.upgrade() {
                c.open_it(&[]);
            }
        });
        let w = Rc::downgrade(&c);
        c.queue.connect_clicked(move |_| {
            if let Some(c) = w.upgrade() {
                c.open_it(&["--section", "review"]);
            }
        });
        c
    }

    /// Whether the app is there (it can be installed or removed while the page is open), and its numbers (on entering
    /// the page: the Central built for another page reads nothing).
    fn refresh(self: &Rc<Self>) {
        let reading = self.reading.get() + 1;
        self.reading.set(reading);
        let info = gio::DesktopAppInfo::new(MIND_DESKTOP);
        let installed = info.is_some();
        self.installed.set(installed);
        // (an icon the theme has: a name it lacks would draw the "missing" picture)
        let theme = gtk::gdk::Display::default().map(|d| gtk::IconTheme::for_display(&d));
        let icon = info.as_ref().and_then(|i| i.icon()).filter(|i| theme.as_ref().is_some_and(|t| t.has_gicon(i)));
        if let Some(i) = &icon {
            self.icon.set_from_gicon(i);
        }
        self.icon.set_visible(icon.is_some());
        self.glyph.set_visible(icon.is_none());
        if installed {
            self.text.set_text(tr("The facts with a source, the hypotheses and what you confirmed live in Kalango Mind. Only the memory's controls are here."));
            self.open.set_label(tr("Open Kalango Mind"));
        } else {
            self.text.set_text(tr("Kalango Mind is not installed. It keeps what your agents learn, with the source of each fact, and the hypotheses waiting for you."));
            self.open.set_label(tr("Open the App Center"));
        }
        self.queue.set_visible(installed);
        if !installed {
            self.count.set_visible(false);
            return;
        }
        if self.queue.label().is_none_or(|l| l.is_empty()) {
            self.queue.set_label(tr("Review queue"));
        }
        let w = Rc::downgrade(self);
        crate::lateral::em_segundo_plano(read_mind_numbers, move |n| {
            if let Some(c) = w.upgrade().filter(|c| c.reading.get() == reading) {
                c.show_numbers(n);
            }
        });
    }

    /// How much the Mind knows and the reviews waiting; none (its service is not running): no count.
    fn show_numbers(&self, n: Option<(u64, u64)>) {
        match n {
            Some((items, reviews)) => {
                self.count.set_text(&if items == 1 { tr("1 item").to_string() } else { trf("{n} items", &[("n", grouped(items))]) });
                self.queue.set_label(&trf("Review queue · {n}", &[("n", grouped(reviews))]));
            }
            None => self.queue.set_label(tr("Review queue")),
        }
        self.count.set_visible(n.is_some() && self.installed.get());
    }

    /// Opens the Mind (with a section of it), or, without it, the Central de Apps on it.
    fn open_it(self: &Rc<Self>, args: &[&str]) {
        let Some(info) = gio::DesktopAppInfo::new(MIND_DESKTOP) else {
            if let Some(s) = self.shell.upgrade() {
                crate::app_store::open(&s, Some("Kalango Mind".into()));
            }
            self.refresh();
            return;
        };
        let r = if args.is_empty() { crate::apps::launch_info(&info, &[]) } else { crate::apps::launch_info_with_args(&info, args) };
        match r {
            Ok(()) => {
                crate::apps::record_use("os.kalango.Mind");
                if std::env::var_os("KALANGO_SHELL_DEBUG").is_some() {
                    eprintln!("debug central: Kalango Mind aberto {}", args.join(" "));
                }
            }
            Err(e) => eprintln!("kalango-shell: abrir o Kalango Mind: {e}"),
        }
    }
}

/// The hours window (start hour, length) holding at least 70% of the launches, the shortest one (2 to 8 hours).
pub(crate) fn janela_de_horas(horas: &[u32]) -> Option<(u32, u32)> {
    let mut hist = [0usize; 24];
    for h in horas {
        hist[(*h % 24) as usize] += 1;
    }
    let total = horas.len();
    (2..=8u32).find_map(|len| {
        (0..24u32).map(|ini| (ini, (0..len).map(|k| hist[((ini + k) % 24) as usize]).sum::<usize>()))
            .filter(|(_, n)| *n * 10 >= total * 7).max_by_key(|(_, n)| *n).map(|(ini, _)| (ini, len))
    })
}

/// "Learn from what I do": the apps opened at a regular time of day (at least 6 times in the last 30 days, 70% of
/// them within a few hours) become observed memories. The agent runtime keeps them only while learning is on.
pub fn observar_habitos(shell: &Rc<Shell>) {
    let agora = glib::DateTime::now_local().map(|d| d.to_unix()).unwrap_or(0);
    let mut por_app: std::collections::BTreeMap<String, Vec<u32>> = Default::default();
    for (id, t) in crate::apps::uses() {
        if agora - t <= 30 * 86_400 {
            if let Ok(d) = glib::DateTime::from_unix_local(t) {
                por_app.entry(id).or_default().push(d.hour() as u32);
            }
        }
    }
    let fatos: Vec<Value> = por_app.iter().filter(|(_, h)| h.len() >= 6).filter_map(|(id, horas)| {
        let (ini, len) = janela_de_horas(horas)?;
        let nome = shell.todos.iter().find(|a| a.id == *id).map(|a| a.nome.clone())?;
        Some(serde_json::json!({
            "chave": format!("app-horario:{id}"), "categoria": "rotinas",
            "texto": trf("Usually opens {app} between {from}h and {to}h", &[("app", nome), ("from", ini.to_string()), ("to", ((ini + len) % 24).to_string())]),
        }))
    }).collect();
    let bin = crate::voz::agent_binary();
    let entrada = Value::Array(fatos).to_string();
    crate::lateral::em_segundo_plano(move || {
        let mut c = kalango_proc::command(&bin).args(["memoria", "observar"]).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().ok()?;
        use std::io::Write;
        c.stdin.take()?.write_all(entrada.as_bytes()).ok()?;
        c.wait().ok()
    }, |_| {});
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn habits_need_a_regular_time() {
        // evenings, across midnight
        let (ini, len) = janela_de_horas(&[20, 21, 22, 23, 0, 1, 21, 22]).unwrap();
        assert!(len <= 4 && (20..24).contains(&ini), "{ini} {len}");
        assert_eq!(janela_de_horas(&[9, 9, 10, 9, 10, 9]), Some((9, 2)));
        // spread over the day: no habit
        assert_eq!(janela_de_horas(&[1, 4, 7, 10, 13, 16, 19, 22]), None);
    }

    #[test]
    fn the_mind_card_reads_the_minds_numbers() {
        let json = r#"{"assertions": 1102, "confirmed": 40, "facts": 900, "reviews_pending": 9, "vaults": 1}"#;
        assert_eq!(mind_numbers(json), Some((1102, 9)));
        assert_eq!(mind_numbers(r#"{"assertions": 3}"#), Some((3, 0)));
        assert_eq!(mind_numbers("kalango-mind: o serviço não respondeu"), None);
        assert_eq!(grouped_in(1102, Some("pt_BR")), "1\u{a0}102");
        assert_eq!(grouped_in(999, Some("pt_BR")), "999");
        assert_eq!(grouped_in(1_234_567, Some("pt_BR")), "1\u{a0}234\u{a0}567");
        assert_eq!(grouped_in(1102, None), "1,102");
        assert_eq!(grouped_in(1102, Some("de")), "1.102");
        assert_eq!(grouped_in(1102, Some("zh_CN")), "1,102");
    }

    #[test]
    fn without_the_service_the_mind_is_not_opened_by_the_card() {
        // a runtime dir with no socket (or a dead one) and no systemd: no numbers, and the command line never runs (it
        // would create the Mind's store in the person's data)
        let dir = std::env::temp_dir().join(format!("kalango-mind-card-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("kalango")).unwrap();
        std::fs::write(dir.join("kalango/know.sock"), "").unwrap();
        let n = mind_numbers_in(&dir, None);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(n, None);
    }

    /// On the system the socket is systemd's and a connection starts the service: while systemd says it does not
    /// run, the card does not connect (the listener here stands for systemd's socket and gets no one).
    #[test]
    fn the_card_does_not_wake_the_mind() {
        let dir = std::env::temp_dir().join(format!("kalango-mind-wake-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("kalango")).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(dir.join("kalango/know.sock")).unwrap();
        listener.set_nonblocking(true).unwrap();
        let n = mind_numbers_in(&dir, Some(false));
        let woken = listener.accept().map(|_| true).unwrap_or_else(|e| e.kind() != std::io::ErrorKind::WouldBlock);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(n, None);
        assert!(!woken, "the card connected to the Mind's socket while its service was not running");
        // systemd's answer decides, the socket is only asked without systemd
        assert!(!may_ask_the_mind(Some(false), || panic!("the socket was touched")));
        assert!(may_ask_the_mind(Some(true), || panic!("the socket was touched")));
        assert!(may_ask_the_mind(None, || true) && !may_ask_the_mind(None, || false));
    }

    #[test]
    fn a_command_that_hangs_is_given_up() {
        let mut cmd = kalango_proc::command("sleep");
        cmd.arg("30");
        let t = std::time::Instant::now();
        assert_eq!(output_within(cmd, std::time::Duration::from_millis(300)), None);
        assert!(t.elapsed() < std::time::Duration::from_secs(5));
        let mut cmd = kalango_proc::command("echo");
        cmd.arg("{}");
        assert_eq!(output_within(cmd, std::time::Duration::from_secs(5)).as_deref(), Some("{}\n"));
    }

    /// The Kalango Mind card against the design's golds, dark and light (`testes/design/memoria-cartao-mind*.png` with
    /// the app, `memoria-cartao-sem-mind*.png` without it): each part where the design puts it, within 2 px (4 in the
    /// light theme), and the picture within the design's.
    #[test]
    fn the_mind_card_matches_the_design() {
        use crate::gold_test as o;
        let Some(dir) = o::isolated("memoria-mind") else {
            eprintln!("(sem KALANGO_TESTE_GTK e uma tela: pulado)");
            return;
        };
        let entry = dir.join("data/applications").join(MIND_DESKTOP);
        // (the image's entry, with a program that exists anywhere: the test opens nothing)
        let text = include_str!("../../../imagem/mind/os.kalango.Mind.desktop").replace("Exec=kalango-mind-app", "Exec=true");
        std::fs::write(&entry, text).unwrap();
        let card = MindCard::new(Weak::new(), false);
        card.refresh();
        card.root.set_size_request(492, -1);
        // (its own height, not the window's: the window keeps the size of the card's first, taller state)
        card.root.set_valign(Align::Start);
        let window = gtk::Window::new();
        window.set_decorated(false);
        window.set_child(Some(&card.root));
        window.present();
        o::run(1500);
        // (the test has no Mind service: its read comes back with no numbers; the design's, as the service would give, and
        // a read still on its way dropped)
        card.reading.set(card.reading.get() + 1);
        card.show_numbers(Some((1102, 9)));
        o::run(300);
        assert!(card.installed.get());
        assert_eq!(card.open.label().as_deref(), Some("Abrir o Kalango Mind"));
        assert_eq!(card.queue.label().as_deref(), Some("Fila de revisão · 9"));
        assert_eq!(card.count.text(), "1\u{a0}102 itens");
        let root = &card.root;
        let checks = o::Checks::default();
        let out = o::captures(&dir);
        let name = nodes_label(&card.root, "Kalango Mind");
        let set_theme = |estilo: &str| {
            crate::tema::salvar(&crate::tema::Tema { estilo: estilo.into(), ..crate::tema::ler() });
            crate::tema::aplicar(&crate::tema::ler());
            o::run(800);
        };
        // one state of the card against its gold: each part where the design puts it, then the picture
        let compare =
            |variant: &str, parts: &[(&str, &gtk::Widget, &str, &str, bool)], wrapped: &[&str], icon_mask: &[(usize, usize, usize, usize)]| {
                let light = variant.ends_with("claro");
                let backdrop = if light { [244u8, 244, 246] } else { [21, 22, 27] };
                // where each part is (the light theme's Roboto has shorter lines than Inter: its own gold). The design draws
                // Roboto from FigCraft's variable font (with a SemiBold) and the system has the static Roboto (Medium for
                // 600): the light theme's texts, and what they size, differ by up to 4 % more than Inter's
                let nodes = o::nodes(variant);
                let (tol, stretch, max_differing, max_mean) = if light { (4.0, 0.04, 0.03, 6.0) } else { (2.0, 0.02, 0.015, 3.0) };
                let want = (nodes[0].w as i32, nodes[0].h as i32);
                let got = o::size(root);
                checks.that(
                    got.0 == want.0 && f64::from(got.1.abs_diff(want.1)) <= if light { tol } else { 0.0 },
                    format!("{variant}: the card's size {got:?}, in the design {want:?}"),
                );
                for (what, w, layer, kind, size) in parts {
                    checks.at(&format!("{variant}: {what}"), o::bounds(*w, root), o::node(&nodes, layer, kind), tol, stretch, *size);
                }
                let shot = o::render(&window, root);
                let gold = o::load(&o::gold_dir().join(format!("{variant}.png")));
                o::side_by_side(&shot, &gold, backdrop, &out.join(format!("{variant}-lado-a-lado.png")));
                // the texts by where they are inked (GTK's hinted Inter at 12 px runs up to 2.5 % narrower than
                // FigCraft's: the 446 px line of the card without the app ends 10 px short); the rest pixel by pixel
                let text_stretch = if light { stretch } else { 0.025 };
                checks.texts(variant, &shot, &gold, backdrop, &nodes, tol as usize, text_stretch, if light { wrapped } else { &[] });
                let mut mask = o::text_boxes(&nodes, 3);
                mask.extend_from_slice(icon_mask);
                let d = o::diff(&shot, &gold, backdrop, 48, &mask);
                eprintln!("{variant}: {:.2} % dos pixels diferem, diferença média {:.2}", d.differing * 100.0, d.mean);
                checks.that(
                    d.differing < max_differing && d.mean < max_mean,
                    format!("{variant}: {:.2} % differ, mean {:.2} (see {})", d.differing * 100.0, d.mean, out.display()),
                );
                (shot, gold, nodes, backdrop)
            };
        // with the Mind: dark then light (the Mind's icon masked: the test has no icon theme with it)
        for variant in ["memoria-cartao-mind", "memoria-cartao-mind-claro"] {
            if variant.ends_with("claro") {
                set_theme("claro");
            }
            let icon: &gtk::Widget = if card.icon.is_visible() { card.icon.upcast_ref() } else { card.glyph.upcast_ref() };
            let parts: [(&str, &gtk::Widget, &str, &str, bool); 6] = [
                ("ícone", icon, "app/Kalango Mind", "frame", true),
                ("Kalango Mind", name.upcast_ref(), "Agentes › Memória", "text", false),
                ("quantos itens", card.count.upcast_ref(), "selo · 1 102 itens", "instance", true),
                ("o que fica onde", card.text.upcast_ref(), "A memória dos agentes ag", "text", true),
                ("Abrir o Kalango Mind", card.open.upcast_ref(), "botão · Abrir o Kalango Mind", "instance", true),
                ("Fila de revisão", card.queue.upcast_ref(), "botão · Fila de revisão · 9", "instance", true),
            ];
            // (in the light theme the paragraph breaks its line at another word: Roboto's widths are not FigCraft's)
            let (shot, gold, nodes, backdrop) = compare(variant, &parts, &["A memória dos agentes ag"], &[(15, 15, 18, 19)]);
            // the review button's own colour, beside its label (k_surface2 in both themes; the light theme's value swap
            // alone would make it the card's white, which the masked difference above lets through)
            let b = o::node(&nodes, "botão · Fila de revisão · 9", "instance");
            let region = (b.x as usize + 4, b.y as usize + 8, 8, 20);
            let (got, want) = (o::mean_colour(&shot, backdrop, region), o::mean_colour(&gold, backdrop, region));
            checks.that((0..3).all(|i| (got[i] - want[i]).abs() < 3.0), format!("{variant}: the review button {got:?}, in the design {want:?}"));
        }
        // one item: said in the singular
        card.show_numbers(Some((1, 0)));
        assert_eq!(card.count.text(), "1 item");
        // the narrow panel (340 px: 297 inside its padding and border): the buttons one under the other, the card no wider
        // than that even at its natural width (the panel's box gives it its natural width when there is room)
        let narrow = MindCard::new(Weak::new(), true);
        narrow.refresh();
        narrow.reading.set(narrow.reading.get() + 1);
        narrow.show_numbers(Some((1102, 9)));
        let narrow_window = gtk::Window::new();
        narrow_window.set_decorated(false);
        narrow_window.set_child(Some(&narrow.root));
        narrow_window.present();
        o::run(500);
        let (min, natural, _, _) = narrow.root.measure(Orientation::Horizontal, -1);
        assert!(natural <= 297, "the narrow card asks {min}..{natural} px: it must fit the panel");
        let (open_at, queue_at) = (o::bounds(&narrow.open, &narrow.root), o::bounds(&narrow.queue, &narrow.root));
        assert!(queue_at.1 >= open_at.1 + open_at.3, "the review button under the open one: {open_at:?} {queue_at:?}");
        narrow_window.close();
        // the app removed while the page is open: the card says so and offers the Central de Apps (design "Memória · sem
        // o Kalango Mind"), light first (the theme the test is in), then dark; the memory's glyph is ours: not masked
        std::fs::remove_file(&entry).unwrap();
        o::run(1500);
        card.refresh();
        o::run(300);
        assert!(!card.installed.get());
        assert_eq!(card.open.label().as_deref(), Some("Abrir a Central de Apps"));
        assert!(!card.queue.is_visible() && !card.count.is_visible() && card.glyph.is_visible() && !card.icon.is_visible());
        assert!(card.text.text().starts_with("O Kalango Mind não está instalado"));
        for variant in ["memoria-cartao-sem-mind-claro", "memoria-cartao-sem-mind"] {
            if !variant.ends_with("claro") {
                set_theme("escuro");
            }
            let parts: [(&str, &gtk::Widget, &str, &str, bool); 4] = [
                ("glifo da memória", card.glyph.upcast_ref(), "glifo · memória", "frame", true),
                ("Kalango Mind", name.upcast_ref(), "Agentes › Memória", "text", false),
                ("não está instalado", card.text.upcast_ref(), "O Kalango Mind não está instalado", "text", true),
                ("Abrir a Central de Apps", card.open.upcast_ref(), "botão · Abrir a Central de Apps", "instance", true),
            ];
            compare(variant, &parts, &["O Kalango Mind não está instalado"], &[]);
        }
        checks.finish();
        o::clean(&dir);
    }

    /// The label with that text inside a widget.
    #[cfg(test)]
    fn nodes_label(root: &gtk::Box, text: &str) -> gtk::Label {
        fn find(w: &gtk::Widget, text: &str) -> Option<gtk::Label> {
            if let Some(l) = w.downcast_ref::<gtk::Label>().filter(|l| l.text() == text) {
                return Some(l.clone());
            }
            let mut c = w.first_child();
            while let Some(x) = c {
                if let Some(l) = find(&x, text) {
                    return Some(l);
                }
                c = x.next_sibling();
            }
            None
        }
        find(root.upcast_ref(), text).unwrap_or_else(|| panic!("no label «{text}»"))
    }

    #[test]
    fn requests_from_the_search_field() {
        assert!(e_pedido("Esqueça que eu moro em Recife"));
        assert!(e_pedido("lembre que prefiro tema escuro"));
        assert!(!e_pedido("tema escuro"));
    }
}
