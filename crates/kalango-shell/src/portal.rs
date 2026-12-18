//! KalangoOS's portal backend (org.freedesktop.impl.portal.desktop.kalango): the FileChooser that every app's
//! "Abrir" and "Salvar" goes through (designs "Abrir arquivo" and "Salvar como", the chooser in arquivos_seletor.rs),
//! Access, the permission request of the Camera, Device and Location portals (design "Permissão de app",
//! access_dialog.rs), ScreenCast, the system's choice of what an app sees (design "Compartilhar tela",
//! screen_share.rs), and AppChooser, the "Abrir com" an app's file goes through when its type has more than one app
//! (design "Abrir com · portal do sistema (AppChooser)", app_chooser.rs).
//! xdg-desktop-portal picks it for the KalangoOS desktop (kalangoos-portals.conf); the other portals stay with the
//! GTK backend. Apps reach it as the session sets them to (GDK_DEBUG=portals for GTK 4, GTK_USE_PORTAL=1 for GTK 3).

use crate::arquivos::seletor::{self, Filtro, Modo, Pedido};
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use kalango_i18n::tr;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

const NAME: &str = "org.freedesktop.impl.portal.desktop.kalango";
const PATH: &str = "/org/freedesktop/portal/desktop";

const XML: &str = r#"<node>
  <interface name="org.freedesktop.impl.portal.Settings">
    <method name="ReadAll">
      <arg type="as" name="namespaces" direction="in"/>
      <arg type="a{sa{sv}}" name="value" direction="out"/>
    </method>
    <method name="Read">
      <arg type="s" name="namespace" direction="in"/>
      <arg type="s" name="key" direction="in"/>
      <arg type="v" name="value" direction="out"/>
    </method>
    <signal name="SettingChanged">
      <arg type="s" name="namespace"/>
      <arg type="s" name="key"/>
      <arg type="v" name="value"/>
    </signal>
    <property name="version" type="u" access="read"/>
  </interface>
  <interface name="org.freedesktop.impl.portal.FileChooser">
    <method name="OpenFile">
      <arg type="o" name="handle" direction="in"/><arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/><arg type="s" name="title" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/><arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="SaveFile">
      <arg type="o" name="handle" direction="in"/><arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/><arg type="s" name="title" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/><arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="SaveFiles">
      <arg type="o" name="handle" direction="in"/><arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/><arg type="s" name="title" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/><arg type="a{sv}" name="results" direction="out"/>
    </method>
  </interface>
  <interface name="org.freedesktop.impl.portal.ScreenCast">
    <method name="CreateSession">
      <arg type="o" name="handle" direction="in"/><arg type="o" name="session_handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/><arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/><arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="SelectSources">
      <arg type="o" name="handle" direction="in"/><arg type="o" name="session_handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/><arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/><arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="Start">
      <arg type="o" name="handle" direction="in"/><arg type="o" name="session_handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/><arg type="s" name="parent_window" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/><arg type="a{sv}" name="results" direction="out"/>
    </method>
    <property name="AvailableSourceTypes" type="u" access="read"/>
    <property name="AvailableCursorModes" type="u" access="read"/>
    <property name="version" type="u" access="read"/>
  </interface>
  <interface name="org.freedesktop.impl.portal.Print">
    <method name="PreparePrint">
      <arg type="o" name="handle" direction="in"/><arg type="s" name="app_id" direction="in"/><arg type="s" name="parent_window" direction="in"/>
      <arg type="s" name="title" direction="in"/><arg type="a{sv}" name="settings" direction="in"/><arg type="a{sv}" name="page_setup" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/><arg type="u" name="response" direction="out"/><arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="Print">
      <arg type="o" name="handle" direction="in"/><arg type="s" name="app_id" direction="in"/><arg type="s" name="parent_window" direction="in"/>
      <arg type="s" name="title" direction="in"/><arg type="h" name="fd" direction="in"/><arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/><arg type="a{sv}" name="results" direction="out"/>
    </method>
    <property name="version" type="u" access="read"/>
  </interface>
  <interface name="org.freedesktop.impl.portal.Access">
    <method name="AccessDialog">
      <arg type="o" name="handle" direction="in"/><arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/><arg type="s" name="title" direction="in"/>
      <arg type="s" name="subtitle" direction="in"/><arg type="s" name="body" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/><arg type="a{sv}" name="results" direction="out"/>
    </method>
  </interface>
  <interface name="org.freedesktop.impl.portal.AppChooser">
    <method name="ChooseApplication">
      <arg type="o" name="handle" direction="in"/><arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/><arg type="as" name="choices" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/><arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="UpdateChoices">
      <arg type="o" name="handle" direction="in"/><arg type="as" name="choices" direction="in"/>
    </method>
  </interface>
</node>"#;

fn debug() -> bool {
    std::env::var_os("KALANGO_SHELL_DEBUG").is_some()
}

/// The app as the person knows it: its desktop file's name; an app outside a sandbox often comes without an id,
/// and then it is the window in focus (the one whose button asked).
fn app_name(app_id: &str) -> String {
    // with an id: its desktop file's name, or the id's last part ("com.discordapp.Discord" → "Discord")
    if !app_id.is_empty() {
        return gio::DesktopAppInfo::new(&format!("{app_id}.desktop")).map(|a| a.name().to_string())
            .unwrap_or_else(|| app_id.rsplit('.').next().unwrap_or(app_id).to_string());
    }
    // without one: the window in focus
    let Some(s) = crate::shell_atual() else { return String::new() };
    let Some(j) = s.estado.janelas.borrow().values().find(|j| j.focada).cloned() else { return String::new() };
    gio::DesktopAppInfo::new(&format!("{}.desktop", j.app_id)).map(|a| a.name().to_string()).unwrap_or(j.titulo)
}

/// Whether a chooser was asked for by Kalango Mind: by the id the portal found for the app; an app outside a sandbox
/// often comes without one, and then by the window in focus, whose button asked (an agent never focuses the Mind nor
/// clicks in it: kalangod refuses both, so with the Mind in focus the request is the person's).
fn asked_by_mind(app_id: &str, focused_app_id: Option<&str>) -> bool {
    const MIND: &str = "os.kalango.Mind";
    if app_id.is_empty() {
        focused_app_id == Some(MIND)
    } else {
        app_id == MIND
    }
}

/// A path the portal sends as bytes (NUL-terminated).
fn path_of(v: Option<glib::Variant>) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let b: Vec<u8> = v?.get()?;
    let b: Vec<u8> = b.into_iter().take_while(|c| *c != 0).collect();
    (!b.is_empty()).then(|| PathBuf::from(std::ffi::OsStr::from_bytes(&b)))
}

/// The app's filters: (name, [(0 glob | 1 mime, pattern)]).
fn filters_of(v: Option<glib::Variant>) -> Vec<Filtro> {
    let list: Vec<(String, Vec<(u32, String)>)> = v.and_then(|v| v.get()).unwrap_or_default();
    list.into_iter().map(|(nome, regras)| {
        let mut f = Filtro { nome, ..Default::default() };
        for (k, p) in regras {
            if k == 0 { f.globs.push(p) } else { f.mimes.push(p) }
        }
        f
    }).collect()
}

fn filter_variant(f: &Filtro) -> glib::Variant {
    let regras: Vec<(u32, String)> = f.globs.iter().map(|g| (0u32, g.clone())).chain(f.mimes.iter().map(|m| (1u32, m.clone()))).collect();
    (f.nome.clone(), regras).to_variant()
}

/// (ua{sv}): built from its parts — a tuple holding a Variant would box it as "v".
fn reply(inv: gio::DBusMethodInvocation, response: u32, results: glib::VariantDict) {
    inv.return_value(Some(&reply_value(response, results)));
}

fn reply_value(response: u32, results: glib::VariantDict) -> glib::Variant {
    glib::Variant::tuple_from_iter([response.to_variant(), results.end()])
}

/// ChooseApplication's results: the app chosen (a desktop id without ".desktop") and, when there is one, the token
/// that lets it take the focus.
fn chosen(id: &str, token: Option<String>) -> glib::VariantDict {
    let d = glib::VariantDict::new(None);
    d.insert_value("choice", &id.to_variant());
    if let Some(t) = token {
        d.insert_value("activation_token", &t.to_variant());
    }
    d
}

fn choose(method: &str, params: &glib::Variant, inv: gio::DBusMethodInvocation, c: &gio::DBusConnection) {
    let handle: String = params.child_value(0).get::<glib::variant::ObjectPath>().map(|p| p.as_str().to_string()).unwrap_or_default();
    let app_id: String = params.child_value(1).get().unwrap_or_default();
    let title: String = params.child_value(3).get().unwrap_or_default();
    let opts = glib::VariantDict::new(Some(&params.child_value(4)));
    let get_b = |k: &str| opts.lookup_value(k, None).and_then(|v| v.get::<bool>()).unwrap_or(false);
    let filtros = filters_of(opts.lookup_value("filters", None));
    let atual: Option<(String, Vec<(u32, String)>)> = opts.lookup_value("current_filter", None).and_then(|v| v.get());
    let filtro = atual.and_then(|(n, _)| filtros.iter().position(|f| f.nome == n)).or((!filtros.is_empty()).then_some(0));
    let salvar = method != "OpenFile";
    let current_file = path_of(opts.lookup_value("current_file", None));
    let pasta = path_of(opts.lookup_value("current_folder", None)).or_else(|| current_file.as_ref().and_then(|p| p.parent().map(|x| x.to_path_buf())));
    let nome = opts.lookup_value("current_name", None).and_then(|v| v.get::<String>())
        .or_else(|| current_file.as_ref().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())))
        .unwrap_or_else(|| tr("Untitled").to_string());
    let modo = if salvar { Modo::Salvar { nome } } else { Modo::Abrir { varios: get_b("multiple"), pasta: get_b("directory") } };
    let titulo = if !title.is_empty() { title } else if salvar { tr("Save as").to_string() } else { tr("Open file").to_string() };
    let rotulo = opts.lookup_value("accept_label", None).and_then(|v| v.get::<String>());
    let app = app_name(&app_id);
    if debug() {
        eprintln!("debug portal: {method} de «{app}» ({} filtros)", filtros.len());
    }
    let filtros_resposta = filtros.clone();
    let focused = crate::shell_atual().and_then(|s| s.estado.janelas.borrow().values().find(|j| j.focada).map(|j| j.app_id.clone()));
    let for_mind = asked_by_mind(&app_id, focused.as_deref());
    let pedido = Pedido { modo, titulo, app, rotulo, filtros, filtro, pasta, for_mind };
    // the portal's request object: Close() cancels the chooser
    let janela = seletor::escolher(pedido, move |r| {
        let d = glib::VariantDict::new(None);
        match r {
            Some((paths, f)) => {
                let uris: Vec<String> = paths.iter().map(|p| gio::File::for_path(p).uri().to_string()).collect();
                d.insert_value("uris", &uris.to_variant());
                if let Some(f) = f.and_then(|i| filtros_resposta.get(i)) {
                    d.insert_value("current_filter", &filter_variant(f));
                }
                reply(inv, 0, d);
            }
            None => reply(inv, 1, d),
        }
    });
    if let (Some(j), Ok(info)) = (janela, gio::DBusNodeInfo::for_xml(r#"<node><interface name="org.freedesktop.impl.portal.Request"><method name="Close"/></interface></node>"#)) {
        if let Some(iface) = info.lookup_interface("org.freedesktop.impl.portal.Request") {
            let jw = j.downgrade();
            let id = c.register_object(&handle, &iface).method_call(move |_, _, _, _, _, _, inv| {
                if let Some(j) = jw.upgrade() {
                    j.close();
                }
                inv.return_value(None);
            }).build();
            if let Ok(id) = id {
                let c2 = c.clone();
                let id = std::cell::RefCell::new(Some(id));
                j.connect_destroy(move |_| {
                    if let Some(id) = id.borrow_mut().take() {
                        let _ = c2.unregister_object(id);
                    }
                });
            }
        }
    }
}

/// The portal's request object for one dialog: Close() calls `close` (the dialog then answers "cancelled"); the object
/// goes away with the reply.
fn request_object(c: &gio::DBusConnection, handle: &str, close: impl Fn() + 'static) -> Option<gio::RegistrationId> {
    let info = gio::DBusNodeInfo::for_xml(r#"<node><interface name="org.freedesktop.impl.portal.Request"><method name="Close"/></interface></node>"#).ok()?;
    let iface = info.lookup_interface("org.freedesktop.impl.portal.Request")?;
    c.register_object(handle, &iface).method_call(move |_, _, _, _, _, _, inv| {
        close();
        inv.return_value(None);
    }).build().ok()
}

/// Print, its first half: the app's settings taken as they are (the choices are made in the dialog, which shows the
/// real pages: it opens when the document comes, in `print`), and a token for the second half.
fn prepare_print(params: &glib::Variant, inv: gio::DBusMethodInvocation) {
    let app: String = params.child_value(1).get().unwrap_or_default();
    if debug() {
        eprintln!("debug portal: PreparePrint de «{}»", app_name(&app));
    }
    let d = glib::VariantDict::new(None);
    d.insert_value("settings", &params.child_value(4));
    d.insert_value("page-setup", &params.child_value(5));
    d.insert_value("token", &1u32.to_variant());
    reply(inv, 0, d);
}

/// Print, its second half: the document (a PDF the app made, by its file descriptor) into the system's dialog.
fn print(params: &glib::Variant, inv: gio::DBusMethodInvocation, c: &gio::DBusConnection) {
    use std::io::{Read, Write};
    use std::os::fd::FromRawFd;
    let handle: String = params.child_value(0).get::<glib::variant::ObjectPath>().map(|p| p.as_str().to_string()).unwrap_or_default();
    let app_id: String = params.child_value(1).get().unwrap_or_default();
    let title: String = params.child_value(3).get().unwrap_or_default();
    let idx = params.child_value(4).get::<glib::variant::Handle>().map(|h| h.0).unwrap_or(0);
    let fd = inv.message().unix_fd_list().and_then(|l| l.get(idx).ok());
    let Some(fd) = fd else {
        return reply(inv, 2, glib::VariantDict::new(None));
    };
    let mut src = unsafe { std::fs::File::from_raw_fd(fd) };
    let mut bytes = Vec::new();
    let _ = src.read_to_end(&mut bytes);
    let dir = glib::user_runtime_dir().join("kalango-imprimir");
    let _ = std::fs::create_dir_all(&dir);
    let pdf = dir.join(format!("{}-{}.pdf", std::process::id(), glib::monotonic_time()));
    if std::fs::File::create(&pdf).and_then(|mut f| f.write_all(&bytes)).is_err() {
        return reply(inv, 2, glib::VariantDict::new(None));
    }
    if debug() {
        eprintln!("debug portal: Print de «{}» ({} bytes)", app_name(&app_id), bytes.len());
    }
    let title = if title.is_empty() { tr("Document").to_string() } else { title };
    let reg = std::rc::Rc::new(std::cell::RefCell::new(None::<gio::RegistrationId>));
    let (c2, reg2, pdf2) = (c.clone(), reg.clone(), pdf.clone());
    crate::print_dialog::ask(pdf, title, app_name(&app_id), move |o| {
        if let Some(r) = reg2.borrow_mut().take() {
            let _ = c2.unregister_object(r);
        }
        let _ = std::fs::remove_file(&pdf2);
        if let (crate::print_dialog::Outcome::Saved(f), true) = (&o, debug()) {
            eprintln!("debug portal: Print salvo em «{}»", f.display());
        }
        reply(inv, if matches!(o, crate::print_dialog::Outcome::Cancelled) { 1 } else { 0 }, glib::VariantDict::new(None));
    });
    *reg.borrow_mut() = request_object(c, &handle, || {});
}

/// Access: a permission request (camera, microphone, speakers, location) in the system's dialog.
fn access(params: &glib::Variant, inv: gio::DBusMethodInvocation, c: &gio::DBusConnection) {
    use crate::access_dialog::{self, Choice, Request, Sensor};
    let handle: String = params.child_value(0).get::<glib::variant::ObjectPath>().map(|p| p.as_str().to_string()).unwrap_or_default();
    let app_id: String = params.child_value(1).get().unwrap_or_default();
    let title: String = params.child_value(3).get().unwrap_or_default();
    let subtitle: String = params.child_value(4).get().unwrap_or_default();
    let body: String = params.child_value(5).get().unwrap_or_default();
    let opts = glib::VariantDict::new(Some(&params.child_value(6)));
    let icon = opts.lookup_value("icon", None).and_then(|v| v.get::<String>()).unwrap_or_default();
    let sensor = Sensor::from_icon(&icon);
    let app = app_name(&app_id);
    if debug() {
        eprintln!("debug portal: AccessDialog de «{app}» ({icon})");
    }
    // the dialog has its own words for the sensors it knows; for anything else, the portal's
    let reason = if sensor.is_some() { String::new() } else { [subtitle, body].iter().filter(|t| !t.is_empty()).cloned().collect::<Vec<_>>().join(" ") };
    let reg = std::rc::Rc::new(std::cell::RefCell::new(request_object(c, &handle, access_dialog::withdraw)));
    let (c2, reg2, id2) = (c.clone(), reg.clone(), app_id.clone());
    access_dialog::ask(Request { app, app_id, sensor, title, reason }, move |choice| {
        if let Some(r) = reg2.borrow_mut().take() {
            let _ = c2.unregister_object(r);
        }
        if let (Choice::Once, Some(s)) = (choice, sensor) {
            access_dialog::take_back_when_closed(id2, s);
        }
        reply(inv, if choice == Choice::Deny { 1 } else { 0 }, glib::VariantDict::new(None));
    });
}

/// The asking app's icon: its desktop file's (without an id, the app of the window in focus, as `app_name`).
fn app_icon(app_id: &str) -> Option<gio::Icon> {
    let id = if app_id.is_empty() {
        let s = crate::shell_atual()?;
        let j = s.estado.janelas.borrow().values().find(|j| j.focada).cloned()?;
        j.app_id
    } else {
        app_id.to_string()
    };
    gio::DesktopAppInfo::new(&format!("{id}.desktop")).and_then(|a| a.icon())
}

/// A token for the app that opens the file (xdg-activation), so its window may take the focus when it shows.
fn activation_token(id: &str) -> Option<String> {
    let info = gio::DesktopAppInfo::new(&format!("{id}.desktop"))?;
    let ctx = gtk::gdk::Display::default()?.app_launch_context();
    ctx.startup_notify_id(Some(&info), &[]).map(|t| t.to_string()).filter(|t| !t.is_empty())
}

/// AppChooser: which app opens a file (OpenURI asks when the type has more than one), in the system's "Abrir com"
/// (app_chooser.rs). The answer is the app's desktop id; "Lembrar" is written before the answer goes, so the
/// frontend's own count (it adds one to the same app) finds it there.
fn choose_application(params: &glib::Variant, inv: gio::DBusMethodInvocation, c: &gio::DBusConnection) {
    use crate::app_chooser::{self, Answer, Request};
    let handle: String = params.child_value(0).get::<glib::variant::ObjectPath>().map(|p| p.as_str().to_string()).unwrap_or_default();
    let app_id: String = params.child_value(1).get().unwrap_or_default();
    let choices: Vec<String> = params.child_value(3).get().unwrap_or_default();
    let opts = glib::VariantDict::new(Some(&params.child_value(4)));
    let get_s = |k: &str| opts.lookup_value(k, None).and_then(|v| v.get::<String>()).filter(|s| !s.is_empty());
    let uri = get_s("uri");
    let file_name = get_s("filename")
        .or_else(|| uri.as_deref().and_then(|u| gio::File::for_uri(u).basename()).map(|b| b.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let content_type = get_s("content_type").unwrap_or_default();
    let req = Request {
        app_id: app_id.clone(),
        app: app_name(&app_id),
        app_icon: app_icon(&app_id),
        choices,
        last_choice: get_s("last_choice"),
        content_type: content_type.clone(),
        file_name,
        uri,
    };
    if debug() {
        eprintln!("debug portal: ChooseApplication de «{}» ({content_type}, {} escolhas)", req.app, req.choices.len());
    }
    let h = handle.clone();
    let reg = std::rc::Rc::new(RefCell::new(request_object(c, &handle, move || app_chooser::withdraw(&h))));
    let (c2, reg2) = (c.clone(), reg.clone());
    app_chooser::ask(&handle, req, move |answer| {
        if let Some(r) = reg2.borrow_mut().take() {
            let _ = c2.unregister_object(r);
        }
        match answer {
            Answer::Open { id, remember } => {
                let d = chosen(&id, activation_token(&id));
                if remember {
                    app_chooser::remember(&c2, &app_id, &content_type, &id, move || reply(inv, 0, d));
                } else {
                    reply(inv, 0, d);
                }
            }
            Answer::Cancel => reply(inv, 1, glib::VariantDict::new(None)),
        }
    });
}

/// UpdateChoices: the frontend's list of apps changed while the chooser is open.
fn update_choices(params: &glib::Variant, inv: gio::DBusMethodInvocation) {
    let handle: String = params.child_value(0).get::<glib::variant::ObjectPath>().map(|p| p.as_str().to_string()).unwrap_or_default();
    let choices: Vec<String> = params.child_value(1).get().unwrap_or_default();
    if debug() {
        eprintln!("debug portal: UpdateChoices ({} escolhas)", choices.len());
    }
    crate::app_chooser::update(&handle, &choices);
    inv.return_value(None);
}

/// ScreenCast: the app's session, what it accepts, and the system's chooser at Start.
fn screencast(method: &str, params: &glib::Variant, inv: gio::DBusMethodInvocation, c: &gio::DBusConnection) {
    use crate::screen_share;
    let path = |i: usize| params.child_value(i).get::<glib::variant::ObjectPath>().map(|p| p.as_str().to_string()).unwrap_or_default();
    let (handle, session) = (path(0), path(1));
    let app_id: String = params.child_value(2).get().unwrap_or_default();
    match method {
        "CreateSession" => {
            screen_share::create_session(c, &session, &app_name(&app_id));
            reply(inv, 0, glib::VariantDict::new(None));
        }
        "SelectSources" => {
            let opts = glib::VariantDict::new(Some(&params.child_value(3)));
            let types = opts.lookup_value("types", None).and_then(|v| v.get::<u32>()).unwrap_or(screen_share::SOURCE_MONITOR);
            let cursor = opts.lookup_value("cursor_mode", None).and_then(|v| v.get::<u32>()).unwrap_or(1);
            screen_share::select_sources(&session, types, cursor);
            reply(inv, 0, glib::VariantDict::new(None));
        }
        _ => {
            if debug() {
                eprintln!("debug portal: ScreenCast.Start de «{}»", app_name(&app_id));
            }
            let reg = std::rc::Rc::new(std::cell::RefCell::new(request_object(c, &handle, screen_share::withdraw)));
            let (c2, reg2) = (c.clone(), reg.clone());
            screen_share::start(c, &session, &app_id, move |response, results| {
                if let Some(r) = reg2.borrow_mut().take() {
                    let _ = c2.unregister_object(r);
                }
                inv.return_value(Some(&glib::Variant::tuple_from_iter([response.to_variant(), results])));
            });
        }
    }
}

/// The session's portal environment: xdg-desktop-portal reads the desktop's name (and, in a session run from the
/// repository, where KalangoOS's portal files are) from the bus's activation environment.
fn activation_environment(c: &gio::DBusConnection) {
    let mut env: Vec<(String, String)> = vec![("XDG_CURRENT_DESKTOP".into(), "KalangoOS".into())];
    for k in ["XDG_DESKTOP_PORTAL_DIR", "XDG_CONFIG_DIRS", "GDK_DEBUG", "GTK_USE_PORTAL"] {
        if let Ok(v) = std::env::var(k) {
            env.push((k.into(), v));
        }
    }
    // a session run from the repository: KalangoOS's portal files are in its sessao/dist (among the data dirs), not
    // in /usr — xdg-desktop-portal is told where
    if std::env::var_os("XDG_DESKTOP_PORTAL_DIR").is_none() {
        let dados = std::env::var("XDG_DATA_DIRS").unwrap_or_default();
        if let Some(d) = dados.split(':').map(std::path::Path::new).find(|d| !d.starts_with("/usr") && d.join("xdg-desktop-portal/portals/kalango.portal").is_file()) {
            env.push(("XDG_DESKTOP_PORTAL_DIR".into(), d.join("xdg-desktop-portal/portals").display().to_string()));
            if let Some(etc) = d.parent().map(|x| x.join("etc/xdg")).filter(|x| x.is_dir()) {
                let resto = std::env::var("XDG_CONFIG_DIRS").unwrap_or_else(|_| "/etc/xdg".into());
                env.retain(|(k, _)| k != "XDG_CONFIG_DIRS");
                env.push(("XDG_CONFIG_DIRS".into(), format!("{}:{resto}", etc.display())));
            }
        }
    }
    let map: std::collections::HashMap<String, String> = env.into_iter().collect();
    c.call(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", "org.freedesktop.DBus", "UpdateActivationEnvironment", Some(&(map,).to_variant()),
        None, gio::DBusCallFlags::NONE, 3000, gio::Cancellable::NONE, |_| {});
}

// ------------------------------------------------------------------------------------------------------ Settings

/// The appearance apps follow (GTK 4 and libadwaita ask the portal): dark or light as the shell is now, its accent,
/// normal contrast. So the apps follow KalangoOS's theme, also when it changes, without writing GNOME's settings.
fn appearance() -> Vec<(&'static str, glib::Variant)> {
    let t = crate::tema::atual();
    let hex = crate::tema::DESTAQUES.iter().find(|(id, _, _)| *id == t.destaque).map(|(_, h, _)| *h).unwrap_or(crate::tema::ACENTO);
    let (r, g, b) = crate::tema::rgb(&crate::tema::cor(hex));
    vec![
        // 1: prefer dark, 2: prefer light
        ("color-scheme", (if crate::tema::e_claro() { 2u32 } else { 1u32 }).to_variant()),
        ("accent-color", (r, g, b).to_variant()),
        ("contrast", 0u32.to_variant()),
    ]
}

const APPEARANCE: &str = "org.freedesktop.appearance";
const INTERFACE: &str = "org.gnome.desktop.interface";

/// What GTK 4 reads of GNOME's interface settings (through the portal, on Wayland): KalangoOS's — not the theme, icons,
/// cursor and font of whatever system the session runs on.
fn interface() -> Vec<(&'static str, glib::Variant)> {
    let claro = crate::tema::e_claro();
    let cursor = std::env::var("XCURSOR_THEME").ok().filter(|c| !c.is_empty()).unwrap_or_else(|| "Adwaita".into());
    let tamanho = std::env::var("XCURSOR_SIZE").ok().and_then(|s| s.parse::<i32>().ok()).unwrap_or(24);
    vec![
        ("gtk-theme", (if claro { "Adwaita" } else { "Adwaita-dark" }).to_variant()),
        ("icon-theme", "Adwaita".to_variant()),
        ("cursor-theme", cursor.to_variant()),
        ("cursor-size", tamanho.to_variant()),
        ("font-name", format!("{} 11", crate::tema::fonte_ui()).to_variant()),
        ("color-scheme", (if claro { "prefer-light" } else { "prefer-dark" }).to_variant()),
    ]
}

fn namespace(ns: &str) -> Option<Vec<(&'static str, glib::Variant)>> {
    match ns {
        APPEARANCE => Some(appearance()),
        INTERFACE => Some(interface()),
        _ => None,
    }
}

/// Whether a ReadAll pattern ("org.freedesktop.appearance", "org.freedesktop.*", or none at all) covers the namespace.
fn covers(patterns: &[String], ns: &str) -> bool {
    patterns.is_empty() || patterns.iter().any(|p| p.is_empty() || p == ns || p.strip_suffix('*').is_some_and(|pre| ns.starts_with(pre)))
}

/// What a namespace holds now (or in the copy made before GTK started).
type Namespaces<'a> = &'a dyn Fn(&str) -> Option<Vec<(&'static str, glib::Variant)>>;

/// The answer to ReadAll (`(a{sa{sv}})`): the namespaces the patterns cover, as `read` gives them.
fn read_all(patterns: &[String], read: Namespaces) -> glib::Variant {
    let mut all: HashMap<String, HashMap<String, glib::Variant>> = HashMap::new();
    for ns in [APPEARANCE, INTERFACE] {
        if covers(patterns, ns) {
            all.insert(ns.into(), read(ns).unwrap_or_default().into_iter().map(|(k, v)| (k.to_string(), v)).collect());
        }
    }
    (all,).to_variant()
}

/// The answer to Read (`(v)`), or none when there is no such setting.
fn read_one(ns: &str, key: &str, read: Namespaces) -> Option<glib::Variant> {
    read(ns).unwrap_or_default().into_iter().find(|(k, _)| *k == key).map(|(_, v)| (v,).to_variant())
}

fn settings_from(method: &str, params: &glib::Variant, inv: gio::DBusMethodInvocation, read: Namespaces) {
    match method {
        "ReadAll" => {
            let patterns: Vec<String> = params.child_value(0).get().unwrap_or_default();
            inv.return_value(Some(&read_all(&patterns, read)));
        }
        _ => {
            let (ns, key): (String, String) = params.get().unwrap_or_default();
            match read_one(&ns, &key, read) {
                Some(v) => inv.return_value(Some(&v)),
                None => inv.return_dbus_error("org.freedesktop.portal.Error.NotFound", "no such setting"),
            }
        }
    }
}

fn settings(method: &str, params: &glib::Variant, inv: gio::DBusMethodInvocation) {
    settings_from(method, params, inv, &namespace)
}

thread_local! {
    static CONEXAO: RefCell<Option<gio::DBusConnection>> = const { RefCell::new(None) };
    /// what the apps were last told (only what changes goes out)
    static DITO: RefCell<Vec<(String, String)>> = const { RefCell::new(Vec::new()) };
}

/// The theme changed: the apps are told (SettingChanged) what changed of the appearance.
fn appearance_changed() {
    let Some(c) = CONEXAO.with(|c| c.borrow().clone()) else { return };
    for (ns, k, v) in appearance().into_iter().map(|(k, v)| (APPEARANCE, k, v)).chain(interface().into_iter().map(|(k, v)| (INTERFACE, k, v))) {
        let k_full = format!("{ns} {k}");
        let texto = v.print(false).to_string();
        let mudou = DITO.with(|d| {
            let mut d = d.borrow_mut();
            match d.iter_mut().find(|(x, _)| *x == k_full) {
                Some(e) if e.1 == texto => false,
                Some(e) => {
                    e.1 = texto.clone();
                    true
                }
                None => {
                    d.push((k_full.clone(), texto.clone()));
                    true
                }
            }
        });
        if mudou {
            let _ = c.emit_signal(None, PATH, "org.freedesktop.impl.portal.Settings", "SettingChanged", Some(&(ns, k, v).to_variant()));
            if debug() {
                eprintln!("debug portal: {} {k} = {texto}", if ns == APPEARANCE { "aparência" } else { "interface" });
            }
        }
    }
}

const INTERFACES: [&str; 6] = [
    "org.freedesktop.impl.portal.FileChooser",
    "org.freedesktop.impl.portal.Access",
    "org.freedesktop.impl.portal.ScreenCast",
    "org.freedesktop.impl.portal.Settings",
    "org.freedesktop.impl.portal.Print",
    "org.freedesktop.impl.portal.AppChooser",
];

/// The interfaces' properties (the same before and after GTK starts: xdg-desktop-portal reads them when it starts).
fn property(iface: &str, prop: &str) -> glib::Variant {
    match (iface, prop) {
        // a monitor or a window (no region: niri records outputs and windows); the cursor hidden or in the picture
        (_, "AvailableSourceTypes") => 3u32.to_variant(),
        (_, "AvailableCursorModes") => 3u32.to_variant(),
        ("org.freedesktop.impl.portal.ScreenCast", "version") => 5u32.to_variant(),
        _ => 1u32.to_variant(),
    }
}

/// The settings as the theme is at start, for the backend that answers before GTK starts.
fn snapshot() -> Vec<(&'static str, Vec<(&'static str, glib::Variant)>)> {
    vec![(APPEARANCE, appearance()), (INTERFACE, interface())]
}

/// Owns the backend's name before GTK starts, on a connection and a thread of its own, until [`start`] takes it over.
///
/// Why: the shell's own GTK asks the portal for its settings while it starts, and waits for the answer; the portal,
/// started by that question, asks for this backend first (the D-Bus activation file points to kalango-shell.service)
/// and waits for its name. With the name only owned after GTK started, each waited for the other until both gave up,
/// 25 s at every login, and the apps of that moment went without KalangoOS's settings. So the name comes first, here:
/// every interface with the same properties, the settings as the theme is now (the theme is read before this), and a
/// call of another kind (a file chooser asked for in that second) is kept and passed on to the shell once it owns
/// the name.
pub fn start_early() {
    let settings = snapshot();
    // (known before the thread starts: a shell's backend that gives up at once still reaches it, and what it asks waits
    // in the context until the early backend runs its loop)
    let ctx = glib::MainContext::new();
    if let Ok(mut e) = EARLY.lock() {
        *e = Some(ctx.clone());
    }
    let _ = std::thread::Builder::new().name("portal-early".into()).spawn(move || {
        let Ok(address) = gio::dbus_address_get_for_bus_sync(gio::BusType::Session, gio::Cancellable::NONE) else { return };
        let _ = ctx.with_thread_default(|| early(&ctx, settings, &address));
    });
}

/// The early backend's thread, while it waits for [`start`] (which tells it when the shell's own backend failed).
static EARLY: std::sync::Mutex<Option<glib::MainContext>> = std::sync::Mutex::new(None);

thread_local! {
    /// In the early backend's thread: what it does when the shell's own backend cannot start.
    static EARLY_GIVE_UP: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
}

/// Tells the early backend running on `ctx` that the shell's own backend did not start: the calls it kept get an error
/// now, and the ones after it too, instead of waiting for a hand-over that will not come (the settings stay answered).
fn early_give_up_on(ctx: &glib::MainContext) {
    ctx.invoke(|| EARLY_GIVE_UP.with(|g| g.borrow().as_ref().map_or((), |f| f())));
}

/// [`early_give_up_on`] the early backend of this process, when there is one.
fn early_give_up() {
    if let Some(ctx) = EARLY.lock().ok().and_then(|mut e| e.take()) {
        early_give_up_on(&ctx);
    }
}

/// A call kept until the shell owns the name: interface, method, parameters, the call.
type Kept = (String, String, glib::Variant, gio::DBusMethodInvocation);

/// The backend before GTK, on the bus at `address`, until the name is taken over (returns then, once every kept call
/// had its answer).
fn early(ctx: &glib::MainContext, settings: Vec<(&'static str, Vec<(&'static str, glib::Variant)>)>, address: &str) {
    use std::rc::Rc;
    let flags = gio::DBusConnectionFlags::AUTHENTICATION_CLIENT | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION;
    let Ok(c) = gio::DBusConnection::for_address_sync(address, flags, None::<&gio::DBusAuthObserver>, gio::Cancellable::NONE) else { return };
    // xdg-desktop-portal reads the desktop's name from the activation environment when it starts: before GTK starts it
    activation_environment(&c);
    let info = gio::DBusNodeInfo::for_xml(XML).expect("portal XML");
    let main_loop = glib::MainLoop::new(Some(ctx), false);
    let kept: Rc<RefCell<Vec<Kept>>> = Rc::default();
    let handed_over: Rc<std::cell::Cell<bool>> = Rc::default();
    let gave_up: Rc<std::cell::Cell<bool>> = Rc::default();
    let refuse = |method: &str, inv: gio::DBusMethodInvocation| {
        inv.return_dbus_error("org.freedesktop.DBus.Error.Failed", &format!("{method}: the KalangoOS portal backend did not start"))
    };
    {
        let (kept, gave_up) = (kept.clone(), gave_up.clone());
        EARLY_GIVE_UP.with(|g| {
            *g.borrow_mut() = Some(Box::new(move || {
                gave_up.set(true);
                for (_, method, _, inv) in kept.take() {
                    refuse(&method, inv);
                }
            }))
        });
    }
    let pending: Rc<std::cell::Cell<usize>> = Rc::default();
    // the hand-over's grace is over: nothing reaches this connection any more, and the loop may end
    let grace_over: Rc<std::cell::Cell<bool>> = Rc::default();
    let settings = Rc::new(settings);
    // a kept call goes to the name, which is the shell's now; the loop ends when every answer came back
    let pass_on = {
        let (c, main_loop, pending, grace_over) = (c.clone(), main_loop.clone(), pending.clone(), grace_over.clone());
        Rc::new(move |(iface, method, params, inv): Kept| {
            pending.set(pending.get() + 1);
            let (main_loop, pending, grace_over) = (main_loop.clone(), pending.clone(), grace_over.clone());
            // with the call's file descriptors (a Print's document), which the parameters only point at
            let fds = inv.message().unix_fd_list();
            let (flags, wait, none) = (gio::DBusCallFlags::NONE, i32::MAX, gio::Cancellable::NONE);
            c.call_with_unix_fd_list(Some(NAME), PATH, &iface, &method, Some(&params), None, flags, wait, fds.as_ref(), none, move |r| {
                match r {
                    Ok((v, fds)) => inv.return_value_with_unix_fd_list(Some(&v), fds.as_ref()),
                    Err(e) => inv.return_gerror(e),
                }
                pending.set(pending.get() - 1);
                if pending.get() == 0 && grace_over.get() {
                    main_loop.quit();
                }
            });
        })
    };
    let mut ids = Vec::new();
    for name in INTERFACES {
        let iface = info.lookup_interface(name).expect("portal interface");
        let (settings, kept, handed_over, pass_on, gave_up) = (settings.clone(), kept.clone(), handed_over.clone(), pass_on.clone(), gave_up.clone());
        let r = c
            .register_object(PATH, &iface)
            .method_call(move |_, _, _, iface, method, params, inv| match method {
                "ReadAll" | "Read" => {
                    let read = |ns: &str| settings.iter().find(|(n, _)| *n == ns).map(|(_, v)| v.clone());
                    settings_from(method, &params, inv, &read)
                }
                _ if gave_up.get() => refuse(method, inv),
                _ => {
                    let call = (iface.unwrap_or_default().to_string(), method.to_string(), params, inv);
                    if handed_over.get() {
                        pass_on(call)
                    } else {
                        kept.borrow_mut().push(call)
                    }
                }
            })
            .property(|_, _, _, iface, prop| property(iface, prop))
            .build();
        match r {
            Ok(id) => ids.push(id),
            Err(e) => {
                eprintln!("kalango-shell: portal: {e}");
                return;
            }
        }
    }
    let ids = Rc::new(RefCell::new(ids));
    // lost: the shell took the name over (the bus's NameLost, asked for directly: gio's name-owning helper calls back
    // with no connection when the bus goes away, which its Rust binding cannot take; the images that released the name
    // left GLib's "Unexpected reply ... when releasing name" in the journal at each login, which testar-iso.py looks
    // for). The kept calls go to the shell; the objects
    // stay up for HAND_OVER_GRACE, passing on what still comes here (xdg-desktop-portal sends to this connection's own
    // name until it has seen the owner change), and only then go
    let lost = {
        let (c, ctx, main_loop, pending) = (c.clone(), ctx.clone(), main_loop.clone(), pending.clone());
        move |_: &gio::DBusConnection, _: &str, _: &str, _: &str, _: &str, _: &glib::Variant| {
            if handed_over.replace(true) {
                return;
            }
            for call in kept.take() {
                pass_on(call);
            }
            let (c, ids, main_loop, pending, grace_over) = (c.clone(), ids.clone(), main_loop.clone(), pending.clone(), grace_over.clone());
            ctx.spawn_local(async move {
                glib::timeout_future(HAND_OVER_GRACE).await;
                for id in ids.take() {
                    let _ = c.unregister_object(id);
                }
                grace_over.set(true);
                if pending.get() == 0 {
                    main_loop.quit();
                }
            });
        }
    };
    let _lost =
        c.signal_subscribe(Some(BUS), Some(BUS), Some("NameLost"), Some("/org/freedesktop/DBus"), Some(NAME), gio::DBusSignalFlags::NONE, lost);
    // DBUS_NAME_FLAG_ALLOW_REPLACEMENT | DBUS_NAME_FLAG_DO_NOT_QUEUE; 1: this connection owns it now
    let owned = c
        .call_sync(
            Some(BUS),
            "/org/freedesktop/DBus",
            BUS,
            "RequestName",
            Some(&(NAME, 0x1u32 | 0x4u32).to_variant()),
            Some(glib::VariantTy::new("(u)").expect("(u)")),
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .ok()
        .and_then(|v| v.child_value(0).get::<u32>());
    if owned == Some(1) {
        main_loop.run();
    }
    // closing lets go of whatever the connection still holds (the name, once the shell has not taken it)
    let _ = c.close_sync(gio::Cancellable::NONE);
}

/// The bus itself, as a name and as an interface.
const BUS: &str = "org.freedesktop.DBus";

/// How long the early backend keeps passing on, after the hand-over, the calls that still reach it.
const HAND_OVER_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// Owns the backend's name and serves the FileChooser and Access. When it cannot, the early backend is told
/// ([`early_give_up`]): the calls it keeps for the shell get an error instead of waiting for ever.
pub fn start() {
    let Ok(c) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
        early_give_up();
        return;
    };
    activation_environment(&c);
    let info = gio::DBusNodeInfo::for_xml(XML).expect("portal XML");
    for name in INTERFACES {
        let iface = info.lookup_interface(name).expect("portal interface");
        let c2 = c.clone();
        let r = c
            .register_object(PATH, &iface)
            .method_call(move |_, _, _, _, method, params, inv| match method {
                "OpenFile" | "SaveFile" | "SaveFiles" => choose(method, &params, inv, &c2),
                "AccessDialog" => access(&params, inv, &c2),
                "CreateSession" | "SelectSources" | "Start" => screencast(method, &params, inv, &c2),
                "ReadAll" | "Read" => settings(method, &params, inv),
                "PreparePrint" => prepare_print(&params, inv),
                "Print" => print(&params, inv, &c2),
                "ChooseApplication" => choose_application(&params, inv, &c2),
                "UpdateChoices" => update_choices(&params, inv),
                _ => inv.return_dbus_error("org.freedesktop.DBus.Error.UnknownMethod", method),
            })
            .property(|_, _, _, iface, prop| property(iface, prop))
            .build();
        if let Err(e) = r {
            eprintln!("kalango-shell: portal: {e}");
            early_give_up();
            return;
        }
    }
    // the id has no Drop: the name stays owned until bus_unown_name, which never comes (the shell's whole life)
    gio::bus_own_name_on_connection(&c, NAME, gio::BusNameOwnerFlags::REPLACE | gio::BusNameOwnerFlags::ALLOW_REPLACEMENT,
        |_, _| {
            if debug() {
                eprintln!("debug portal: seletor de arquivos ativo");
            }
        },
        |_, _| {
            eprintln!("kalango-shell: portal: outro programa tem {NAME}");
            // (the calls the early backend kept would wait for a hand-over that will not come)
            early_give_up();
        },
    );
    CONEXAO.with(|x| *x.borrow_mut() = Some(c));
    appearance_changed();
    crate::tema::ao_mudar(appearance_changed);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A chooser Kalango Mind asked for carries its mark (app id and title), by the portal's id or, without one, by the
    /// Mind in focus; any other app's does not.
    #[test]
    fn a_chooser_for_the_mind_carries_its_mark() {
        for (id, focused, mind) in [
            ("os.kalango.Mind", None, true),
            ("os.kalango.Mind", Some("os.kalango.Editor"), true),
            ("", Some("os.kalango.Mind"), true),
            ("", Some("os.kalango.Editor"), false),
            ("", None, false),
            ("os.kalango.Editor", Some("os.kalango.Mind"), false),
            ("os.kalango.Mindful", None, false),
        ] {
            assert_eq!(asked_by_mind(id, focused), mind, "{id:?} {focused:?}");
        }
        let pedido = |for_mind| seletor::Pedido {
            modo: seletor::Modo::Salvar { nome: "kalango-mind.json".into() },
            titulo: "Save the JSON export".into(),
            app: "Kalango Mind".into(),
            rotulo: None,
            filtros: Vec::new(),
            filtro: None,
            pasta: None,
            for_mind,
        };
        assert_eq!(seletor::window_title(&pedido(true)), "Save the JSON export — Kalango Mind");
        assert_eq!(seletor::window_title(&pedido(false)), "Save the JSON export");
        assert_eq!(seletor::MIND_PICKER_APP_ID, "os.kalango.Seletor.Mind");
    }

    /// A dbus-daemon of the test's own, ended when the test ends, a failed assertion included.
    struct Bus(std::process::Child);

    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// A bus of the test's own (a dbus-daemon of its own, never the person's): the process and its address.
    fn private_bus() -> Option<(Bus, String)> {
        use std::io::BufRead;
        let mut daemon = ["/usr/bin/dbus-daemon", "dbus-daemon"].into_iter().find_map(|d| {
            std::process::Command::new(d)
                .args(["--session", "--nofork", "--nopidfile", "--print-address=1"])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn()
                .ok()
        })?;
        let mut address = String::new();
        let out = daemon.stdout.take();
        let daemon = Bus(daemon);
        std::io::BufReader::new(out?).read_line(&mut address).ok()?;
        Some((daemon, address.trim().to_owned()))
    }

    /// Without a dbus-daemon the bus tests prove nothing: on the CI (`CI` set) that fails, elsewhere it is said.
    fn no_bus(what: &str) {
        assert!(std::env::var_os("CI").is_none(), "no dbus-daemon on the CI: {what} is not checked");
        eprintln!("(no dbus-daemon here: {what} is not checked)");
    }

    fn connect(address: &str) -> gio::DBusConnection {
        let flags = gio::DBusConnectionFlags::AUTHENTICATION_CLIENT | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION;
        gio::DBusConnection::for_address_sync(address, flags, None::<&gio::DBusAuthObserver>, gio::Cancellable::NONE).unwrap()
    }

    fn name_owner(c: &gio::DBusConnection) -> Option<String> {
        c.call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "GetNameOwner",
            Some(&(NAME,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            2000,
            gio::Cancellable::NONE,
        )
        .ok()
        .and_then(|v| v.child_value(0).get::<String>())
    }

    /// A file chooser asked of the backend, in a thread of its own (the answer, or the error, comes back by joining).
    fn ask_open_file(asker: &gio::DBusConnection) -> std::thread::JoinHandle<Result<glib::Variant, glib::Error>> {
        ask_open_file_of(asker, NAME)
    }

    /// A Print asked of the backend with its document's descriptor (a file of the test's own), in a thread of its own.
    fn ask_print(asker: &gio::DBusConnection) -> std::thread::JoinHandle<Result<glib::Variant, glib::Error>> {
        let print =
            glib::Variant::parse(None, "(objectpath '/org/freedesktop/portal/desktop/request/1_9/p', 'app', '', 'Imprimir', handle 0, @a{sv} {})")
                .unwrap();
        let asker = asker.clone();
        std::thread::spawn(move || {
            let document = tempfile::tempfile().unwrap();
            let fds = gio::UnixFDList::new();
            fds.append(document).unwrap();
            asker
                .call_with_unix_fd_list_sync(
                    Some(NAME),
                    PATH,
                    "org.freedesktop.impl.portal.Print",
                    "Print",
                    Some(&print),
                    None,
                    gio::DBusCallFlags::NONE,
                    20_000,
                    Some(&fds),
                    gio::Cancellable::NONE,
                )
                .map(|(v, _)| v)
        })
    }

    /// The same, sent to `to`: the backend's name, or a connection's own name.
    fn ask_open_file_of(asker: &gio::DBusConnection, to: &str) -> std::thread::JoinHandle<Result<glib::Variant, glib::Error>> {
        let open = glib::Variant::parse(None, "(objectpath '/org/freedesktop/portal/desktop/request/1_9/t', 'app', '', 'Abrir', @a{sv} {})").unwrap();
        let (asker, to) = (asker.clone(), to.to_owned());
        std::thread::spawn(move || {
            asker.call_sync(
                Some(&to),
                PATH,
                "org.freedesktop.impl.portal.FileChooser",
                "OpenFile",
                Some(&open),
                None,
                gio::DBusCallFlags::NONE,
                20_000,
                gio::Cancellable::NONE,
            )
        })
    }

    /// When the shell's own backend cannot start, the early one answers what it kept, and what comes after, with an
    /// error at once (nobody waits for a hand-over that will not come), and goes on answering the settings.
    #[test]
    fn the_backend_before_gtk_refuses_its_kept_calls_when_the_shells_own_cannot_start() {
        let Some((_daemon, address)) = private_bus() else {
            return no_bus("the early backend's give-up");
        };
        let settings = snapshot();
        let early_bus = address.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let ctx = glib::MainContext::new();
            let _ = tx.send(ctx.clone());
            let _ = ctx.with_thread_default(|| early(&ctx, settings, &early_bus));
        });
        let ctx = rx.recv().unwrap();
        let asker = connect(&address);
        let started = std::time::Instant::now();
        while name_owner(&asker).is_none() && started.elapsed() < std::time::Duration::from_secs(10) {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(name_owner(&asker).is_some(), "the early backend owns the name");
        let kept = ask_open_file(&asker);
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!kept.is_finished(), "the early backend answered a file chooser itself");
        early_give_up_on(&ctx);
        let err = kept.join().unwrap().expect_err("the kept call gets an error");
        assert!(err.to_string().contains("did not start"), "{err}");
        let after = ask_open_file(&asker).join().unwrap().expect_err("a call after it too");
        assert!(after.to_string().contains("did not start"), "{after}");
        let scheme = asker
            .call_sync(
                Some(NAME),
                PATH,
                "org.freedesktop.impl.portal.Settings",
                "Read",
                Some(&(APPEARANCE, "color-scheme").to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                2000,
                gio::Cancellable::NONE,
            )
            .expect("the settings, still answered");
        assert_eq!(Some(scheme), read_one(APPEARANCE, "color-scheme", &namespace));
    }

    #[test]
    fn the_backend_before_gtk_answers_the_settings_as_the_shell_does() {
        type All = HashMap<String, HashMap<String, glib::Variant>>;
        // (the theme as this thread has it, the default: the person's own is never read by a test)
        let snap = snapshot();
        let early = |ns: &str| snap.iter().find(|(n, _)| *n == ns).map(|(_, v)| v.clone());
        let all = |v: glib::Variant| v.child_value(0).get::<All>().expect("a{sa{sv}}");
        // the same namespaces and values as the shell's own answer, in the same shape
        assert_eq!(read_all(&[], &early).type_().as_str(), "(a{sa{sv}})");
        assert_eq!(all(read_all(&[], &early)), all(read_all(&[], &namespace)));
        assert_eq!(all(read_all(&[], &early)).len(), 2);
        let only = all(read_all(&["org.freedesktop.*".into()], &early));
        assert!(only.contains_key(APPEARANCE) && !only.contains_key(INTERFACE));
        let scheme = read_one(APPEARANCE, "color-scheme", &early).expect("color-scheme");
        assert_eq!(scheme.type_().as_str(), "(v)");
        assert_eq!(Some(scheme), read_one(APPEARANCE, "color-scheme", &namespace));
        assert!(read_one(APPEARANCE, "no-such-key", &early).is_none());
        assert!(read_one("org.example.none", "color-scheme", &early).is_none());
        // the properties xdg-desktop-portal reads when it starts
        assert_eq!(property("org.freedesktop.impl.portal.ScreenCast", "version").get::<u32>(), Some(5));
        assert_eq!(property("org.freedesktop.impl.portal.ScreenCast", "AvailableSourceTypes").get::<u32>(), Some(3));
        assert_eq!(property("org.freedesktop.impl.portal.FileChooser", "version").get::<u32>(), Some(1));
        // every interface of the XML is served by both backends
        let info = gio::DBusNodeInfo::for_xml(XML).expect("portal XML");
        for i in INTERFACES {
            assert!(info.lookup_interface(i).is_some(), "{i}");
        }
    }

    /// On a bus of the test's own (a dbus-daemon of its own, never the person's): the backend before GTK owns the name,
    /// answers the settings and the properties at once, keeps a file chooser asked for before the shell is up, and
    /// when the shell takes the name over (as `start` does: REPLACE) the kept call goes to the shell, its answer comes
    /// back to whoever asked; a call still sent to the early backend's own name right after (as xdg-desktop-portal
    /// does until it sees the owner change) goes to the shell too; and the early backend ends after its grace.
    #[test]
    fn the_backend_before_gtk_hands_its_name_and_its_kept_calls_to_the_shell() {
        let Some((_daemon, address)) = private_bus() else {
            return no_bus("the hand-over");
        };
        // (taken here, as start_early takes it on the main thread)
        let settings = snapshot();
        let early_bus = address.clone();
        let backend = std::thread::spawn(move || {
            let ctx = glib::MainContext::new();
            ctx.with_thread_default(|| early(&ctx, settings, &early_bus)).unwrap();
        });
        let connect = || connect(&address);
        let asker = connect();
        let owner = name_owner;
        let started = std::time::Instant::now();
        while owner(&asker).is_none() && started.elapsed() < std::time::Duration::from_secs(10) {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let first = owner(&asker).expect("the early backend owns the name");
        // the settings and a property, answered before the shell is up
        let scheme = asker
            .call_sync(
                Some(NAME),
                PATH,
                "org.freedesktop.impl.portal.Settings",
                "Read",
                Some(&(APPEARANCE, "color-scheme").to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                2000,
                gio::Cancellable::NONE,
            )
            .expect("Settings.Read");
        assert_eq!(Some(scheme), read_one(APPEARANCE, "color-scheme", &namespace));
        let version = asker
            .call_sync(
                Some(NAME),
                PATH,
                "org.freedesktop.DBus.Properties",
                "Get",
                Some(&("org.freedesktop.impl.portal.ScreenCast", "version").to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                2000,
                gio::Cancellable::NONE,
            )
            .expect("the ScreenCast version");
        assert_eq!(version.child_value(0).as_variant().and_then(|v| v.get::<u32>()), Some(5));
        // a file chooser and a Print (with its document's descriptor) before the shell is up: kept, so their answers
        // only come once the shell has the name
        let kept = ask_open_file(&asker);
        let printed = ask_print(&asker);
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!kept.is_finished(), "the early backend answered a file chooser itself");
        assert!(!printed.is_finished(), "the early backend answered a Print itself");
        // the shell takes the name over, as `start` does, and answers the chooser
        let ctx = glib::MainContext::new();
        let answered = ctx
            .with_thread_default(|| {
                let shell = connect();
                let info = gio::DBusNodeInfo::for_xml(XML).unwrap();
                let iface = info.lookup_interface("org.freedesktop.impl.portal.FileChooser").unwrap();
                let calls: std::rc::Rc<std::cell::Cell<u32>> = Default::default();
                let seen = calls.clone();
                let _id = shell
                    .register_object(PATH, &iface)
                    .method_call(move |_, _, _, _, method, params, inv| {
                        assert_eq!(method, "OpenFile");
                        assert_eq!(params.child_value(3).get::<String>().as_deref(), Some("Abrir"));
                        seen.set(seen.get() + 1);
                        inv.return_value(Some(&glib::Variant::parse(None, "(uint32 0, {'uris': <['file:///escolhido']>})").unwrap()));
                    })
                    .build()
                    .unwrap();
                // the Print: how many descriptors reach the shell with it
                let print_iface = info.lookup_interface("org.freedesktop.impl.portal.Print").unwrap();
                let fds_seen: std::rc::Rc<std::cell::Cell<Option<i32>>> = Default::default();
                let fds_of = fds_seen.clone();
                let _print_id = shell
                    .register_object(PATH, &print_iface)
                    .method_call(move |_, _, _, _, method, _, inv| {
                        assert_eq!(method, "Print");
                        fds_of.set(Some(inv.message().unix_fd_list().map_or(0, |l| l.length())));
                        inv.return_value(Some(&glib::Variant::parse(None, "(uint32 0, @a{sv} {})").unwrap()));
                    })
                    .build()
                    .unwrap();
                let _name = gio::bus_own_name_on_connection(
                    &shell,
                    NAME,
                    gio::BusNameOwnerFlags::REPLACE | gio::BusNameOwnerFlags::ALLOW_REPLACEMENT,
                    |_, _| {},
                    |_, _| {},
                );
                let started = std::time::Instant::now();
                while !(kept.is_finished() && printed.is_finished()) && started.elapsed() < std::time::Duration::from_secs(15) {
                    ctx.iteration(false);
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                assert_eq!(fds_seen.get(), Some(1), "the kept Print reached the shell without its document");
                assert_ne!(owner(&asker), Some(first.clone()), "the shell did not take the name");
                assert_eq!(owner(&asker), shell.unique_name().map(|n| n.to_string()));
                // a call to the early backend's own name, after the hand-over: passed on, not unknown
                let late = ask_open_file_of(&asker, &first);
                let started = std::time::Instant::now();
                while !late.is_finished() && started.elapsed() < std::time::Duration::from_secs(15) {
                    ctx.iteration(false);
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                let late = late.join().unwrap().expect("a call to the early backend's own name after the hand-over");
                assert!(late.to_string().contains("file:///escolhido"), "{late}");
                calls.get()
            })
            .unwrap();
        assert_eq!(answered, 2, "the shell did not get the kept call and the late one");
        let reply = kept.join().unwrap().expect("the kept call's answer");
        let print_reply = printed.join().unwrap().expect("the kept Print's answer");
        assert_eq!(print_reply.child_value(0).get::<u32>(), Some(0));
        assert_eq!(reply.child_value(0).get::<u32>(), Some(0));
        assert!(reply.to_string().contains("file:///escolhido"), "{reply}");
        // and the early backend ended after its grace: its thread returns
        let started = std::time::Instant::now();
        while !backend.is_finished() && started.elapsed() < HAND_OVER_GRACE + std::time::Duration::from_secs(5) {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(backend.is_finished(), "the early backend still runs after the hand-over");
    }

    #[test]
    fn the_reply_is_ua_sv() {
        let d = glib::VariantDict::new(None);
        d.insert_value("uris", &vec!["file:///tmp/a"].to_variant());
        let v = glib::Variant::tuple_from_iter([0u32.to_variant(), d.end()]);
        assert_eq!(v.type_().as_str(), "(ua{sv})");
    }

    /// ChooseApplication's answer as the portal reads it: (ua{sv}) with the app in "choice" (a string, no ".desktop").
    #[test]
    fn the_chosen_app_is_answered_as_the_portal_reads_it() {
        let v = reply_value(0, chosen("os.kalango.Editor", Some("tok".into())));
        assert_eq!(v.type_().as_str(), "(ua{sv})");
        assert_eq!(v.child_value(0).get::<u32>(), Some(0));
        let results = glib::VariantDict::new(Some(&v.child_value(1)));
        assert_eq!(results.lookup_value("choice", None).and_then(|c| c.get::<String>()).as_deref(), Some("os.kalango.Editor"));
        assert_eq!(results.lookup_value("activation_token", None).and_then(|c| c.get::<String>()).as_deref(), Some("tok"));
        let v = reply_value(0, chosen("firefox", None));
        assert!(glib::VariantDict::new(Some(&v.child_value(1))).lookup_value("activation_token", None).is_none());
        assert_eq!(reply_value(1, glib::VariantDict::new(None)).type_().as_str(), "(ua{sv})");
    }
}
