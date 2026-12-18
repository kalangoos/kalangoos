//! The system's "Abrir com" for apps (design "Abrir com · portal do sistema (AppChooser)", page 16 · Diálogos do
//! sistema): when a file's type has more than one app, xdg-desktop-portal's OpenURI asks the shell's portal backend
//! (org.freedesktop.impl.portal.AppChooser, portal.rs) which one opens it. A card over the dimmed screen: who asked,
//! "Como abrir “x”?", what the file is, the apps the portal offers (the one used last already chosen; more than six
//! scroll), "Procurar um app na Central de Apps" (the Central searching the file's type, with the card waiting
//! behind it: it comes back when the Central closes, with the apps UpdateChoices brought meanwhile), "Lembrar para
//! arquivos .ext", Cancelar and Abrir. ↑ ↓ choose, Enter opens, Esc cancels, a double click on a row opens it.
//!
//! "Lembrar" makes the app the type's default (`mimeapps.list`) and tells the portal to stop asking: its permission
//! store counts the choice as made as many times as its threshold (open-uri.c skips the chooser from there on).

use crate::conversa::ui_icon;
use crate::superficies::{caixa, camada, rotulo};
use gtk::prelude::*;
use gtk::{gdk, gio, glib, Align, Orientation};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use kalango_i18n::{tr, trf};
use kalango_movimento::Animavel;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::rc::Rc;

/// The rows shown before the list scrolls (the design's note), their height and the gap between them.
const VISIBLE_ROWS: i32 = 6;
const ROW_HEIGHT: i32 = 44;
const ROW_GAP: i32 = 2;
/// The card's width (the design's).
pub const CARD_WIDTH: i32 = 440;

/// xdg-desktop-portal's table of the apps chosen in "Open with", and its threshold when the entry has none (open-uri.c).
const USED_APPS_TABLE: &str = "desktop-used-apps";
const DEFAULT_THRESHOLD: u32 = 3;
const STORE: (&str, &str, &str) =
    ("org.freedesktop.impl.portal.PermissionStore", "/org/freedesktop/impl/portal/PermissionStore", "org.freedesktop.impl.portal.PermissionStore");

fn debug() -> bool {
    std::env::var_os("KALANGO_SHELL_DEBUG").is_some()
}

/// What the portal asks.
pub struct Request {
    /// who asked: its desktop id (empty: an app of the system itself, or one the portal could not name) and its name
    /// as the person knows it (empty: "Um app")
    pub app_id: String,
    pub app: String,
    pub app_icon: Option<gio::Icon>,
    /// the portal's choices: desktop ids, without ".desktop"
    pub choices: Vec<String>,
    /// the app chosen last time for this type, by this app
    pub last_choice: Option<String>,
    pub content_type: String,
    /// the file's name, as the app gave it
    pub file_name: String,
    /// where the file is, when the portal says (for its size and folder)
    pub uri: Option<String>,
}

/// The person's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// open with this app (a desktop id, without ".desktop"); `remember`: from now on for the type
    Open {
        id: String,
        remember: bool,
    },
    Cancel,
}

// ------------------------------------------------------------------------------------------- what it shows

/// A desktop id as the portal speaks it: without ".desktop".
pub fn desktop_id(id: &str) -> String {
    id.trim().trim_end_matches(".desktop").to_string()
}

/// The rows' order: the app used last first, then the type's default, then the portal's order; each once.
pub fn ordered(choices: &[String], last: Option<&str>, default: Option<&str>) -> Vec<String> {
    let ids: Vec<String> = choices.iter().map(|c| desktop_id(c)).filter(|c| !c.is_empty()).collect();
    let mut v: Vec<String> = Vec::new();
    for id in [last, default].into_iter().flatten().map(desktop_id) {
        if ids.contains(&id) && !v.contains(&id) {
            v.push(id);
        }
    }
    for id in ids {
        if !v.contains(&id) {
            v.push(id);
        }
    }
    v
}

/// The line under an app's name: why it is first (the type's default, the one used last), or what the app is.
pub fn note(is_default: bool, is_last: bool, about: &str) -> String {
    match (is_default, is_last) {
        (true, true) => format!("{} · {}", tr("recommended"), tr("the last one you used")),
        (true, false) => tr("recommended").to_string(),
        (false, true) => tr("the last one you used").to_string(),
        _ => about.trim().to_string(),
    }
}

/// The file's extension, as "Lembrar para arquivos .md" says it ("Orla.MD" → "md"); none for ".bashrc" or "LEIA-ME".
pub fn extension(name: &str) -> Option<String> {
    let n = Path::new(name).file_name()?.to_string_lossy().into_owned();
    let (stem, ext) = n.rsplit_once('.')?;
    (!stem.is_empty() && !ext.is_empty() && ext.len() <= 12 && ext.chars().all(|c| c.is_alphanumeric())).then(|| ext.to_lowercase())
}

/// What "Lembrar" says, from the type it saves (the request's `content_type`): "Lembrar para arquivos .md" only when
/// the file's name gives exactly that type, otherwise the type's own name. None for a link scheme
/// (`x-scheme-handler/…`) or without a type: an app may send "foto.png" with `x-scheme-handler/https`, and a box
/// saying ".png" would change the app of every https link.
pub fn remember_label(content_type: &str, name_gives_the_type: bool, ext: Option<&str>, description: &str) -> Option<String> {
    if content_type.is_empty() || content_type.starts_with("x-scheme-handler/") {
        return None;
    }
    match ext.filter(|_| name_gives_the_type) {
        Some(e) => Some(trf("Remember for .{ext} files", &[("ext", e.to_string())])),
        None => (!description.trim().is_empty()).then(|| trf("Remember for “{kind}” files", &[("kind", description.trim().to_string())])),
    }
}

/// The same, with what GIO says of the file's extension and of the type: the label names the extension only when the
/// extension alone gives the type that is saved (a `backup.tar.gz`, a compressed tar, is not every `.gz` file).
fn remember_label_for(content_type: &str, file_name: &str) -> Option<String> {
    if content_type.is_empty() {
        return None;
    }
    let name = Path::new(file_name).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = extension(&name);
    let gives = ext.as_ref().is_some_and(|e| gio::content_type_equals(&type_of_name(&format!("x.{e}")), content_type));
    remember_label(content_type, gives, ext.as_deref(), &gio::content_type_get_description(content_type))
}

/// GIO's type for a file's name alone. (gio-rs 0.20 hands GIO an empty buffer, never "no data": GIO then sniffs an
/// empty file, and where two types share the extension, as with .png or .html, it answers "application/x-zerosize".)
/// Every guess by the name alone goes through here (the Arquivos' columns, the files a conversation attaches).
pub fn type_of_name(name: &str) -> String {
    use glib::translate::from_glib_full;
    let Ok(name) = std::ffi::CString::new(name) else { return String::new() };
    // SAFETY: a NUL-terminated name, no data (NULL and 0) and no "uncertain" out-parameter, all of which GIO accepts;
    // the string it returns is ours to free, which from_glib_full does
    let t: glib::GString = unsafe { from_glib_full(gio::ffi::g_content_type_guess(name.as_ptr(), std::ptr::null(), 0, std::ptr::null_mut())) };
    t.to_string()
}

/// What the file is: its type, its size and its folder ("Texto em Markdown · 4 KB · Trabalho/"), what is known.
pub fn summary(description: &str, size: Option<u64>, folder: Option<&str>) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !description.trim().is_empty() {
        parts.push(description.trim().to_string());
    }
    if let Some(n) = size {
        parts.push(crate::arquivos::tamanho(n));
    }
    if let Some(f) = folder.filter(|f| !f.is_empty()) {
        parts.push(format!("{f}/"));
    }
    parts.join(" · ")
}

/// The folder a file's URI names, unless it is a sandbox's document portal mount (a number, not a place).
fn folder_of(uri: &str) -> Option<String> {
    let p = gio::File::for_uri(uri).path()?;
    let parent = p.parent()?;
    if parent.to_string_lossy().contains("/doc/") && parent.starts_with("/run/user") {
        return None;
    }
    parent.file_name().map(|n| n.to_string_lossy().into_owned())
}

/// The next row for ↑ (`down` false) or ↓, staying inside the list.
pub fn step(current: usize, down: bool, n: usize) -> usize {
    if n == 0 {
        0
    } else if down {
        (current + 1).min(n - 1)
    } else {
        current.saturating_sub(1)
    }
}

/// What the Central de Apps searches for a type: its own word ("text/markdown" → "markdown", "image/svg+xml" →
/// "svg", "text/x-python" → "python"), or the general kind ("text/plain" → "text").
pub fn store_query(content_type: &str) -> String {
    let (top, sub) = content_type.split_once('/').unwrap_or((content_type, ""));
    let sub = sub.trim_start_matches("x-").trim_start_matches("vnd.");
    const VENDORS: &[&str] = &["ms", "oasis", "openxmlformats", "officedocument", "plain", "octet", "stream"];
    match sub.split(['.', '+', '-']).find(|w| !w.is_empty() && !VENDORS.contains(w)) {
        Some(w) => w.to_lowercase(),
        None => top.to_lowercase(),
    }
}

// ------------------------------------------------------------------------------------------- "Lembrar"

/// What the portal's permission store keeps so it stops asking: the app, counted as chosen as many times as the
/// threshold. `existing` is the asking app's entry now ([app, count, threshold]); an "always ask" threshold (huge)
/// goes back to the default, since the person just asked not to be asked.
pub fn remembered_permission(choice: &str, existing: &[String]) -> Vec<String> {
    let threshold = existing.get(2).and_then(|t| t.trim().parse::<u32>().ok()).filter(|t| (1..1000).contains(t)).unwrap_or(DEFAULT_THRESHOLD);
    vec![choice.to_string(), threshold.to_string(), threshold.to_string()]
}

/// The app (a desktop id) as the type's default, in the person's `mimeapps.list` (GIO writes it, as the Files' "Abrir
/// com" does: the default and the first of the type's added associations).
pub fn set_default(choice: &str, content_type: &str) -> Result<(), String> {
    let app = gio::DesktopAppInfo::new(&format!("{choice}.desktop")).ok_or_else(|| format!("{choice}: no desktop file"))?;
    app.set_as_default_for_type(content_type).map_err(|e| e.to_string())
}

/// "Lembrar": the app becomes the type's default for everyone (`mimeapps.list`) and the portal stops asking the app
/// that asked (its permission store); `then` runs once both are written.
pub fn remember(c: &gio::DBusConnection, app_id: &str, content_type: &str, choice: &str, then: impl FnOnce() + 'static) {
    if let Err(e) = set_default(choice, content_type) {
        eprintln!("kalango-shell: abrir com: o padrão de {content_type} não foi gravado: {e}");
    }
    let (c2, app_id, content_type, choice) = (c.clone(), app_id.to_string(), content_type.to_string(), choice.to_string());
    c.call(
        Some(STORE.0),
        STORE.1,
        STORE.2,
        "Lookup",
        Some(&(USED_APPS_TABLE, content_type.as_str()).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        3000,
        gio::Cancellable::NONE,
        move |r| {
            // (none yet: the store answers NotFound)
            let existing =
                r.ok().and_then(|v| v.child_value(0).get::<HashMap<String, Vec<String>>>()).and_then(|m| m.get(&app_id).cloned()).unwrap_or_default();
            let perms = remembered_permission(&choice, &existing);
            if debug() {
                eprintln!("debug abrir com: lembrar {content_type} → {choice} ({})", perms.join(" "));
            }
            c2.call(
                Some(STORE.0),
                STORE.1,
                STORE.2,
                "SetPermission",
                Some(&(USED_APPS_TABLE, true, content_type.as_str(), app_id.as_str(), perms).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                3000,
                gio::Cancellable::NONE,
                move |r| {
                    if let Err(e) = r {
                        eprintln!("kalango-shell: abrir com: o portal não guardou a escolha: {e}");
                    }
                    then();
                },
            );
        },
    );
}

/// How the portal names the system's own programs when they ask it (the shell among them: xdg-desktop-portal finds no
/// app id in `kalango-shell.service`), the entry their choices are kept under.
const SYSTEM_ASKER: &str = "";

/// What the portal remembers of the choices for files of `content_type` made in the shell's "Abrir com" (or with
/// "Lembrar"): `then` gets it, or nothing remembered when the store has no entry or does not answer — and the portal
/// asks, as before.
pub fn remembered_choice(content_type: &str, then: impl FnOnce(crate::apps::Remembered) + 'static) {
    let Ok(c) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else { return then(Default::default()) };
    c.call(
        Some(STORE.0),
        STORE.1,
        STORE.2,
        "Lookup",
        Some(&(USED_APPS_TABLE, content_type).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        1000,
        gio::Cancellable::NONE,
        move |r| {
            // (no entry yet: the store answers NotFound)
            then(r.ok().map(|v| remembered_in(&v, |id| gio::DesktopAppInfo::new(&format!("{id}.desktop")).is_some())).unwrap_or_default())
        },
    );
}

/// The store's answer to `Lookup` (`(a{sas}v)`: the entries by asking app, and the type's data with "always-ask") read
/// for the system's programs.
pub fn remembered_in(reply: &glib::Variant, installed: impl Fn(&str) -> bool) -> crate::apps::Remembered {
    let perms = reply.try_child_value(0).and_then(|p| p.get::<HashMap<String, Vec<String>>>()).and_then(|m| m.get(SYSTEM_ASKER).cloned());
    let data = reply.try_child_value(1).and_then(|d| d.as_variant());
    let always_ask = data.filter(|d| d.type_() == glib::VariantTy::VARDICT).and_then(|d| glib::VariantDict::new(Some(&d)).lookup::<bool>("always-ask").ok().flatten());
    crate::apps::Remembered::from_store(perms.as_deref(), always_ask.unwrap_or(false), installed)
}

// ------------------------------------------------------------------------------------------- the card

/// The card's widgets (built apart from its window: the tests draw it alone).
pub(crate) struct Card {
    pub root: gtk::Box,
    requester_icon: gtk::Image,
    /// (an app with no icon the theme has: the apps glyph)
    requester_glyph: gtk::Image,
    requester: gtk::Label,
    title: gtk::Label,
    summary: gtk::Label,
    scroller: gtk::ScrolledWindow,
    list: gtk::Box,
    rows: RefCell<Vec<(String, gtk::ToggleButton)>>,
    search: gtk::Button,
    remember: gtk::CheckButton,
    cancel: gtk::Button,
    open: gtk::Button,
    content_type: RefCell<String>,
    last: RefCell<Option<String>>,
    /// counts the requests shown (the file's size, read away from the screen, goes only to the one that asked it)
    shown: Cell<u64>,
    /// a row double-clicked (or Enter): open with it
    on_open: RefCell<Option<Rc<dyn Fn()>>>,
}

/// A one-line label that never widens the card (ellipsized, a small natural width, filling its row).
fn line(text: &str, class: &str) -> gtk::Label {
    let l = rotulo(text, class);
    l.set_xalign(0.0);
    l.set_ellipsize(gtk::pango::EllipsizeMode::End);
    l.set_max_width_chars(1);
    l.set_hexpand(true);
    l
}

impl Card {
    pub(crate) fn new() -> Rc<Card> {
        let root = caixa(Orientation::Vertical, 14, "wifi-cartao");
        root.add_css_class("abrir-com-cartao");
        root.set_size_request(CARD_WIDTH, -1);
        root.set_hexpand(false);
        // who asked
        let head = caixa(Orientation::Horizontal, 8, "");
        let requester_icon = gtk::Image::new();
        requester_icon.set_pixel_size(16);
        requester_icon.set_valign(Align::Center);
        head.append(&requester_icon);
        let requester_glyph = ui_icon("apps-n", "#8E8F99", 16);
        requester_glyph.set_valign(Align::Center);
        head.append(&requester_glyph);
        let requester = line("", "abrir-com-pedido");
        head.append(&requester);
        root.append(&head);
        // what for
        let title = rotulo("", "abrir-com-titulo");
        title.set_xalign(0.0);
        title.set_wrap(true);
        title.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        // (a small natural width: it wraps at the card's width, never widens it)
        title.set_max_width_chars(24);
        title.set_hexpand(true);
        root.append(&title);
        let summary = line("", "abrir-com-sub");
        root.append(&summary);
        // the apps (scrolling past six) and the Central
        let apps = caixa(Orientation::Vertical, ROW_GAP, "");
        let list = caixa(Orientation::Vertical, ROW_GAP, "");
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroller.set_propagate_natural_height(true);
        scroller.set_max_content_height(VISIBLE_ROWS * ROW_HEIGHT + (VISIBLE_ROWS - 1) * ROW_GAP);
        scroller.set_child(Some(&list));
        apps.append(&scroller);
        let search = gtk::Button::new();
        search.add_css_class("abrir-com-procurar");
        let sc = caixa(Orientation::Horizontal, 12, "");
        sc.append(&ui_icon("loja", "#8E8F99", 16));
        sc.append(&line(tr("Look for an app in the store"), "abrir-com-nome"));
        sc.append(&ui_icon("chevron", "#7A7B88", 16));
        search.set_child(Some(&sc));
        apps.append(&search);
        root.append(&apps);
        let remember = gtk::CheckButton::with_label("");
        remember.add_css_class("abrir-com-lembrar");
        remember.set_halign(Align::Start);
        root.append(&remember);
        let actions = caixa(Orientation::Horizontal, 8, "");
        actions.set_halign(Align::End);
        let cancel = gtk::Button::with_label(tr("Cancel"));
        cancel.add_css_class("wifi-botao");
        let open = gtk::Button::with_label(tr("Open"));
        open.add_css_class("wifi-botao");
        open.add_css_class("principal");
        actions.append(&cancel);
        actions.append(&open);
        root.append(&actions);
        Rc::new(Card {
            root,
            requester_icon,
            requester_glyph,
            requester,
            title,
            summary,
            scroller,
            list,
            rows: RefCell::default(),
            search,
            remember,
            cancel,
            open,
            content_type: RefCell::default(),
            last: RefCell::default(),
            shown: Cell::new(0),
            on_open: RefCell::default(),
        })
    }

    /// Shows a request: who, what, the apps (the first one chosen), "Lembrar" unchecked.
    pub(crate) fn fill(self: &Rc<Self>, req: &Request) {
        let app = if req.app.trim().is_empty() { tr("An app").to_string() } else { req.app.clone() };
        // (an icon the theme has: a name it lacks would draw the "missing" picture)
        let theme = gdk::Display::default().map(|d| gtk::IconTheme::for_display(&d));
        let icon = req.app_icon.as_ref().filter(|i| theme.as_ref().is_some_and(|t| t.has_gicon(*i)));
        if let Some(i) = icon {
            self.requester_icon.set_from_gicon(i);
        }
        self.requester_icon.set_visible(icon.is_some());
        self.requester_glyph.set_visible(icon.is_none());
        self.requester.set_text(&trf("{app} wants to open a file", &[("app", app)]));
        let name = if req.file_name.is_empty() { tr("this file").to_string() } else { req.file_name.clone() };
        self.title.set_text(&trf("How to open “{name}”?", &[("name", name)]));
        let description = if req.content_type.is_empty() { String::new() } else { gio::content_type_get_description(&req.content_type).to_string() };
        let folder = req.uri.as_deref().and_then(folder_of);
        self.show_summary(&description, None, folder.as_deref());
        // the size from the file system away from the screen (a slow disk or a network folder never holds the card)
        let shown = self.shown.get() + 1;
        self.shown.set(shown);
        if let Some(path) = req.uri.as_deref().and_then(|u| gio::File::for_uri(u).path()) {
            let w = Rc::downgrade(self);
            crate::lateral::em_segundo_plano(
                move || std::fs::metadata(path).ok().filter(|m| m.is_file()).map(|m| m.len()),
                move |size| {
                    if let Some(c) = w.upgrade().filter(|c| c.shown.get() == shown && size.is_some()) {
                        c.show_summary(&description, size, folder.as_deref());
                    }
                },
            );
        }
        *self.content_type.borrow_mut() = req.content_type.clone();
        *self.last.borrow_mut() = req.last_choice.as_deref().map(desktop_id);
        // (what the box says and what it saves come from the same type: no label, no box)
        let label = remember_label_for(&req.content_type, &req.file_name);
        self.remember.set_label(label.as_deref());
        self.remember.set_active(false);
        self.remember.set_visible(label.is_some());
        // a new request starts on its first app, not on the one picked in the last
        self.rows.borrow_mut().clear();
        self.set_choices(&req.choices);
        self.scroller.vadjustment().set_value(0.0);
    }

    fn show_summary(&self, description: &str, size: Option<u64>, folder: Option<&str>) {
        let s = summary(description, size, folder);
        self.summary.set_text(&s);
        self.summary.set_visible(!s.is_empty());
    }

    /// The apps (again, for UpdateChoices): the one chosen stays chosen when it is still there.
    pub(crate) fn set_choices(self: &Rc<Self>, choices: &[String]) {
        let before = self.selected();
        let ct = self.content_type.borrow().clone();
        let default = (!ct.is_empty()).then(|| gio::AppInfo::default_for_type(&ct, false)).flatten().and_then(|a| a.id()).map(|i| desktop_id(&i));
        let last = self.last.borrow().clone();
        while let Some(c) = self.list.first_child() {
            self.list.remove(&c);
        }
        let mut rows: Vec<(String, gtk::ToggleButton)> = Vec::new();
        for id in ordered(choices, last.as_deref(), default.as_deref()) {
            let Some(info) = gio::DesktopAppInfo::new(&format!("{id}.desktop")) else { continue };
            let about = info.description().map(|d| d.to_string()).unwrap_or_default();
            let r = self.row(&info, &note(default.as_deref() == Some(id.as_str()), last.as_deref() == Some(id.as_str()), &about));
            if let Some((_, first)) = rows.first() {
                r.set_group(Some(first));
            }
            self.list.append(&r);
            crate::central::posicao_debug(&format!("abrir com {id}"), r.upcast_ref());
            rows.push((id, r));
        }
        let pick = before.and_then(|b| rows.iter().position(|(id, _)| *id == b)).unwrap_or(0);
        if let Some((_, r)) = rows.get(pick) {
            r.set_active(true);
        }
        self.open.set_sensitive(!rows.is_empty());
        if debug() {
            eprintln!("debug abrir com: {} apps ({})", rows.len(), rows.iter().map(|(i, _)| i.as_str()).collect::<Vec<_>>().join(", "));
        }
        *self.rows.borrow_mut() = rows;
    }

    fn row(self: &Rc<Self>, info: &gio::DesktopAppInfo, note: &str) -> gtk::ToggleButton {
        let r = gtk::ToggleButton::new();
        r.add_css_class("abrir-com-app");
        let c = caixa(Orientation::Horizontal, 12, "");
        // (the design's app icon of 26 px draws its tile at 52/64 of it, 21 px, 2 px in: the margins make the 26, as GTK
        // draws a picture as big as its image widget)
        let icon = crate::apps::imagem(&crate::apps::from_info(info.clone()), 21);
        icon.set_margin_start(2);
        icon.set_margin_end(3);
        icon.set_margin_top(2);
        icon.set_margin_bottom(3);
        icon.set_valign(Align::Center);
        c.append(&icon);
        let col = caixa(Orientation::Vertical, 1, "");
        col.set_hexpand(true);
        col.set_valign(Align::Center);
        col.append(&line(&info.display_name(), "abrir-com-nome"));
        if !note.is_empty() {
            col.append(&line(note, "abrir-com-nota"));
        }
        c.append(&col);
        r.set_child(Some(&c));
        // a double click opens with it at once (in the capture phase: the row's toggle button takes the press for itself,
        // and a gesture after it sees only the first click)
        let twice = gtk::GestureClick::new();
        twice.set_propagation_phase(gtk::PropagationPhase::Capture);
        let w = Rc::downgrade(self);
        twice.connect_pressed(move |_, n, _, _| {
            if n == 2 {
                if let Some(f) = w.upgrade().and_then(|c| c.on_open.borrow().clone()) {
                    f();
                }
            }
        });
        r.add_controller(twice);
        r
    }

    /// The app chosen now.
    pub(crate) fn selected(&self) -> Option<String> {
        self.rows.borrow().iter().find(|(_, r)| r.is_active()).map(|(id, _)| id.clone())
    }

    /// ↑ ↓: the row before or after the chosen one becomes the chosen one (and takes the focus, so the list scrolls to it).
    pub(crate) fn move_selection(&self, down: bool) {
        let rows = self.rows.borrow();
        let now = rows.iter().position(|(_, r)| r.is_active()).unwrap_or(0);
        if let Some((_, r)) = rows.get(step(now, down, rows.len())) {
            r.set_active(true);
            r.grab_focus();
        }
    }

    fn focus_selected(&self) {
        let rows = self.rows.borrow();
        match rows.iter().find(|(_, r)| r.is_active()) {
            Some((_, r)) => {
                r.grab_focus();
            }
            None => {
                self.cancel.grab_focus();
            }
        }
    }

    pub(crate) fn answer(&self) -> Option<Answer> {
        self.selected().map(|id| Answer::Open { id, remember: self.remember.is_active() && self.remember.is_visible() })
    }
}

// ------------------------------------------------------------------------------------------- the dialog

type Done = Box<dyn FnOnce(Answer)>;

struct Dialog {
    window: gtk::ApplicationWindow,
    motion: Animavel,
    card: Rc<Card>,
    done: RefCell<Option<Done>>,
    /// the portal's request (UpdateChoices names it)
    handle: RefCell<String>,
    /// hidden while the Central de Apps is open over it
    away: Cell<bool>,
    /// who asked (the card goes over its window)
    app_id: RefCell<String>,
    /// requests that came while one was open, in order: each is shown when the one before it is answered
    waiting: RefCell<VecDeque<Waiting>>,
}

/// A request waiting for its turn: its handle, what it asks and who gets the answer.
type Waiting = (String, Request, Done);

thread_local! {
    static DIALOG: RefCell<Option<Rc<Dialog>>> = const { RefCell::new(None) };
}

fn dialog() -> Option<Rc<Dialog>> {
    if let Some(d) = DIALOG.with(|d| d.borrow().clone()) {
        return Some(d);
    }
    let app = gio::Application::default().and_downcast::<gtk::Application>()?;
    let window = camada(&app, "kalango-abrir-com", Layer::Overlay, &[Edge::Top, Edge::Bottom, Edge::Left, Edge::Right]);
    window.add_css_class("wifi-fundo");
    window.set_exclusive_zone(-1);
    let card = Card::new();
    let motion = Animavel::new(&card.root);
    motion.origem(0.5, 0.5);
    motion.set_halign(Align::Center);
    motion.set_valign(Align::Center);
    window.set_child(Some(&motion));
    let d = Rc::new(Dialog {
        window,
        motion,
        card,
        done: RefCell::default(),
        handle: RefCell::default(),
        away: Cell::new(false),
        app_id: RefCell::default(),
        waiting: RefCell::default(),
    });
    let w = Rc::downgrade(&d);
    *d.card.on_open.borrow_mut() = Some(Rc::new(move || {
        if let Some(d) = w.upgrade() {
            d.open();
        }
    }));
    let w = Rc::downgrade(&d);
    d.card.open.connect_clicked(move |_| {
        if let Some(d) = w.upgrade() {
            d.open();
        }
    });
    let w = Rc::downgrade(&d);
    d.card.cancel.connect_clicked(move |_| {
        if let Some(d) = w.upgrade() {
            d.answer(Answer::Cancel);
        }
    });
    let w = Rc::downgrade(&d);
    d.card.search.connect_clicked(move |_| {
        if let Some(d) = w.upgrade() {
            d.look_in_the_store();
        }
    });
    for (label, b) in [("abrir com abrir", &d.card.open), ("abrir com cancelar", &d.card.cancel), ("abrir com procurar", &d.card.search)] {
        crate::central::posicao_debug_sempre(label, b.upcast_ref());
    }
    crate::central::posicao_debug_sempre("abrir com lembrar", d.card.remember.upcast_ref());
    // ↑ ↓ choose, Enter opens (on a button: that button), Esc cancels
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let w = Rc::downgrade(&d);
    keys.connect_key_pressed(move |_, k, _, _| {
        let Some(d) = w.upgrade() else { return glib::Propagation::Proceed };
        match k {
            gdk::Key::Escape => d.answer(Answer::Cancel),
            gdk::Key::Up | gdk::Key::KP_Up => d.card.move_selection(false),
            gdk::Key::Down | gdk::Key::KP_Down => d.card.move_selection(true),
            gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter => {
                let on_button = gtk::prelude::RootExt::focus(&d.window)
                    .is_some_and(|f| [&d.card.cancel, &d.card.search].iter().any(|b| f == *b.upcast_ref::<gtk::Widget>() || f.is_ancestor(*b)));
                if on_button {
                    return glib::Propagation::Proceed;
                }
                d.open();
            }
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    });
    d.window.add_controller(keys);
    // a click on the dimmed screen is "cancel"
    let outside = gtk::GestureClick::new();
    let w = Rc::downgrade(&d);
    outside.connect_pressed(move |g, _, x, y| {
        let Some(d) = w.upgrade() else { return };
        let inside = d.motion.compute_bounds(&d.window).is_some_and(|b| b.contains_point(&gtk::graphene::Point::new(x as f32, y as f32)));
        if !inside {
            g.set_state(gtk::EventSequenceState::Claimed);
            d.answer(Answer::Cancel);
        }
    });
    d.window.add_controller(outside);
    DIALOG.with(|x| *x.borrow_mut() = Some(d.clone()));
    Some(d)
}

impl Dialog {
    fn open(self: &Rc<Self>) {
        if let Some(a) = self.card.answer() {
            self.answer(a);
        }
    }

    fn answer(self: &Rc<Self>, a: Answer) {
        let Some(done) = self.done.borrow_mut().take() else { return };
        if debug() {
            match &a {
                Answer::Open { id, remember } => eprintln!("debug abrir com: abrir com {id}{}", if *remember { " (lembrar)" } else { "" }),
                Answer::Cancel => eprintln!("debug abrir com: cancelado"),
            }
        }
        self.handle.borrow_mut().clear();
        self.away.set(false);
        // the next request waiting takes the card; with none, it closes
        let next = self.waiting.borrow_mut().pop_front();
        match next {
            Some((handle, req, next_done)) => self.start(&handle, req, next_done),
            None => self.close(),
        }
        done(a);
    }

    fn start(self: &Rc<Self>, handle: &str, req: Request, done: Done) {
        if debug() {
            eprintln!("debug abrir com: «{}» pede um app para {} ({}, {} escolhas)", req.app, req.file_name, req.content_type, req.choices.len());
        }
        *self.handle.borrow_mut() = handle.to_string();
        *self.app_id.borrow_mut() = req.app_id.clone();
        self.away.set(false);
        self.card.fill(&req);
        *self.done.borrow_mut() = Some(done);
        self.show();
    }

    fn close(self: &Rc<Self>) {
        self.window.set_keyboard_mode(KeyboardMode::None);
        self.window.remove_css_class("aberto");
        let w = Rc::downgrade(self);
        self.motion.sair((0.0, 8.0), 0.98, move || {
            if let Some(d) = w.upgrade().filter(|d| d.done.borrow().is_none()) {
                d.window.set_visible(false);
            }
        });
    }

    fn show(self: &Rc<Self>) {
        // on the output of the window that asked (the card goes over it); with none in view, where niri puts it
        let output = parent_window(&self.app_id.borrow()).and_then(|(_, o)| o);
        let monitor = output.and_then(|o| {
            let ms = gdk::Display::default()?.monitors();
            (0..ms.n_items()).filter_map(|i| ms.item(i).and_downcast::<gdk::Monitor>()).find(|m| m.connector().is_some_and(|c| c == o))
        });
        self.window.set_monitor(monitor.as_ref());
        self.place_once_sized();
        self.window.present();
        crate::superficies::take_keyboard(&self.window);
        self.window.add_css_class("aberto");
        self.motion.entrar((0.0, 10.0), 0.96);
        self.card.focus_selected();
    }

    /// The card over the asking app's window (the design: "preso à janela de quem pediu"), in its middle and on
    /// screen; with none in view, in the middle of the screen. Placed on the first frame the overlay has its size.
    fn place_once_sized(self: &Rc<Self>) {
        let w = Rc::downgrade(self);
        self.window.add_tick_callback(move |win, _| {
            let Some(d) = w.upgrade() else { return glib::ControlFlow::Break };
            let screen = (f64::from(win.width()), f64::from(win.height()));
            if screen.0 < 1.0 {
                return glib::ControlFlow::Continue;
            }
            // (the card's own height: the motion wrapper's measure counts its margins, the last request's place)
            let height = f64::from(d.card.root.measure(Orientation::Vertical, CARD_WIDTH).1);
            match parent_window(&d.app_id.borrow()).map(|(t, _)| card_place(t, (f64::from(CARD_WIDTH), height), screen)) {
                Some((x, y)) => {
                    d.motion.set_halign(Align::Start);
                    d.motion.set_valign(Align::Start);
                    d.motion.set_margin_start(x as i32);
                    d.motion.set_margin_top(y as i32);
                    if debug() {
                        eprintln!("debug abrir com: sobre a janela de quem pediu, em {x:.0} {y:.0}");
                    }
                }
                None => {
                    d.motion.set_halign(Align::Center);
                    d.motion.set_valign(Align::Center);
                    d.motion.set_margin_start(0);
                    d.motion.set_margin_top(0);
                }
            }
            glib::ControlFlow::Break
        });
    }

    /// "Procurar um app na Central de Apps": the Central searching the type; the card waits behind it and comes back
    /// when it closes (with what UpdateChoices brought meanwhile).
    fn look_in_the_store(self: &Rc<Self>) {
        let Some(shell) = crate::shell_atual() else { return };
        let query = store_query(&self.card.content_type.borrow());
        self.away.set(true);
        self.window.set_keyboard_mode(KeyboardMode::None);
        self.window.set_visible(false);
        if debug() {
            eprintln!("debug abrir com: Central de Apps procurando «{query}»");
        }
        let w = Rc::downgrade(self);
        crate::app_store::open_until_closed(&shell, &query, move || {
            if let Some(d) = w.upgrade().filter(|d| d.away.replace(false) && d.done.borrow().is_some()) {
                d.show();
            }
        });
    }
}

/// The asking app's window as niri shows it: its tile (x, y, width, height, logical pixels on its output) and that
/// output's name. The one of that app in view, the focused one first; without an app id, the window in focus.
fn parent_window(app_id: &str) -> Option<((f64, f64, f64, f64), Option<String>)> {
    let s = crate::shell_atual()?;
    let windows = s.estado.janelas.borrow();
    let w = windows
        .values()
        .filter(|j| !j.minimizada && j.pos.is_some() && if app_id.is_empty() { j.focada } else { j.app_id == app_id })
        .max_by_key(|j| (j.focada, j.foco_em))?;
    let (x, y) = w.pos?;
    let output = w.espaco.and_then(|e| s.estado.espacos.borrow().iter().find(|x| x.id == e).map(|x| x.saida.clone()));
    Some(((x, y, w.tile.0, w.tile.1), output))
}

/// Where the card's corner goes: its middle on the window's, inside the screen (8 px from its edges).
pub fn card_place((x, y, w, h): (f64, f64, f64, f64), (cw, ch): (f64, f64), (sw, sh): (f64, f64)) -> (f64, f64) {
    let fit = |v: f64, size: f64, room: f64| v.min(room - size - 8.0).max(8.0).round();
    (fit(x + (w - cw) / 2.0, cw, sw), fit(y + (h - ch) / 2.0, ch, sh))
}

/// Asks; `done` gets the answer. One request at a time: one that comes while another is open waits for its turn.
pub fn ask(handle: &str, req: Request, done: impl FnOnce(Answer) + 'static) {
    let Some(d) = dialog() else {
        done(Answer::Cancel);
        return;
    };
    if d.done.borrow().is_some() {
        if debug() {
            eprintln!("debug abrir com: «{}» espera a vez ({} antes)", req.app, d.waiting.borrow().len() + 1);
        }
        d.waiting.borrow_mut().push_back((handle.to_string(), req, Box::new(done)));
        return;
    }
    d.start(handle, req, Box::new(done));
}

/// UpdateChoices: the portal's list changed while the request is open (an app installed or removed).
pub fn update(handle: &str, choices: &[String]) {
    let Some(d) = DIALOG.with(|d| d.borrow().clone()) else { return };
    if d.done.borrow().is_some() && *d.handle.borrow() == handle {
        d.card.set_choices(choices);
    } else if let Some((_, req, _)) = d.waiting.borrow_mut().iter_mut().find(|(h, ..)| h == handle) {
        req.choices = choices.to_vec();
    }
}

/// Closes a request still open (the app gave up, or left): answered "cancel"; one still waiting leaves the line.
pub fn withdraw(handle: &str) {
    let Some(d) = DIALOG.with(|d| d.borrow().clone()) else { return };
    if d.done.borrow().is_some() && *d.handle.borrow() == handle {
        d.answer(Answer::Cancel);
        return;
    }
    let gone = {
        let mut w = d.waiting.borrow_mut();
        w.iter().position(|(h, ..)| h == handle).and_then(|i| w.remove(i))
    };
    if let Some((.., done)) = gone {
        done(Answer::Cancel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn the_last_app_and_the_default_come_first() {
        let choices = s(&["firefox", "os.kalango.Editor", "os.kalango.Terminal.desktop", "firefox"]);
        assert_eq!(
            ordered(&choices, Some("os.kalango.Editor"), Some("firefox.desktop")),
            s(&["os.kalango.Editor", "firefox", "os.kalango.Terminal"])
        );
        assert_eq!(ordered(&choices, None, None), s(&["firefox", "os.kalango.Editor", "os.kalango.Terminal"]));
        // an app that is not among the choices (uninstalled since) is not shown
        assert_eq!(ordered(&s(&["a", "b"]), Some("gone"), Some("b")), s(&["b", "a"]));
    }

    #[test]
    fn the_note_says_why_an_app_is_first() {
        assert_eq!(note(true, true, "x"), format!("{} · {}", tr("recommended"), tr("the last one you used")));
        assert_eq!(note(true, false, "x"), tr("recommended"));
        assert_eq!(note(false, true, "x"), tr("the last one you used"));
        assert_eq!(note(false, false, " shows the text "), "shows the text");
    }

    /// A guess by the name alone gives the extension's type, never "an empty file" (gio-rs's empty buffer): a .png in
    /// the Arquivos' columns or attached to a conversation is an image. And nobody guesses with an empty buffer.
    #[test]
    fn a_guess_by_the_name_alone_is_the_extension_type() {
        for (name, mime) in [("/a/Foto da orla.PNG", "image/png"), ("/a/pagina.html", "text/html"), ("/a/som.flac", "audio/flac")] {
            let t = type_of_name(name);
            assert_ne!(t, "application/x-zerosize", "{name}");
            assert_eq!(gio::content_type_get_mime_type(&t).as_deref(), Some(mime), "{name}: {t}");
        }
        for (file, src) in [("arquivos.rs", include_str!("arquivos.rs")), ("conversa.rs", include_str!("conversa.rs"))] {
            assert!(!src.contains(&format!("content_type_guess(Some(p), &{}", "[])")), "{file}: a guess with an empty buffer; use type_of_name");
        }
    }

    #[test]
    fn extensions_as_the_checkbox_says_them() {
        assert_eq!(extension("Orla · reunião 18-11.md").as_deref(), Some("md"));
        assert_eq!(extension("/a/b/FOTO.JPG").as_deref(), Some("jpg"));
        assert_eq!(extension("backup.tar.gz").as_deref(), Some("gz"));
        assert_eq!(extension(".bashrc"), None);
        assert_eq!(extension("LEIA-ME"), None);
        assert_eq!(extension("a.com espaço"), None);
    }

    #[test]
    fn remember_says_the_type_it_saves() {
        let ext = |e: &str| Some(trf("Remember for .{ext} files", &[("ext", e.to_string())]));
        let kind = |k: &str| Some(trf("Remember for “{kind}” files", &[("kind", k.to_string())]));
        // the name gives the type: its extension
        assert_eq!(remember_label("text/markdown", true, Some("md"), "Markdown document"), ext("md"));
        // a name of another type, or none: the type's own name, never the name's extension
        assert_eq!(remember_label("text/html", false, Some("png"), "HTML document"), kind("HTML document"));
        assert_eq!(remember_label("text/plain", true, None, "Plain text document"), kind("Plain text document"));
        // a link scheme, no type, or a type with no name: no box
        assert_eq!(remember_label("x-scheme-handler/https", true, Some("png"), "https"), None);
        assert_eq!(remember_label("", true, Some("png"), ""), None);
        assert_eq!(remember_label("text/html", false, Some("png"), " "), None);
        // with GIO: "foto.png" sent as a link or as HTML never says ".png"
        assert_eq!(remember_label_for("x-scheme-handler/https", "foto.png"), None);
        assert_eq!(remember_label_for("text/html", "foto.png"), kind(gio::content_type_get_description("text/html").as_str()));
        assert_eq!(remember_label_for("image/png", "/a/foto.PNG"), ext("png"));
        // (extensions two types share: the name alone gives the first, never "an empty file")
        assert_eq!(type_of_name("x.png"), "image/png");
        assert_eq!(remember_label_for("text/html", "pagina.html"), ext("html"));
        assert_eq!(remember_label_for("text/markdown", "Orla · reunião 18-11.md"), ext("md"));
        // a compressed tar is not every ".gz" file: the type's name
        let tar = "application/x-compressed-tar";
        assert_eq!(remember_label_for(tar, "backup.tar.gz"), kind(gio::content_type_get_description(tar).as_str()));
    }

    #[test]
    fn the_summary_says_what_is_known() {
        assert_eq!(summary("Texto em Markdown", Some(4_000), Some("Trabalho")), "Texto em Markdown · 4 KB · Trabalho/");
        assert_eq!(summary("PDF", None, None), "PDF");
        assert_eq!(summary("", Some(2_100_000), None), "2,1 MB");
        // a sandboxed app's file comes from the document portal: no folder to show
        assert_eq!(folder_of("file:///run/user/1000/doc/a1b2c3/nota.md"), None);
        assert_eq!(folder_of("file:///home/ana/Trabalho/nota.md").as_deref(), Some("Trabalho"));
    }

    #[test]
    fn the_card_goes_over_the_window_that_asked() {
        // the design: the Mind's window (140, 50, 1640 × 930) and the card (440 × 402) in its middle, at 740, 314
        assert_eq!(card_place((140.0, 50.0, 1640.0, 930.0), (440.0, 402.0), (1920.0, 1080.0)), (740.0, 314.0));
        // a window half off the screen: the card stays on it, 8 px in
        assert_eq!(card_place((1700.0, 900.0, 800.0, 600.0), (440.0, 402.0), (1920.0, 1080.0)), (1472.0, 670.0));
        assert_eq!(card_place((-500.0, -300.0, 600.0, 400.0), (440.0, 402.0), (1920.0, 1080.0)), (8.0, 8.0));
    }

    #[test]
    fn arrows_stay_inside_the_list() {
        assert_eq!(step(0, true, 3), 1);
        assert_eq!(step(2, true, 3), 2);
        assert_eq!(step(0, false, 3), 0);
        assert_eq!(step(2, false, 3), 1);
        assert_eq!(step(0, true, 0), 0);
    }

    #[test]
    fn the_central_searches_the_type() {
        assert_eq!(store_query("text/markdown"), "markdown");
        assert_eq!(store_query("text/x-python"), "python");
        assert_eq!(store_query("image/svg+xml"), "svg");
        assert_eq!(store_query("text/plain"), "text");
        assert_eq!(store_query("application/vnd.oasis.opendocument.text"), "opendocument");
        assert_eq!(store_query("application/octet-stream"), "application");
    }

    /// "Lembrar" makes the app the type's default as GIO reads it (and keeps the person's other lines): in a child
    /// process whose XDG dirs are the test's own.
    #[test]
    fn remembering_makes_the_app_the_default() {
        if std::env::var_os("KALANGO_ABRIR_COM_FILHO").is_some() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("kalango-abrir-com-{}", std::process::id()));
        let apps = dir.join("data/applications");
        std::fs::create_dir_all(&apps).unwrap();
        for (id, name) in [("kalango-teste-a", "A"), ("kalango-teste-b", "B")] {
            std::fs::write(
                apps.join(format!("{id}.desktop")),
                format!("[Desktop Entry]\nType=Application\nName={name}\nExec=true %f\nMimeType=text/markdown;\n"),
            )
            .unwrap();
        }
        std::fs::create_dir_all(dir.join("config")).unwrap();
        std::fs::write(dir.join("config/mimeapps.list"), "[Default Applications]\ntext/markdown=kalango-teste-a.desktop\nimage/png=eog.desktop\n")
            .unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "app_chooser::tests::remembering_in_the_child", "--nocapture", "--test-threads=1"])
            .env("KALANGO_ABRIR_COM_FILHO", "1")
            .env("XDG_DATA_HOME", dir.join("data"))
            .env("XDG_CONFIG_HOME", dir.join("config"))
            .env("XDG_DATA_DIRS", dir.join("vazio"))
            .env("XDG_CONFIG_DIRS", dir.join("vazio"))
            .env("XDG_CURRENT_DESKTOP", "KalangoOS")
            .output()
            .unwrap();
        let list = std::fs::read_to_string(dir.join("config/mimeapps.list")).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);
        let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success() && text.contains("padrão: kalango-teste-b.desktop"), "{text}");
        assert!(list.contains("text/markdown=kalango-teste-b.desktop") && list.contains("image/png=eog.desktop"), "{list}");
    }

    /// (the child of the test above)
    #[test]
    fn remembering_in_the_child() {
        if std::env::var_os("KALANGO_ABRIR_COM_FILHO").is_none() {
            return;
        }
        set_default("kalango-teste-b", "text/markdown").unwrap();
        let id = gio::AppInfo::default_for_type("text/markdown", false).and_then(|a| a.id()).map(|i| i.to_string()).unwrap_or_default();
        println!("padrão: {id}");
    }

    #[test]
    fn the_portal_is_told_to_stop_asking() {
        assert_eq!(remembered_permission("os.kalango.Editor", &[]), s(&["os.kalango.Editor", "3", "3"]));
        assert_eq!(remembered_permission("b", &s(&["a", "1", "5"])), s(&["b", "5", "5"]));
        // "always ask" (a huge threshold): the person just said not to ask
        assert_eq!(remembered_permission("b", &s(&["a", "1", "2147483647"])), s(&["b", "3", "3"]));
        // the store's call: (s b s s as), no boxed variant inside
        let v = (USED_APPS_TABLE, true, "text/markdown", "", remembered_permission("b", &[])).to_variant();
        assert_eq!(v.type_().as_str(), "(sbssas)");
    }

    /// What "Lembrar" wrote is what the shell reads back before it opens a file (`apps::launch_file`): the system's
    /// entry, not another app's, and the type's "always-ask".
    #[test]
    fn the_portals_memory_is_read_back_for_the_system() {
        let reply = |perms: HashMap<String, Vec<String>>, data: glib::Variant| glib::Variant::tuple_from_iter([perms.to_variant(), glib::Variant::from_variant(&data)]);
        let mut perms = HashMap::new();
        perms.insert(SYSTEM_ASKER.to_string(), remembered_permission("os.kalango.Editor", &[]));
        perms.insert("org.example.Other".to_string(), s(&["org.example.Viewer", "9", "3"]));
        let none = glib::VariantDict::new(None).end();
        let v = reply(perms.clone(), none.clone());
        assert_eq!(v.type_().as_str(), "(a{sas}v)");
        let r = remembered_in(&v, |_| true);
        assert_eq!((r.app.as_deref(), r.count, r.threshold, r.always_ask), (Some("os.kalango.Editor"), 3, 3, false));
        let d = glib::VariantDict::new(None);
        d.insert("always-ask", true);
        assert!(remembered_in(&reply(perms, d.end()), |_| true).always_ask);
        // only another app's entry: nothing for the system
        let mut other = HashMap::new();
        other.insert("org.example.Other".to_string(), s(&["org.example.Viewer", "9", "3"]));
        assert_eq!(remembered_in(&reply(other, none), |_| true), crate::apps::Remembered::default());
    }

    /// The card against the design's gold, dark then light (`testes/design/abrir-com-appchooser*.png`): each part
    /// where the design puts it, within 2 px, and the picture within the design's; the arrows choose inside the list
    /// and the answer is the chosen app. The icon of who asked is masked (the test has no Kalango Mind icon).
    #[test]
    fn the_card_matches_the_design() {
        use crate::gold_test as o;
        let Some(dir) = o::isolated("abrir-com") else {
            eprintln!("(sem KALANGO_TESTE_GTK e uma tela: pulado)");
            return;
        };
        // the design's three apps for Markdown: the KalangoOS editor (the default, used last), a browser, the terminal
        let apps = dir.join("data/applications");
        for (id, name, comment) in [
            ("os.kalango.Editor", "Editor de Texto", "edita o texto"),
            ("firefox", "Navegador", "mostra o texto, sem editar"),
            ("os.kalango.Terminal", "Terminal", "abre com less"),
        ] {
            std::fs::write(
                apps.join(format!("{id}.desktop")),
                format!("[Desktop Entry]\nType=Application\nName={name}\nComment={comment}\nExec=true %f\nMimeType=text/markdown;\n"),
            )
            .unwrap();
        }
        std::fs::write(dir.join("config/mimeapps.list"), "[Default Applications]\ntext/markdown=os.kalango.Editor.desktop\n").unwrap();
        // the design's file, real, in the test's own folder: the line under the title is what fill() reads of it
        let work = dir.join("Trabalho");
        std::fs::create_dir_all(&work).unwrap();
        let file = work.join("Orla · reunião 18-11.md");
        std::fs::write(&file, "x".repeat(4000)).unwrap();
        let card = Card::new();
        card.fill(&Request {
            app_id: String::new(),
            app: "Kalango Mind".into(),
            app_icon: None,
            choices: s(&["firefox", "os.kalango.Terminal", "os.kalango.Editor"]),
            last_choice: Some("os.kalango.Editor".into()),
            content_type: "text/markdown".into(),
            file_name: "Orla · reunião 18-11.md".into(),
            uri: Some(gio::File::for_path(&file).uri().to_string()),
        });
        let window = gtk::Window::new();
        window.set_decorated(false);
        window.set_child(Some(&card.root));
        window.present();
        o::run(1500);
        // what fill() made of it: the type as the system names it, the size (read off the screen's thread), the folder
        let kind = gio::content_type_get_description("text/markdown");
        assert_eq!(card.summary.text(), format!("{kind} · {} · Trabalho/", crate::arquivos::tamanho(4000)));
        // the design's line also says the file is in the Mind's vault ("no cofre"), which a portal request does not
        // tell: for the picture, the line as the design writes it
        card.summary.set_text("Texto em Markdown · 4 KB · Trabalho/ no cofre");
        o::run(300);
        // a double click on a row opens with it, its gesture ahead of the row's button (which takes the press)
        let opened = std::rc::Rc::new(std::cell::Cell::new(false));
        let flag = opened.clone();
        *card.on_open.borrow_mut() = Some(std::rc::Rc::new(move || flag.set(true)));
        let row = card.rows.borrow()[1].1.clone();
        let twice = row
            .observe_controllers()
            .iter::<glib::Object>()
            .filter_map(|c| c.ok()?.downcast::<gtk::GestureClick>().ok())
            .next()
            .expect("the row's double click");
        assert_eq!(twice.propagation_phase(), gtk::PropagationPhase::Capture);
        twice.emit_by_name::<()>("pressed", &[&1i32, &10f64, &10f64]);
        assert!(!opened.get(), "one click only chooses");
        twice.emit_by_name::<()>("pressed", &[&2i32, &10f64, &10f64]);
        assert!(opened.get(), "a double click opens");
        *card.on_open.borrow_mut() = None;
        assert_eq!(card.rows.borrow().iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), ["os.kalango.Editor", "firefox", "os.kalango.Terminal"]);
        assert_eq!(card.selected().as_deref(), Some("os.kalango.Editor"));
        assert_eq!(card.remember.label().as_deref(), Some("Lembrar para arquivos .md"));
        let root = &card.root;
        let checks = o::Checks::default();
        let out = o::captures(&dir);
        let icon_mask = [(21, 21, 16, 16)];
        for (variant, backdrop) in [("abrir-com-appchooser", [11u8, 12, 16]), ("abrir-com-appchooser-claro", [200, 200, 204])] {
            if variant.ends_with("claro") {
                crate::tema::salvar(&crate::tema::Tema { estilo: "claro".into(), ..crate::tema::ler() });
                crate::tema::aplicar(&crate::tema::ler());
                o::run(800);
            }
            // where each part is (the light theme's Roboto has shorter lines than Inter: its own gold). The design draws
            // Roboto from FigCraft's variable font (with a SemiBold) and the system has the static Roboto (Medium for
            // 600): the light theme's texts, and what they size, differ by up to 4 % more than Inter's
            let nodes = o::nodes(variant);
            let light = variant.ends_with("claro");
            let (tol, stretch, max_differing, max_mean) = if light { (4.0, 0.04, 0.03, 6.0) } else { (2.0, 0.02, 0.015, 3.0) };
            let at = |what: &str, w: &gtk::Widget, name: &str, kind: &str, size: bool| {
                checks.at(&format!("{variant}: {what}"), o::bounds(w, root), o::node(&nodes, name, kind), tol, stretch, size)
            };
            let want = (nodes[0].w as i32, nodes[0].h as i32);
            let got = o::size(root);
            checks.that(
                got.0 == want.0 && f64::from(got.1.abs_diff(want.1)) <= if light { tol } else { 0.0 },
                format!("{variant}: the card's size {got:?}, in the design {want:?}"),
            );
            // (no app icon in the test's theme: the apps glyph in its place)
            assert!(card.requester_glyph.is_visible() && !card.requester_icon.is_visible());
            at("quem pede (ícone)", card.requester_glyph.upcast_ref(), "app/Kalango Mind", "frame", true);
            at("quem pede", card.requester.upcast_ref(), "quem pede", "text", false);
            at("título", card.title.upcast_ref(), "Como abrir “dados.csv”?", "text", false);
            at("tipo, tamanho e pasta", card.summary.upcast_ref(), "Tabela separada por vírgulas · 2,1 MB · ", "text", false);
            for (i, name) in ["Editor de Texto", "Navegador", "Terminal"].iter().enumerate() {
                at(name, card.rows.borrow()[i].1.upcast_ref(), name, "frame", true);
            }
            at("Procurar na Central", card.search.upcast_ref(), "Procurar um app na Central de Apps", "frame", true);
            at("Lembrar", card.remember.upcast_ref(), "Caixa de seleção", "instance", true);
            at("Cancelar", card.cancel.upcast_ref(), "Cancelar", "frame", true);
            at("Abrir", card.open.upcast_ref(), "Abrir", "frame", true);
            // the picture
            let shot = o::render(&window, root);
            let gold = o::load(&o::gold_dir().join(format!("{variant}.png")));
            o::side_by_side(&shot, &gold, backdrop, &out.join(format!("{variant}-lado-a-lado.png")));
            // the texts by where they are inked; the rest pixel by pixel
            checks.texts(variant, &shot, &gold, backdrop, &nodes, tol as usize, stretch, &[]);
            let mut mask = o::text_boxes(&nodes, 3);
            mask.extend(icon_mask);
            let d = o::diff(&shot, &gold, backdrop, 48, &mask);
            eprintln!("{variant}: {:.2} % dos pixels diferem, diferença média {:.2}", d.differing * 100.0, d.mean);
            checks.that(
                d.differing < max_differing && d.mean < max_mean,
                format!("{variant}: {:.2} % differ, mean {:.2} (see {})", d.differing * 100.0, d.mean, out.display()),
            );
            // the chosen row in the accent at 14 %, as the gold
            let (row, gold_row) = (o::mean_colour(&shot, backdrop, (200, 130, 100, 20)), o::mean_colour(&gold, backdrop, (200, 130, 100, 20)));
            checks.that((0..3).all(|i| (row[i] - gold_row[i]).abs() < 4.0), format!("{variant}: chosen row {row:?}, design {gold_row:?}"));
        }
        checks.finish();
        // ↑ ↓ choose inside the list; the answer is the app chosen, "Lembrar" with it
        card.move_selection(true);
        card.move_selection(true);
        card.move_selection(true);
        assert_eq!(card.selected().as_deref(), Some("os.kalango.Terminal"));
        card.move_selection(false);
        card.remember.set_active(true);
        assert_eq!(card.answer(), Some(Answer::Open { id: "firefox".into(), remember: true }));
        // UpdateChoices keeps the app chosen; the next request starts again on its first app, "Lembrar" off
        card.set_choices(&s(&["os.kalango.Terminal", "firefox"]));
        assert_eq!(card.selected().as_deref(), Some("firefox"));
        card.fill(&Request {
            app_id: String::new(),
            app: "Kalango Mind".into(),
            app_icon: None,
            choices: s(&["firefox", "os.kalango.Terminal", "os.kalango.Editor"]),
            last_choice: Some("os.kalango.Editor".into()),
            content_type: "text/markdown".into(),
            file_name: "notas.md".into(),
            uri: None,
        });
        assert_eq!(card.answer(), Some(Answer::Open { id: "os.kalango.Editor".into(), remember: false }));
        // a picture's name sent as an https link: no box (it would change the app of every link), and no "remember"
        card.remember.set_active(true);
        card.fill(&Request {
            app_id: String::new(),
            app: "Kalango Mind".into(),
            app_icon: None,
            choices: s(&["firefox"]),
            last_choice: None,
            content_type: "x-scheme-handler/https".into(),
            file_name: "foto.png".into(),
            uri: None,
        });
        card.remember.set_active(true);
        assert!(!card.remember.is_visible());
        assert_eq!(card.answer(), Some(Answer::Open { id: "firefox".into(), remember: false }));
        // requests at once: each waits for its turn (one coming never answers another), UpdateChoices reaches one
        // waiting, and one withdrawn (its app gone) leaves the line answered "cancel"
        let app = gtk::Application::new(Some("os.kalango.TesteAbrirCom"), gio::ApplicationFlags::NON_UNIQUE);
        app.register(gio::Cancellable::NONE).unwrap();
        let answers: Rc<RefCell<Vec<(u8, Answer)>>> = Rc::default();
        for (n, handle) in [(1u8, "/r/1"), (2, "/r/2"), (3, "/r/3")] {
            let a = answers.clone();
            let req = Request {
                app_id: String::new(),
                app: "Kalango Mind".into(),
                app_icon: None,
                choices: s(&["firefox", "os.kalango.Terminal", "os.kalango.Editor"]),
                last_choice: Some("os.kalango.Editor".into()),
                content_type: "text/markdown".into(),
                file_name: format!("nota {n}.md"),
                uri: None,
            };
            ask(handle, req, move |x| a.borrow_mut().push((n, x)));
        }
        o::run(300);
        let d = DIALOG.with(|d| d.borrow().clone()).expect("the chooser's window");
        assert!(answers.borrow().is_empty(), "a request answered by another coming: {:?}", answers.borrow());
        assert_eq!(*d.handle.borrow(), "/r/1");
        update("/r/2", &s(&["os.kalango.Terminal"]));
        withdraw("/r/3");
        assert_eq!(*answers.borrow(), [(3, Answer::Cancel)]);
        d.open();
        assert_eq!(answers.borrow()[1], (1, Answer::Open { id: "os.kalango.Editor".into(), remember: false }));
        // the next one on the card, with the list UpdateChoices gave it
        assert_eq!(*d.handle.borrow(), "/r/2");
        assert_eq!(d.card.rows.borrow().iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), ["os.kalango.Terminal"]);
        withdraw("/r/1");
        assert_eq!(answers.borrow().len(), 2, "an old handle closed the open request");
        withdraw("/r/2");
        assert_eq!(answers.borrow()[2], (2, Answer::Cancel));
        assert!(d.done.borrow().is_none() && d.waiting.borrow().is_empty());
        o::run(400);
        o::clean(&dir);
    }
}
