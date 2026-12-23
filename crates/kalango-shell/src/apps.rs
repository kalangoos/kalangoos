//! Apps instalados (entradas .desktop), apps fixados na dock e o ícone de cada um: o ícone do KalangoOS quando o
//! app tem um equivalente (Arquivos, Navegador, Terminal…), senão o ícone do tema do sistema.

use gtk::gio;
use gtk::prelude::*;
use kalango_i18n::tr;
use std::path::PathBuf;

/// (ícone do KalangoOS, entradas .desktop equivalentes, em ordem de preferência)
const EQUIVALENTES: &[(&str, &[&str])] = &[
    ("arquivos", &["os.kalango.Arquivos", "org.gnome.Nautilus", "nautilus", "thunar", "org.kde.dolphin", "nemo"]),
    ("navegador", &["firefox_firefox", "firefox", "org.mozilla.firefox", "google-chrome", "com.google.Chrome", "chromium", "chromium-browser", "brave-browser"]),
    ("terminal", &["os.kalango.Terminal", "org.gnome.Terminal", "org.gnome.Ptyxis", "kitty", "Alacritty", "foot", "org.wezfurlong.wezterm"]),
    ("editor-de-texto", &["os.kalango.Editor", "org.gnome.TextEditor", "org.gnome.gedit", "gedit"]),
    ("musica", &["os.kalango.Musica", "spotify_spotify", "spotify", "rhythmbox", "org.gnome.Rhythmbox3"]),
    ("configuracoes", &["os.kalango.Configuracoes", "org.gnome.Settings", "gnome-control-center"]),
    ("calculadora", &["os.kalango.Calculadora", "org.gnome.Calculator"]),
    ("calendario", &["os.kalango.Calendario", "org.gnome.Calendar"]),
    ("imagens", &["os.kalango.Imagens", "org.gnome.Loupe", "org.gnome.eog", "eog"]),
    ("video", &["os.kalango.Video", "org.gnome.Totem", "vlc", "mpv"]),
    ("correio", &["thunderbird", "org.mozilla.Thunderbird", "thunderbird_thunderbird"]),
    ("monitor", &["os.kalango.Monitor", "org.gnome.SystemMonitor", "gnome-system-monitor"]),
    ("discos", &["os.kalango.Discos", "org.gnome.DiskUtility"]),
    ("camera", &["org.gnome.Snapshot", "cheese"]),
    ("documentos", &["os.kalango.Documentos", "org.gnome.Evince", "org.gnome.Papers"]),
    ("agentes", &["os.kalango.Agentes"]),
    ("central-de-apps", &["os.kalango.Apps", "org.gnome.Software", "snap-store_snap-store", "org.kde.discover"]),
];

/// Ordem padrão da dock (o que estiver instalado).
const FIXADOS: &[&str] = &["arquivos", "agentes", "navegador", "terminal", "editor-de-texto", "musica", "configuracoes"];

/// The file name of what an app runs (its command line's first word), if it has one. (Not `executable()`: GIO gives
/// NULL for an app started over D-Bus with no Exec, and the binding takes it for a path — a crash.)
pub fn executable_name(info: &impl IsA<gio::AppInfo>) -> Option<String> {
    let cmd = info.as_ref().commandline()?;
    let first = cmd.to_string_lossy().split_whitespace().next()?.trim_matches('"').to_string();
    std::path::Path::new(&first).file_name().map(|n| n.to_string_lossy().into_owned())
}

#[derive(Clone)]
pub struct App {
    pub info: gio::DesktopAppInfo,
    /// id sem ".desktop"
    pub id: String,
    pub nome: String,
    /// ícone próprio do KalangoOS (nome do arquivo em assets/icons/kalango/svg)
    pub icone_kalango: Option<&'static str>,
}

pub fn pasta_icones() -> PathBuf {
    if let Some(p) = std::env::var_os("KALANGO_ICONES") {
        return p.into();
    }
    let instalado = PathBuf::from("/usr/share/kalango/icones");
    if instalado.is_dir() {
        return instalado;
    }
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/icons/kalango/svg"))
}

fn sem_desktop(id: &str) -> String {
    id.trim_end_matches(".desktop").to_string()
}

/// An app from its desktop entry, with KalangoOS's own icon when it has an equivalent.
pub fn from_info(info: gio::DesktopAppInfo) -> App {
    let id = sem_desktop(info.id().as_deref().unwrap_or(""));
    let icone_kalango = EQUIVALENTES.iter().find(|(_, ids)| ids.contains(&id.as_str())).map(|(k, _)| *k);
    App { nome: info.display_name().to_string(), id, info, icone_kalango }
}

pub fn todos() -> Vec<App> {
    let mut v: Vec<App> =
        gio::AppInfo::all().into_iter().filter(|a| a.should_show()).filter_map(|a| a.downcast::<gio::DesktopAppInfo>().ok()).map(from_info).collect();
    // the other system's apps that KalangoOS's own replace (GNOME's Calculator, Text Editor, Files, Settings…) are
    // not offered: the grid, the search and the dock show KalangoOS's
    let ids: Vec<String> = v.iter().map(|a| a.id.clone()).collect();
    v.retain(|a| !substituido(&a.id, &ids) && !servico_do_sistema(&a.id));
    v.sort_by_key(|a| a.nome.to_lowercase());
    v
}

/// The screens of a service KalangoOS uses only as a daemon: the phone link is KDE Connect's protocol, and
/// "Dispositivos e continuidade" is its screen (its app, settings and SMS windows are not offered).
fn servico_do_sistema(id: &str) -> bool {
    id.starts_with("org.kde.kdeconnect") || id == "kcm_kdeconnect"
}

/// An app whose role KalangoOS's own app (installed, `os.kalango.*`) takes.
fn substituido(id: &str, instalados: &[String]) -> bool {
    EQUIVALENTES.iter().any(|(_, ids)| {
        ids.first().is_some_and(|p| p.starts_with("os.kalango.") && *p != id && instalados.iter().any(|i| i == p)) && ids[1..].contains(&id)
    })
}

fn dock_config() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
    base.join("kalango/dock.json")
}

/// Pinned apps chosen by the person (saved list of desktop ids), if any.
fn saved_pins(todos: &[App]) -> Option<Vec<App>> {
    let text = std::fs::read_to_string(dock_config()).ok()?;
    let ids: Vec<String> = serde_json::from_str(&text).ok()?;
    Some(ids.iter().filter_map(|id| todos.iter().find(|a| &a.id == id).cloned()).collect())
}

/// Saves the pinned list (order kept).
pub fn save_pins(pins: &[App]) {
    let path = dock_config();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let ids: Vec<&str> = pins.iter().map(|a| a.id.as_str()).collect();
    if let Err(e) = kalango_files::replace_read_as::<Vec<String>>(&path, serde_json::to_string_pretty(&ids).unwrap_or_default()) {
        eprintln!("kalango-shell: {}: {e}", path.display());
    }
}

/// Os apps fixados na dock: a lista salva pela pessoa ou, na primeira vez, um por papel (o primeiro equivalente
/// instalado).
pub fn fixados(todos: &[App]) -> Vec<App> {
    if let Some(saved) = saved_pins(todos) {
        return saved;
    }
    FIXADOS.iter().filter_map(|papel| {
        let ids = EQUIVALENTES.iter().find(|(k, _)| k == papel)?.1;
        ids.iter().find_map(|id| todos.iter().find(|a| a.id == *id)).cloned()
    }).collect()
}

/// O app de uma janela (pelo app_id que o niri informa).
pub fn da_janela<'a>(app_id: &str, todos: &'a [App]) -> Option<&'a App> {
    let a = app_id.to_lowercase();
    todos.iter().find(|x| {
        let id = x.id.to_lowercase();
        id == a || id.ends_with(&format!("_{a}")) || x.info.startup_wm_class().map(|c| c.to_lowercase() == a).unwrap_or(false)
    })
}

/// Imagem do app no tamanho pedido.
pub fn imagem(app: &App, tamanho: i32) -> gtk::Image {
    let img = match app.icone_kalango.map(|k| pasta_icones().join(format!("{k}.svg"))).filter(|p| p.is_file()) {
        Some(p) => icon_from_file(&p, tamanho),
        None => match app.info.icon() {
            Some(i) => gtk::Image::from_gicon(&i),
            None => gtk::Image::from_icon_name("application-x-executable"),
        },
    };
    img.set_pixel_size(tamanho);
    img
}

/// One of KalangoOS's own app icons, by name ("agentes", "arquivos"…).
pub fn imagem_kalango(nome: &str, tamanho: i32) -> gtk::Image {
    let img = icon_from_file(&pasta_icones().join(format!("{nome}.svg")), tamanho);
    img.set_pixel_size(tamanho);
    img
}

/// The most textures kept drawn (every app's icon at the few sizes the shell shows them is far fewer).
const ICON_CACHE_MAX: usize = 512;

thread_local! {
    /// Icons already drawn, by file and size in pixels: the dock, the grid, Alt+Tab and the menus make the same icon
    /// over and over (the dock each time an app opens or closes).
    static ICON_CACHE: std::cell::RefCell<Lru<(PathBuf, i32), gtk::gdk::Texture>> = std::cell::RefCell::new(Lru::new(ICON_CACHE_MAX));
}

/// A cache of at most `max` entries that, full, lets go of the one used longest ago.
pub(crate) struct Lru<K, V> {
    max: usize,
    tick: u64,
    map: std::collections::HashMap<K, (V, u64)>,
}

impl<K: std::hash::Hash + Eq + Clone, V: Clone> Lru<K, V> {
    pub(crate) fn new(max: usize) -> Self {
        Lru { max: max.max(1), tick: 0, map: std::collections::HashMap::new() }
    }

    pub(crate) fn get(&mut self, k: &K) -> Option<V> {
        self.tick += 1;
        let t = self.tick;
        self.map.get_mut(k).map(|e| {
            e.1 = t;
            e.0.clone()
        })
    }

    pub(crate) fn insert(&mut self, k: K, v: V) {
        self.tick += 1;
        if !self.map.contains_key(&k) && self.map.len() >= self.max {
            if let Some(old) = self.map.iter().min_by_key(|(_, e)| e.1).map(|(k, _)| k.clone()) {
                self.map.remove(&old);
            }
        }
        self.map.insert(k, (v, self.tick));
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.map.len()
    }
}

/// The screens' biggest scale (an icon drawn for it is sharp on all of them).
fn screen_scale() -> f64 {
    gtk::gdk::Display::default()
        .map(|d| d.monitors().iter::<gtk::gdk::Monitor>().filter_map(Result::ok).map(|m| m.scale()).fold(1.0, f64::max))
        .unwrap_or(1.0)
}

/// The pixels an icon of `size` is drawn with at `scale` (a whole number, at least 1).
pub(crate) fn icon_pixels(size: i32, scale: f64) -> i32 {
    ((f64::from(size.max(1)) * scale.max(1.0)).ceil() as i32).max(1)
}

/// An icon file drawn at the size it shows (×the screen's scale), shared by every image of it: loaded whole, the
/// 512 px SVGs took 1 MB each in memory and as much again on the GPU, for a 48 px icon. When a screen's scale changes or
/// a screen comes or goes, every icon on show is drawn again for the new scale (as the SVG loaded whole always was).
fn icon_from_file(path: &std::path::Path, size: i32) -> gtk::Image {
    let px = icon_pixels(size, screen_scale());
    let Some(t) = baked_icon(path, px) else { return gtk::Image::from_file(path) };
    let img = gtk::Image::from_paintable(Some(&t));
    watch_screen_scales();
    LIVE_ICONS.with(|l| {
        let mut l = l.borrow_mut();
        // (the images gone, dropped from time to time)
        if l.len() >= 256 && l.len().is_power_of_two() {
            l.retain(|(w, ..)| w.upgrade().is_some());
        }
        l.push((img.downgrade(), path.to_path_buf(), size, std::cell::Cell::new(px)));
    });
    img
}

/// The icon file drawn at `px`, from the cache or drawn now.
fn baked_icon(path: &std::path::Path, px: i32) -> Option<gtk::gdk::Texture> {
    let key = (path.to_path_buf(), px);
    if let Some(t) = ICON_CACHE.with(|c| c.borrow_mut().get(&key)) {
        return Some(t);
    }
    let pb = gtk::gdk_pixbuf::Pixbuf::from_file_at_scale(path, px, px, true).ok()?;
    let t = gtk::gdk::Texture::for_pixbuf(&pb);
    ICON_CACHE.with(|c| c.borrow_mut().insert(key, t.clone()));
    Some(t)
}

type LiveIcon = (gtk::glib::WeakRef<gtk::Image>, PathBuf, i32, std::cell::Cell<i32>);

thread_local! {
    /// The icons drawn from files, to draw again when the scale changes.
    static LIVE_ICONS: std::cell::RefCell<Vec<LiveIcon>> = const { std::cell::RefCell::new(Vec::new()) };
    static WATCHING_SCALES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Once: every screen's scale, and screens coming and going, redraw the icons on show.
fn watch_screen_scales() {
    if WATCHING_SCALES.with(|w| w.replace(true)) {
        return;
    }
    let Some(d) = gtk::gdk::Display::default() else { return };
    let monitors = d.monitors();
    let hook = |m: &gtk::gdk::Monitor| {
        m.connect_scale_notify(|_| redraw_icons_for_scale());
    };
    monitors.iter::<gtk::gdk::Monitor>().filter_map(Result::ok).for_each(|m| hook(&m));
    monitors.connect_items_changed(move |list, pos, _removed, added| {
        for i in pos..pos + added {
            if let Some(m) = list.item(i).and_downcast::<gtk::gdk::Monitor>() {
                hook(&m);
            }
        }
        redraw_icons_for_scale();
    });
}

/// The icons on show drawn again for the screens' scale now (only those whose pixel size changed).
fn redraw_icons_for_scale() {
    redraw_icons_at(screen_scale());
}

pub(crate) fn redraw_icons_at(scale: f64) {
    let live: Vec<(gtk::Image, PathBuf, i32, i32)> = LIVE_ICONS.with(|l| {
        let mut l = l.borrow_mut();
        l.retain(|(w, ..)| w.upgrade().is_some());
        l.iter()
            .filter_map(|(w, p, size, cur)| {
                let px = icon_pixels(*size, scale);
                (px != cur.replace(px)).then(|| w.upgrade().map(|i| (i, p.clone(), *size, px))).flatten()
            })
            .collect()
    });
    for (img, path, size, px) in live {
        if let Some(t) = baked_icon(&path, px) {
            img.set_paintable(Some(&t));
            img.set_pixel_size(size);
        }
    }
}

pub fn abrir(app: &App) -> Result<(), String> {
    // a creative app opens after kalangod checked its folders and made its permissions again (`criativos::open_creative`)
    if crate::criativos::is_creative(&app.id) {
        crate::criativos::open_creative(&app.id, Vec::new());
        record_use(&app.id);
        return Ok(());
    }
    launch_info(&app.info, &[])?;
    record_use(&app.id);
    Ok(())
}

/// The creative app an app entry starts, if it is one: by its desktop id, or by the Flatpak app a desktop file names
/// (a copy of its launcher on the desktop).
pub fn creative_of(info: &gio::AppInfo) -> Option<String> {
    let by_id = info.id().map(|i| i.trim_end_matches(".desktop").to_string());
    let by_flatpak = info.downcast_ref::<gio::DesktopAppInfo>().and_then(|d| d.string("X-Flatpak")).map(|s| s.to_string());
    by_id.into_iter().chain(by_flatpak).find(|i| crate::criativos::is_creative(i))
}

/// Opens `files` with an app ("Open with", recent files of an app, a launcher): a creative app goes through kalangod
/// first (`criativos::open_creative`), as from the launcher.
pub fn launch_with(info: &gio::AppInfo, files: &[gio::File], ctx: Option<&gio::AppLaunchContext>) -> Result<(), String> {
    if let Some(id) = creative_of(info) {
        crate::criativos::open_creative(&id, files.to_vec());
        return Ok(());
    }
    scoped(ctx, |c| info.launch(files, c)).map_err(|e| e.to_string())
}

/// The creative app that opens this file by default, if it is one (a project file of a creative app, say).
pub fn default_creative_for(file: &gio::File) -> Option<String> {
    let info = file.query_info("standard::content-type", gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE).ok()?;
    creative_for_type(&info.content_type()?)
}

/// The creative app that opens files of this type by default, if it is one.
fn creative_for_type(content_type: &str) -> Option<String> {
    creative_of(&gio::AppInfo::default_for_type(content_type, false)?)
}

/// Opens a file with its default app: a creative app goes through kalangod first.
pub fn open_default(file: &gio::File, ctx: Option<&gio::AppLaunchContext>) -> Result<(), String> {
    if let Some(id) = default_creative_for(file) {
        crate::criativos::open_creative(&id, vec![file.clone()]);
        return Ok(());
    }
    scoped(ctx, |c| gio::AppInfo::launch_default_for_uri(&file.uri(), c)).map_err(|e| e.to_string())
}

/// Opens a URI with its default app: a local file goes through `open_default` (a creative app is checked first). A link
/// no installed app opens (a web page on a system with no browser yet) goes to the portal, whose "Abrir com" says so
/// and offers the Central de Apps: GIO alone only fails, and the click did nothing.
pub fn open_uri(uri: &str, ctx: Option<&gio::AppLaunchContext>) -> Result<(), String> {
    let f = gio::File::for_uri(uri);
    if f.is_native() {
        return open_default(&f, ctx);
    }
    if no_app_opens(uri, |scheme| gio::AppInfo::default_for_uri_scheme(scheme).is_some()) {
        let link = uri.to_string();
        gtk::UriLauncher::new(uri).launch(None::<&gtk::Window>, None::<&gio::Cancellable>, move |r| {
            if let Err(e) = r {
                eprintln!("kalango-shell: abrir {link}: {e}");
            }
        });
        return Ok(());
    }
    scoped(ctx, |c| gio::AppInfo::launch_default_for_uri(uri, c)).map_err(|e| e.to_string())
}

/// No app is the default for the link's scheme (`has_default(scheme)`): only the portal can do something with it.
pub fn no_app_opens(uri: &str, has_default: impl Fn(&str) -> bool) -> bool {
    gtk::glib::Uri::peek_scheme(uri).is_none_or(|s| !has_default(&s))
}

/// Opens a file as the portal would (the app of its type, asking with the system's "Abrir com" when there is a choice): a
/// creative app goes through kalangod first. When the portal would not ask ([`opens_without_asking`], with what its
/// permission store remembers of the person's choices) the app is started here, in a scope of its own like every app
/// the shell opens; otherwise `gtk::FileLauncher` asks through the portal (and the app the portal starts after the
/// question stays in the portal's cgroup, outside the systemd-oomd's watch).
pub fn launch_file(file: &gio::File, parent: Option<&gtk::Window>) {
    let (f, parent) = (file.clone(), parent.cloned());
    // (the type read once and without holding the screen: a file on a slow or a network folder takes its time)
    file.query_info_async("standard::content-type", gio::FileQueryInfoFlags::NONE, gtk::glib::Priority::DEFAULT, gio::Cancellable::NONE, move |r| {
        let Some(content_type) = r.ok().and_then(|i| i.content_type()).map(|t| t.to_string()) else { return ask_the_portal(&f, parent.as_ref()) };
        if let Some(id) = creative_for_type(&content_type) {
            crate::criativos::open_creative(&id, vec![f]);
            return;
        }
        let file = f;
        crate::app_chooser::remembered_choice(&content_type.clone(), move |remembered| {
            if let Some(info) = app_without_asking(&content_type, &remembered) {
                // (the app the person chose may be a creative one, which kalangod checks before it opens)
                if let Some(id) = creative_of(info.upcast_ref()) {
                    crate::criativos::open_creative(&id, vec![file]);
                    return;
                }
                match launch_info(&info, std::slice::from_ref(&file)) {
                    Ok(()) => return,
                    Err(e) => eprintln!("kalango-shell: abrir com {}: {e}", info.id().unwrap_or_default()),
                }
            }
            ask_the_portal(&file, parent.as_ref());
        });
    });
}

/// The portal's way, with its "Abrir com" when the type has a choice.
fn ask_the_portal(file: &gio::File, parent: Option<&gtk::Window>) {
    gtk::FileLauncher::new(Some(file)).launch(parent, None::<&gio::Cancellable>, |r| {
        if let Err(e) = r {
            eprintln!("kalango-shell: abrir: {e}");
        }
    });
}

/// The app the portal would open a file of this type with without asking, as a desktop entry: the candidates, the
/// default and the fallback as `find_recommended_choices` of `open-uri.c` takes them.
fn app_without_asking(content_type: &str, remembered: &Remembered) -> Option<gio::DesktopAppInfo> {
    let plain = |i: &gio::AppInfo| i.id().map(|id| id.trim_end_matches(".desktop").to_string());
    let mut infos = gio::AppInfo::recommended_for_type(content_type);
    if infos.is_empty() {
        infos = gio::AppInfo::all_for_type(content_type);
    }
    let candidates: Vec<String> = infos.iter().filter_map(plain).collect();
    let default = gio::AppInfo::default_for_type(content_type, false).as_ref().and_then(plain);
    let id = opens_without_asking(content_type, &candidates, default.as_deref(), remembered)?;
    gio::DesktopAppInfo::new(&format!("{id}.desktop"))
}

/// What the portal's permission store keeps of the choices for a file type, for the system's own apps (table
/// `desktop-used-apps`, the entry `[app, count, threshold]` that `parse_permissions` of `open-uri.c` reads, and the
/// type's "always-ask"). `app` is only an app that is still installed, as the portal checks.
#[derive(Debug, Clone, PartialEq)]
pub struct Remembered {
    pub app: Option<String>,
    pub count: i32,
    pub threshold: i32,
    pub always_ask: bool,
}

/// The portal's threshold when an entry has none (`DEFAULT_THRESHOLD` of `open-uri.c`).
pub const PORTAL_THRESHOLD: i32 = 3;

impl Default for Remembered {
    fn default() -> Self {
        Remembered { app: None, count: 0, threshold: PORTAL_THRESHOLD, always_ask: false }
    }
}

impl Remembered {
    /// From the store's entry (`perms`, none when the type or the app has no entry), as `parse_permissions` reads it:
    /// the count and the threshold as `atoi` takes them, a blank threshold the default.
    pub fn from_store(perms: Option<&[String]>, always_ask: bool, installed: impl Fn(&str) -> bool) -> Remembered {
        let atoi = |s: &str| {
            let s = s.trim_start();
            let end = s.char_indices().find(|&(i, c)| !(c.is_ascii_digit() || (i == 0 && (c == '-' || c == '+')))).map_or(s.len(), |(i, _)| i);
            s[..end].parse::<i32>().unwrap_or(0)
        };
        let mut r = Remembered { always_ask, ..Remembered::default() };
        if let Some([app, count, rest @ ..]) = perms {
            r.app = Some(app.clone()).filter(|a| installed(a.as_str()));
            r.count = atoi(count.as_str());
            if let Some(t) = rest.first().filter(|t| !t.trim().is_empty()) {
                r.threshold = atoi(t.as_str());
            }
        }
        r
    }
}

/// The app xdg-desktop-portal's OpenURI opens a local file of this type with, without its "Abrir com" (`open-uri.c`
/// of xdg-desktop-portal 1.21, section 6.1 of ISO-CONTEUDO), or None when it asks: a folder goes to its default app, a
/// type with one candidate app to it, and a type whose last chosen app was chosen as many times as the threshold (or
/// remembered with "Lembrar") to that app; "always ask" (the type's, or a threshold of `i32::MAX`) always asks. A copy
/// of that rule, read in its code: the tests check it against that reading, not against a portal that runs, and a new
/// portal with another rule would make the two differ (the shell would then open a file the portal would ask about, or
/// the other way round).
pub fn opens_without_asking(content_type: &str, candidates: &[String], default: Option<&str>, remembered: &Remembered) -> Option<String> {
    let use_default = content_type == "inode/directory";
    let latest = remembered.app.as_deref();
    let skip = (default.is_some() && use_default) || candidates.len() == 1 || (latest.is_some() && remembered.count >= remembered.threshold);
    if !skip || remembered.always_ask || remembered.threshold == i32::MAX {
        return None;
    }
    let app = default.filter(|_| use_default).or(latest).or(default).or(candidates.first().map(String::as_str));
    app.map(str::to_string)
}

/// Starts an app from its desktop entry, with `files` if any, without what the shell itself preloads.
pub fn launch_info(info: &gio::DesktopAppInfo, files: &[gio::File]) -> Result<(), String> {
    let ctx = gtk::gdk::Display::default().map(|d| d.app_launch_context());
    // the shell runs with LD_PRELOAD=libgtk4-layer-shell and its apps do not need it (and the Remote's permission is refused
    // for anything preloaded): what the shell preloaded does not pass on to the apps it opens
    if let Some(c) = &ctx {
        c.unsetenv("LD_PRELOAD");
        c.unsetenv("LD_AUDIT");
    }
    scoped(ctx.as_ref().map(|c| c.upcast_ref()), |c| info.launch(files, c)).map_err(|e| e.to_string())
}

/// The app that a desktop id opens (a shortcut of the person's, a script): as the launcher lists it; KalangoOS's own when
/// it takes that one's place; else any entry with that id, also one the launcher does not show.
pub fn to_open(id: &str) -> Option<App> {
    let id = id.trim_end_matches(".desktop");
    by_id(id)
        .or_else(|| EQUIVALENTES.iter().find(|(_, ids)| ids[1..].contains(&id)).and_then(|(_, ids)| ids.first()).filter(|own| own.starts_with("os.kalango.")).and_then(|own| by_id(own)))
        .or_else(|| gio::DesktopAppInfo::new(&format!("{id}.desktop")).map(from_info))
}

/// The app with this desktop id (with or without ".desktop"), as the launcher lists it.
pub fn by_id(id: &str) -> Option<App> {
    let id = id.trim_end_matches(".desktop");
    todos().into_iter().find(|a| a.id == id)
}

/// Runs `launch` with `ctx` telling which process each app it starts is (its `launched` signal): each one goes to a
/// scope of its own ([`move_to_app_scope`]). Without a context (no display) the app stays where it starts.
fn scoped<T>(ctx: Option<&gio::AppLaunchContext>, launch: impl FnOnce(Option<&gio::AppLaunchContext>) -> T) -> T {
    scoped_as(ctx, None, launch)
}

/// [`scoped`], with the scope named after `app_id` when the app launched has no id of its own (one made from a
/// command line).
fn scoped_as<T>(ctx: Option<&gio::AppLaunchContext>, app_id: Option<&str>, launch: impl FnOnce(Option<&gio::AppLaunchContext>) -> T) -> T {
    // (a caller with no context of its own gets the display's: without one the app would get no scope)
    let own = ctx.is_none().then(|| gtk::gdk::Display::default().map(|d| d.app_launch_context().upcast::<gio::AppLaunchContext>())).flatten();
    let Some(c) = ctx.or(own.as_ref()) else { return launch(None) };
    let named = app_id.map(str::to_string);
    let handler = c.connect_launched(move |_, info, data| {
        let pid = gtk::glib::VariantDict::new(Some(data)).lookup_value("pid", None).and_then(|v| v.get::<i32>()).filter(|p| *p > 0);
        if let Some(pid) = pid {
            let id = info.id().map(|i| i.to_string()).or_else(|| named.clone()).unwrap_or_else(|| "app".into());
            move_to_app_scope(pid as u32, &id);
        }
    });
    let r = launch(Some(c));
    c.disconnect(handler);
    r
}

/// Every app the shell opens goes to a scope of its own in the person's `app.slice`, named as the freedesktop
/// convention asks (`app-<launcher>-<app id>-<pid>.scope`): the systemd-oomd watches that slice and, under memory
/// pressure, ends only the app that causes it — never the shell (in `session.slice`, kalango-shell.service) with every
/// app it opened, as when the apps lived in the shell's own cgroup. Asked to the person's systemd without waiting; a
/// process that already ended (a launcher that hands the file to a running app) only leaves a line on stderr. Only
/// the session's shell does it ([`session_shell`]).
pub fn move_to_app_scope(pid: u32, app_id: &str) {
    if !session_shell() {
        return;
    }
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else { return };
    let unit = app_scope_name(app_id, pid);
    bus.call(
        Some("org.freedesktop.systemd1"),
        "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager",
        "StartTransientUnit",
        Some(&app_scope_request(&unit, pid)),
        None,
        gio::DBusCallFlags::NO_AUTO_START,
        5000,
        gio::Cancellable::NONE,
        move |r| {
            if let Err(e) = r {
                eprintln!("kalango-shell: escopo do app {unit}: {e}");
            }
        },
    );
}

/// Whether this shell is the session's: kalango-shell.service under the person's systemd, as the image starts it. A
/// shell of the development sessions (`sessao/rodar.sh`, `isolada.sh`, `testar.sh`) runs inside the developer's own
/// session, whose systemd would take its apps out of that session and out of its memory cap: they stay where they are.
fn session_shell() -> bool {
    std::fs::read_to_string("/proc/self/cgroup").is_ok_and(|c| runs_as_shell_service(&c))
}

/// `/proc/self/cgroup` says the process is in a unit `kalango-shell.service`.
pub fn runs_as_shell_service(cgroup: &str) -> bool {
    cgroup.lines().filter_map(|l| l.strip_prefix("0::")).any(|p| p.trim_end().ends_with("/kalango-shell.service"))
}

/// `app-kalango-<app id>-<pid>.scope`, the id escaped as systemd escapes it ([`app_scope_unit`]).
pub fn app_scope_name(app_id: &str, pid: u32) -> String {
    app_scope_unit(app_id, &pid.to_string())
}

/// `app-kalango-<app id>-<tail>.scope` (the tail: a pid, or a random token when the pid is not known yet), the id
/// escaped as systemd escapes a unit name (`systemd-escape`: `-` is `\x2d`): xdg-desktop-portal reads the app's id
/// back from this name, unescaped, and knows the app by it (its permissions, who asks in a dialog).
fn app_scope_unit(app_id: &str, tail: &str) -> String {
    let id = app_id.trim_end_matches(".desktop");
    let id = if id.is_empty() { "app" } else { id };
    let mut escaped = String::new();
    for (i, b) in id.bytes().enumerate() {
        if b.is_ascii_alphanumeric() || b == b':' || b == b'_' || (b == b'.' && i > 0) {
            escaped.push(b as char);
        } else {
            escaped.push_str(&format!("\\x{b:02x}"));
        }
    }
    format!("app-kalango-{escaped}-{tail}.scope")
}

/// `argv` started in a scope of its own in `app.slice` from its first instruction, for what the shell starts in a
/// terminal tab (a shell, ssh): `systemd-run --user --scope` makes the scope and then becomes the program (the same
/// process), so what the program starts at once — a shell's rc files, say — is in the scope too, which a move after
/// the start would leave behind in the shell's cgroup. Only from the session's shell ([`session_shell`]) and with the
/// person's systemd answering where systemd-run reaches it ([`user_manager_answers`]); otherwise, or without
/// systemd-run, `argv` as it is: a systemd-run that cannot make the scope never starts the program.
pub fn in_app_scope(app_id: &str, argv: Vec<String>) -> Vec<String> {
    in_scope(argv, |token| app_scope_unit(app_id, token))
}

/// [`in_app_scope`] for what the shell starts without knowing which app it is: a terminal tab (whatever runs in it),
/// the mail app that `xdg-email` picks, the person's terminal. The scope, `kalango-<what>-<token>.scope`, gives
/// xdg-desktop-portal no app id (it reads one only from `app-…` names), as VTE's scope and the shell's unit gave none
/// before: an id there would be the shell's guess, and to the portal every program of a tab would be the Terminal
/// (who asks, in a dialog; whose choices it remembers).
pub fn in_unnamed_scope(what: &str, argv: Vec<String>) -> Vec<String> {
    in_scope(argv, |token| unnamed_scope_unit(what, token))
}

/// `kalango-<what>-<tail>.scope` (`what`: a word of the shell's, a unit name's letters).
fn unnamed_scope_unit(what: &str, tail: &str) -> String {
    format!("kalango-{what}-{tail}.scope")
}

/// `argv` through systemd-run in the scope that `unit` names from a random token, where the shell asks for scopes.
fn in_scope(argv: Vec<String>, unit: impl FnOnce(&str) -> String) -> Vec<String> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    if argv.is_empty() || !session_shell() || !user_manager_answers(runtime.as_deref()) {
        return argv;
    }
    let Some(run) = gtk::glib::find_program_in_path("systemd-run") else { return argv };
    let unit = unit(&gtk::glib::uuid_string_random().replace('-', ""));
    scope_command(&run.to_string_lossy(), &unit, argv)
}

/// What a terminal tab spawns through VTE: [`in_unnamed_scope`]'s command and the spawn flags. VTE puts each child in
/// a scope of its own in the slice of the program that spawns it (`vte-spawn-<uuid>.scope`, systemd.cc): with the
/// shell in `session.slice`, out of the systemd-oomd's watch. So when the command makes its own scope in `app.slice`,
/// VTE's is left out — two scopes asked for the same process, the last one asked would win. Otherwise (a development
/// session) VTE does as always.
pub fn terminal_command(argv: Vec<String>) -> (Vec<String>, gtk::glib::SpawnFlags) {
    let wrapped = in_unnamed_scope("aba", argv.clone());
    let own_scope = wrapped != argv;
    (wrapped, vte_spawn_flags(own_scope))
}

/// The spawn flags of a tab: VTE's own scope left out when the tab makes its own (`VTE_SPAWN_NO_SYSTEMD_SCOPE`, which
/// VTE reads from the spawn flags' high bits, vtepty.h).
pub fn vte_spawn_flags(own_scope: bool) -> gtk::glib::SpawnFlags {
    if own_scope {
        gtk::glib::SpawnFlags::from_bits_retain(vte4::ffi::VTE_SPAWN_NO_SYSTEMD_SCOPE as u32)
    } else {
        gtk::glib::SpawnFlags::DEFAULT
    }
}

/// The person's systemd listens where `systemd-run --user` reaches it first (`$XDG_RUNTIME_DIR/systemd/private`). The
/// session's shell is a unit of that same systemd: once it is up, it stays up as long as the shell.
pub fn user_manager_answers(runtime_dir: Option<&std::path::Path>) -> bool {
    use std::os::unix::fs::FileTypeExt;
    runtime_dir.and_then(|d| std::fs::metadata(d.join("systemd/private")).ok()).is_some_and(|m| m.file_type().is_socket())
}

/// A program the person sees as an app of its own (another system's tool, by its desktop id), as a `Command` to add
/// arguments to and start: in a scope of its own like a terminal tab ([`in_app_scope`]).
pub fn app_command(app_id: &str, program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    command_of(in_app_scope(app_id, vec![program.as_ref().to_string_lossy().into_owned()]))
}

/// [`app_command`] for a program that starts an app the shell does not know (`xdg-email` and the mail app it picks,
/// the person's terminal): in a scope that names no app ([`in_unnamed_scope`]).
pub fn program_command(what: &str, program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    command_of(in_unnamed_scope(what, vec![program.as_ref().to_string_lossy().into_owned()]))
}

/// Whether an app of this computer writes e-mails. `xdg-email` alone is not enough: it is in the image, which has no mail
/// app, and then it only fails.
pub fn can_email() -> bool {
    gio::AppInfo::default_for_uri_scheme("mailto").is_some()
}

/// A new e-mail with these files, in the person's mail app; when it does not open, a notice says so. (One that ends badly
/// long after is the mail app itself being closed: the e-mail had opened.)
pub fn send_by_email(files: &[PathBuf]) {
    let mut c = program_command("email", "xdg-email");
    for p in files {
        c.arg("--attach").arg(p);
    }
    c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    std::thread::spawn(move || {
        let start = std::time::Instant::now();
        let error = match c.status() {
            Ok(s) if s.success() || start.elapsed() > std::time::Duration::from_secs(30) => return,
            Ok(s) => format!("xdg-email: {s}"),
            Err(e) => format!("xdg-email: {e}"),
        };
        eprintln!("kalango-shell: {error}");
        gtk::glib::MainContext::default().invoke(|| {
            if let Some(s) = crate::shell_atual() {
                s.notificar(tr("Files"), tr("The e-mail did not open"), tr("Nothing was sent. Check the e-mail app in Settings › System › Default apps."));
            }
        });
    });
}

fn command_of(argv: Vec<String>) -> std::process::Command {
    let mut c = kalango_proc::command(&argv[0]);
    c.args(&argv[1..]);
    c
}

/// The command line of [`in_app_scope`]: the scope `unit` in `app.slice`, removed once the program ends (failed or
/// not), nothing said on the tab, and the arguments as they are (systemd-run would expand `${…}` in them otherwise).
pub fn scope_command(run: &str, unit: &str, argv: Vec<String>) -> Vec<String> {
    let mut a: Vec<String> =
        [run, "--user", "--scope", "--quiet", "--collect", "--expand-environment=no", "--slice=app.slice"].map(String::from).into();
    a.push(format!("--unit={unit}"));
    a.push("--".into());
    a.extend(argv);
    a
}

/// The arguments of `StartTransientUnit` (`(ssa(sv)a(sa(sv)))`) for the scope of `pid` in `app.slice`, removed by
/// systemd once the app ends (even when it failed).
pub fn app_scope_request(unit: &str, pid: u32) -> gtk::glib::Variant {
    use gtk::glib::Variant;
    let props: Vec<(String, Variant)> = vec![
        ("PIDs".into(), vec![pid].to_variant()),
        ("Slice".into(), "app.slice".to_variant()),
        ("CollectMode".into(), "inactive-or-failed".to_variant()),
    ];
    let aux: Vec<(String, Vec<(String, Variant)>)> = Vec::new();
    (unit.to_string(), "fail".to_string(), props, aux).to_variant()
}

/// The command line that starts an app's program with arguments of its own: its Exec without the field codes
/// (`%f`, `%U`…), then `args`, each quoted.
pub fn command_with_args(exec: &str, args: &[&str]) -> Result<String, String> {
    let argv = gtk::glib::shell_parse_argv(exec).map_err(|e| e.to_string())?;
    let words: Vec<String> = argv
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .filter(|a| !(a.len() == 2 && a.starts_with('%')))
        .chain(args.iter().map(|a| a.to_string()))
        .collect();
    if words.is_empty() {
        return Err("no Exec".into());
    }
    Ok(words.iter().map(|w| gtk::glib::shell_quote(w).to_string_lossy().into_owned()).collect::<Vec<_>>().join(" "))
}

/// Starts an app's program from its desktop entry with arguments of its own (a section of the app, for which the
/// entry has no action), as `launch_info` does.
pub fn launch_info_with_args(info: &gio::DesktopAppInfo, args: &[&str]) -> Result<(), String> {
    let exec = info.commandline().ok_or_else(|| "no Exec".to_string())?;
    let line = command_with_args(&exec.to_string_lossy(), args)?;
    // (the entry's startup notification kept: the launch context gives the app its activation token)
    let flags = if info.boolean("StartupNotify") { gio::AppInfoCreateFlags::SUPPORTS_STARTUP_NOTIFICATION } else { gio::AppInfoCreateFlags::NONE };
    let app = gio::AppInfo::create_from_commandline(&line, Some(&info.name()), flags).map_err(|e| e.to_string())?;
    let ctx = gtk::gdk::Display::default().map(|d| d.app_launch_context());
    // (as launch_info: what the shell preloaded does not pass on)
    if let Some(c) = &ctx {
        c.unsetenv("LD_PRELOAD");
        c.unsetenv("LD_AUDIT");
    }
    // (in its scope like every app: the app made from the command line has no id, the entry's names the scope)
    scoped_as(ctx.as_ref().map(|c| c.upcast_ref()), info.id().as_deref(), |c| app.launch(&[], c)).map_err(|e| e.to_string())
}

// ------------------------------------------------------------------ use (for "Sugeridos agora")

fn use_file() -> PathBuf {
    // XDG state dir ($XDG_STATE_HOME or ~/.local/state)
    std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).filter(|p| p.is_absolute())
        .unwrap_or_else(|| gtk::glib::home_dir().join(".local/state")).join("kalango/uso-apps.json")
}

/// Every launch: which app and when (local only, the last 500), so the grid can suggest what is usually opened now.
pub fn record_use(id: &str) {
    let mut v = uses();
    let now = gtk::glib::DateTime::now_local().map(|d| d.to_unix()).unwrap_or(0);
    v.push((id.to_string(), now));
    let start = v.len().saturating_sub(500);
    let list: Vec<serde_json::Value> = v[start..].iter().map(|(id, t)| serde_json::json!([id, t])).collect();
    let f = use_file();
    if let Some(d) = f.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = kalango_files::replace_state(&f, serde_json::Value::Array(list).to_string());
}

/// (app id, unix time) of each launch recorded, oldest first.
pub fn uses() -> Vec<(String, i64)> {
    std::fs::read_to_string(use_file()).ok().and_then(|t| serde_json::from_str::<Vec<serde_json::Value>>(&t).ok()).unwrap_or_default()
        .into_iter().filter_map(|x| Some((x[0].as_str()?.to_string(), x[1].as_i64()?))).collect()
}

thread_local! {
    /// the use record as last read, and when its file was written (the dock asks on every change of the windows)
    static USES_READ: std::cell::RefCell<Option<(std::time::SystemTime, Vec<(String, i64)>)>> = const { std::cell::RefCell::new(None) };
}

/// [`uses`], read again only when the file changed.
pub fn uses_cached() -> Vec<(String, i64)> {
    let Some(m) = std::fs::metadata(use_file()).and_then(|m| m.modified()).ok() else { return Vec::new() };
    USES_READ.with(|c| {
        if let Some((_, v)) = c.borrow().as_ref().filter(|(t, _)| *t == m) {
            return v.clone();
        }
        let v = uses();
        *c.borrow_mut() = Some((m, v.clone()));
        v
    })
}

/// The dock's "recent and suggested" apps (design "Dock e multitarefa"): those opened lately, newest first, and the one
/// usually opened around this hour (the grid's rule: the last 30 days, within an hour of it, at least twice) — leaving
/// out `skip` (the pinned and open ones) and what `known` does not know; at most `n`, the suggestion kept a place.
/// (app id, whether it is the suggestion).
pub fn pick_recent_and_suggested(uses: &[(String, i64)], skip: &[String], known: impl Fn(&str) -> bool, n: usize, now: i64, hour: i32,
    hour_of: impl Fn(i64) -> Option<i32>) -> Vec<(String, bool)> {
    let free = |id: &str| known(id) && !skip.iter().any(|s| s == id);
    let mut count: std::collections::HashMap<&str, usize> = Default::default();
    for (id, t) in uses.iter().filter(|(_, t)| now - t < 30 * 86400) {
        if hour_of(*t).is_some_and(|h| (h - hour).abs() <= 1) {
            *count.entry(id.as_str()).or_default() += 1;
        }
    }
    let mut usual: Vec<(&str, usize)> = count.into_iter().filter(|(id, c)| *c >= 2 && free(id)).collect();
    // (most launches first; the same count by name, so the choice does not change from one call to the next)
    usual.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    let suggestion = usual.first().map(|(id, _)| id.to_string());
    let room = n.saturating_sub(usize::from(suggestion.is_some()));
    let mut out: Vec<(String, bool)> = Vec::new();
    for (id, _) in uses.iter().rev() {
        if out.len() >= room {
            break;
        }
        if free(id) && Some(id) != suggestion.as_ref() && !out.iter().any(|(x, _)| x == id) {
            out.push((id.clone(), false));
        }
    }
    if let Some(sug) = suggestion.filter(|_| n > 0) {
        out.push((sug, true));
    }
    out
}

/// [`pick_recent_and_suggested`] now, from the use record.
pub fn recent_and_suggested(skip: &[String], known: impl Fn(&str) -> bool, n: usize) -> Vec<(String, bool)> {
    let agora = gtk::glib::DateTime::now_local().ok();
    let hour = agora.as_ref().map(|d| d.hour()).unwrap_or(12);
    let now = agora.as_ref().map(|d| d.to_unix()).unwrap_or(0);
    pick_recent_and_suggested(&uses_cached(), skip, known, n, now, hour, |t| gtk::glib::DateTime::from_unix_local(t).ok().map(|d| d.hour()))
}

/// The grid's category (design: Criação, Desenvolvimento, Internet, Sistema, IA) from the app's desktop categories.
pub fn categoria(app: &App) -> &'static str {
    let cats = app.info.categories().map(|c| c.to_string()).unwrap_or_default();
    let texto = format!("{} {} {}", app.nome, app.id, app.info.keywords().iter().map(|k| k.to_string()).collect::<Vec<_>>().join(" ")).to_lowercase();
    let ia = ["claude", "chatgpt", "llm", "lm studio", "ollama", "agente", "kalango-agente", " ia ", "inteligência artificial", "artificial intelligence"];
    if ia.iter().any(|w| texto.contains(w)) || cats.contains("ArtificialIntelligence") {
        return "ia";
    }
    let has = |c: &str| cats.split(';').any(|x| x == c);
    if has("Development") || has("IDE") || has("TerminalEmulator") {
        "desenvolvimento"
    } else if has("Graphics") || has("AudioVideo") || has("Audio") || has("Video") || has("Photography") || has("Office") {
        "criacao"
    } else if has("Network") || has("WebBrowser") || has("Email") || has("Chat") || has("InstantMessaging") {
        "internet"
    } else if has("System") || has("Settings") || has("Utility") || has("Monitor") || has("PackageManager") {
        "sistema"
    } else {
        "outros"
    }
}

/// Busca simples: começa com > palavra começa com > contém (nome, id e palavras-chave).
pub fn buscar<'a>(todos: &'a [App], q: &str) -> Vec<&'a App> {
    let q = q.trim().to_lowercase();
    if q.is_empty() {
        return vec![];
    }
    let mut v: Vec<(u8, &App)> = todos.iter().filter_map(|a| {
        let nome = a.nome.to_lowercase();
        let extra = format!("{} {} {}", a.id.to_lowercase(), a.info.keywords().iter().map(|k| k.to_lowercase()).collect::<Vec<_>>().join(" "),
            a.info.generic_name().map(|g| g.to_lowercase()).unwrap_or_default());
        let s = if nome.starts_with(&q) { 0 } else if nome.split_whitespace().any(|w| w.starts_with(&q)) { 1 } else if nome.contains(&q) { 2 } else if extra.contains(&q) { 3 } else { return None };
        Some((s, a))
    }).collect();
    v.sort_by_key(|(s, a)| (*s, a.nome.len()));
    v.into_iter().map(|(_, a)| a).take(8).collect()
}

#[cfg(test)]
mod dock_recent_tests {
    use super::pick_recent_and_suggested as pick;

    #[test]
    fn recent_newest_first_without_pinned_and_with_the_usual_one() {
        let h = 3600;
        // "c" opened at 9h on three days; "a", "b", "d" once each, "d" last; "p" is pinned
        let day = 86400;
        let now = 40 * day + 9 * h;
        let uses: Vec<(String, i64)> = vec![
            ("c".into(), 37 * day + 9 * h), ("c".into(), 38 * day + 9 * h), ("c".into(), 39 * day + 9 * h),
            ("a".into(), now - 300), ("p".into(), now - 200), ("b".into(), now - 100), ("d".into(), now - 50), ("zz".into(), now - 10),
        ];
        let hour_of = |t: i64| Some(((t % day) / h) as i32);
        let known = |id: &str| id != "zz";
        let skip = vec!["p".to_string()];
        assert_eq!(pick(&uses, &skip, known, 3, now, 9, hour_of),
            vec![("d".to_string(), false), ("b".to_string(), false), ("c".to_string(), true)]);
        // at another hour there is no suggestion: three recent ones
        assert_eq!(pick(&uses, &skip, known, 3, now + 6 * h, 15, hour_of).iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["d", "b", "a"]);
        assert!(pick(&uses, &skip, known, 0, now, 9, hour_of).is_empty());
    }
}

#[cfg(test)]
mod command_tests {
    use super::command_with_args;

    #[test]
    fn a_section_goes_after_the_program_without_field_codes() {
        // (each word quoted as the shell reads it back)
        assert_eq!(command_with_args("kalango-mind-app", &["--section", "review"]).unwrap(), "'kalango-mind-app' '--section' 'review'");
        assert_eq!(command_with_args("\"/opt/a b/app\" %U", &["--x"]).unwrap(), "'/opt/a b/app' '--x'");
        assert_eq!(command_with_args("env FOO=1 app %f", &[]).unwrap(), "'env' 'FOO=1' 'app'");
        assert!(command_with_args("", &["--x"]).is_err());
    }
}

#[cfg(test)]
mod tests_substituidos {
    use super::substituido;

    #[test]
    fn gnome_replaced_by_own() {
        let instalados: Vec<String> = ["os.kalango.Calculadora", "org.gnome.Calculator", "org.gnome.Terminal", "org.gnome.TextEditor"].map(String::from).to_vec();
        assert!(substituido("org.gnome.Calculator", &instalados));
        assert!(!substituido("os.kalango.Calculadora", &instalados));
        // (no own Terminal or Editor installed here: GNOME's stay)
        assert!(!substituido("org.gnome.Terminal", &instalados));
        assert!(!substituido("org.gnome.TextEditor", &instalados));
    }
}

#[cfg(test)]
mod service_tests {
    #[test]
    fn the_phone_service_is_not_an_app() {
        assert!(super::servico_do_sistema("org.kde.kdeconnect.app"));
        assert!(super::servico_do_sistema("kcm_kdeconnect"));
        assert!(!super::servico_do_sistema("org.kde.kdenlive"));
    }
}

#[cfg(test)]
mod icon_tests {
    #[test]
    fn icon_pixels_follow_the_scale() {
        assert_eq!(super::icon_pixels(48, 1.0), 48);
        assert_eq!(super::icon_pixels(48, 1.25), 60);
        assert_eq!(super::icon_pixels(24, 2.0), 48);
        assert_eq!(super::icon_pixels(0, 0.5), 1);
    }

    #[test]
    fn the_cache_lets_go_of_the_one_used_longest_ago() {
        let mut c = super::Lru::new(2);
        c.insert("a", 1);
        c.insert("b", 2);
        assert_eq!(c.get(&"a"), Some(1)); // "a" used now: "b" is the oldest
        c.insert("c", 3);
        assert_eq!(c.len(), 2);
        assert_eq!(c.get(&"b"), None);
        assert_eq!(c.get(&"a"), Some(1));
        assert_eq!(c.get(&"c"), Some(3));
        c.insert("c", 4); // the same key again replaces, nothing is let go
        assert_eq!((c.len(), c.get(&"a"), c.get(&"c")), (2, Some(1), Some(4)));
    }

    // The shell runs with LD_PRELOAD=libgtk4-layer-shell.so.0 (the image's script) and the apps it opens must not: kalangod
    // refuses the Remote for anything preloaded, and no app needs the shell's layer-shell library. A source check: the
    // launch itself needs a display and an installed app.
    #[test]
    fn what_the_shell_preloaded_does_not_pass_to_the_apps_it_opens() {
        let src = include_str!("apps.rs");
        let body = |name: &str| {
            let from = src.find(name).unwrap_or_else(|| panic!("{name}"));
            &src[from..from + src[from..].find("\n}\n").expect("end of the function")]
        };
        for (name, call_launch) in [("pub fn launch_info(", "info.launch("), ("pub fn launch_info_with_args(", "app.launch(")] {
            let start = body(name);
            let launch = start.find(call_launch).expect("the launch");
            for var in ["LD_PRELOAD", "LD_AUDIT"] {
                let call = start.find(&format!("unsetenv(\"{var}\")")).unwrap_or_else(|| panic!("{name} must unset {var}"));
                assert!(call < launch, "{var} is unset before the app is launched ({name})");
            }
        }
        // every app the shell opens starts there: the creative apps too, once kalangod made their permissions again
        assert!(body("pub fn abrir").contains("launch_info(&app.info, &[])"));
        assert!(include_str!("criativos.rs").contains("crate::apps::launch_info(&d, &files)"));
    }

    /// A creative app is opened only after kalangod checked its folders again (`criativos::open_creative` asks for
    /// `aplicar` before it starts the app), from every place the shell opens apps or files with an app. A source check:
    /// starting an app needs a display and an installed app.
    #[test]
    fn the_shell_opens_a_creative_app_only_after_kalangod_checked_its_folders() {
        let body = |src: &'static str, name: &str| {
            let from = src.find(name).unwrap_or_else(|| panic!("{name}"));
            &src[from..from + src[from..].find("\n}\n").expect("end of the function")]
        };
        let criativos = include_str!("criativos.rs");
        let open = body(criativos, "pub fn open_creative");
        assert!(open.find("check_before_opening(&i)").unwrap() < open.find("launch_info(&d, &files)").unwrap(), "kalangod first, then the app");
        let perms = body(criativos, "pub fn permissoes");
        assert!(perms.contains("\"acao\": \"aplicar\""), "{perms}");
        // the helpers send a creative app there before anything else starts it
        let apps = include_str!("apps.rs");
        for (f, check, start) in [
            ("pub fn abrir", "is_creative(&app.id)", "launch_info(&app.info"),
            ("pub fn launch_with", "creative_of(info)", "info.launch("),
            ("pub fn open_default", "default_creative_for(file)", "launch_default_for_uri("),
        ] {
            let b = body(apps, f);
            assert!(b.find(check).unwrap() < b.find(start).unwrap(), "{f}");
            assert!(b.contains("open_creative("), "{f}");
        }
        let opens = body(criativos, "fn check_before_opening");
        assert!(opens.contains("\"acao\": \"abrir\""), "{opens}");
        assert!(body(criativos, "pub fn refresh_permissions_at_start").contains("\"acao\": \"reaplicar\""));
        for (f, check) in [
            ("pub fn open_uri", "open_default(&f"),
            ("pub fn launch_file", "creative_for_type(&content_type)"),
            ("pub fn launch_file", "launch_info(&info"),
        ] {
            let b = body(apps, f);
            assert!(b.contains(check), "{f}");
        }
        // every launch gets a context, the display's when the caller has none: the scope comes from its `launched`
        assert!(body(apps, "fn scoped<T>").contains("scoped_as(ctx, None, launch)"));
        let sc = body(apps, "fn scoped_as<T>");
        assert!(sc.contains("app_launch_context()") && sc.contains("connect_launched"), "{sc}");
        // (the portal's "Abrir com" only where the portal would ask anyway: an app the portal starts stays in its cgroup)
        let lf = body(apps, "pub fn launch_file");
        let order = ["query_info_async(", "creative_for_type(", "remembered_choice(", "app_without_asking(", "creative_of(", "launch_info(&info", "ask_the_portal(&file"]
            .map(|s| lf.find(s));
        assert!(order.iter().all(Option::is_some) && order.is_sorted(), "{lf}");
        // (the file's type is read without holding the screen)
        assert!(!lf.contains(".query_info(") && !lf.contains("default_creative_for("), "{lf}");
        // a link no app opens goes to the portal (its "Abrir com" with the Central de Apps), not to GIO, which only fails
        let ou = body(apps, "pub fn open_uri");
        let order = ["open_default(&f", "no_app_opens(", "UriLauncher::new", "launch_default_for_uri("].map(|s| ou.find(s));
        assert!(order.iter().all(Option::is_some) && order.is_sorted(), "{ou}");
        assert!(body(apps, "fn ask_the_portal").contains("FileLauncher::new"));
        // every launch in this file goes through `scoped` (the portal's own launcher aside)
        let code = &apps[..apps.find("\n#[cfg(test)]\n").unwrap()];
        let launches: Vec<&str> = code.lines().filter(|l| l.contains(".launch(") || l.contains("launch_default_for_uri(")).collect();
        assert!(launches.len() >= 5, "{launches:?}");
        for l in launches {
            assert!(
                l.contains("scoped(") || l.contains("scoped_as(") || l.contains("FileLauncher::new") || l.contains("UriLauncher::new"),
                "a launch outside its scope: {l}"
            );
        }
        // and no other source file of the shell starts an app, a launcher or a file's or a URI's default app by itself:
        // every one goes through the helpers above (GTK's launchers ask the portal, which starts the app in its own
        // cgroup, outside its scope in app.slice)
        let mut dirs = vec![std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
        let mut seen = 0;
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let path = e.path();
                if path.is_dir() {
                    dirs.push(path);
                    continue;
                }
                if path.extension().is_none_or(|x| x != "rs") || path.ends_with("src/apps.rs") {
                    continue;
                }
                seen += 1;
                let src = std::fs::read_to_string(&path).unwrap();
                for bad in
                    [".launch(&[", "launch_default_for_uri(", "launch_uris", "FileLauncher::new", "launch_default_for_uri_async", "UriLauncher::new"]
                {
                    assert!(
                        !src.contains(bad),
                        "{} starts an app by itself ({bad}): use apps::launch_with, open_default, open_uri or launch_file",
                        path.display()
                    );
                }
            }
        }
        assert!(seen > 100, "only {seen} files looked at");
    }
}

#[cfg(test)]
mod app_scope_tests {
    use super::*;

    #[test]
    fn only_the_sessions_shell_moves_its_apps() {
        assert!(runs_as_shell_service("0::/user.slice/user-1000.slice/user@1000.service/session.slice/kalango-shell.service\n"));
        // a development session: the shell in the developer's terminal or a scope of theirs
        assert!(!runs_as_shell_service("0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-gnome-x-1.scope\n"));
        assert!(!runs_as_shell_service("0::/user.slice/user-1000.slice/session-2.scope\n"));
        assert!(!runs_as_shell_service("0::/user.slice/user-1000.slice/user@1000.service/app.slice/kalango-shell.service.d\n"));
        assert!(!runs_as_shell_service(""));
        // this test's own process is not the session's shell
        assert!(!session_shell());
    }

    #[test]
    fn a_file_opens_here_only_where_the_portal_would_not_ask() {
        let apps = |ids: &[&str]| ids.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let nothing = Remembered::default();
        let chosen = |app: &str, count: i32, threshold: i32| Remembered { app: Some(app.into()), count, threshold, always_ask: false };
        let open = |ct: &str, c: &[&str], d: Option<&str>, r: &Remembered| opens_without_asking(ct, &apps(c), d, r);
        // a folder: its default app, whatever was chosen before
        assert_eq!(open("inode/directory", &["files", "other"], Some("files"), &chosen("other", 3, 3)).as_deref(), Some("files"));
        // one candidate: it (the last chosen first, as the portal does)
        assert_eq!(open("text/plain", &["editor"], Some("editor"), &nothing).as_deref(), Some("editor"));
        assert_eq!(open("text/plain", &["editor"], None, &nothing).as_deref(), Some("editor"));
        // two editors and no choice made, or one made fewer times than the threshold: the system's "Abrir com" asks
        assert_eq!(open("text/plain", &["editor", "other"], Some("editor"), &nothing), None);
        assert_eq!(open("text/plain", &["editor", "other"], Some("editor"), &chosen("other", 2, 3)), None);
        // chosen as many times as the threshold ("Lembrar" writes it so): that app, not the type's default
        assert_eq!(open("text/plain", &["editor", "other"], Some("editor"), &chosen("other", 3, 3)).as_deref(), Some("other"));
        // "always ask", the type's or as a threshold: it asks even with one candidate
        assert_eq!(open("text/plain", &["editor"], Some("editor"), &Remembered { always_ask: true, ..nothing.clone() }), None);
        assert_eq!(open("text/plain", &["editor", "other"], None, &chosen("other", 5, i32::MAX)), None);
        // no app at all: the portal asks too
        assert_eq!(open("application/x-desconhecido", &[], None, &nothing), None);
    }

    #[test]
    fn the_portals_memory_reads_as_open_uri_reads_it() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let all = |_: &str| true;
        assert_eq!(Remembered::from_store(None, false, all), Remembered::default());
        let r = Remembered::from_store(Some(&s(&["other", "3", "3"])), false, all);
        assert_eq!(r, Remembered { app: Some("other".into()), count: 3, threshold: 3, always_ask: false });
        // a blank or missing threshold is the default; atoi's reading of the numbers
        assert_eq!(Remembered::from_store(Some(&s(&["other", "2", " "])), false, all).threshold, PORTAL_THRESHOLD);
        assert_eq!(Remembered::from_store(Some(&s(&["other", "2"])), false, all).threshold, PORTAL_THRESHOLD);
        assert_eq!(Remembered::from_store(Some(&s(&["other", " 4x", "x"])), true, all), Remembered { app: Some("other".into()), count: 4, threshold: 0, always_ask: true });
        // an app no longer installed is no choice, as app_exists says in the portal
        assert_eq!(Remembered::from_store(Some(&s(&["gone", "9", "3"])), false, |a| a != "gone").app, None);
        // too short an entry: nothing remembered
        assert_eq!(Remembered::from_store(Some(&s(&["other"])), false, all), Remembered::default());
    }

    #[test]
    fn a_link_no_app_opens_goes_to_the_portal() {
        let browser = |s: &str| matches!(s, "https" | "http" | "mailto");
        assert!(!no_app_opens("https://kalangoos.com/comunidade", browser));
        assert!(!no_app_opens("mailto:alguem@exemplo.com", browser));
        // (no browser yet: the portal's "Abrir com", which offers the Central de Apps)
        assert!(no_app_opens("https://kalangoos.com/comunidade", |_| false));
        assert!(no_app_opens("magnet:?xt=urn:btih:0", browser));
        assert!(no_app_opens("não é um link", browser));
    }

    #[test]
    fn a_tab_outside_the_session_keeps_vtes_own_scope() {
        // (a test is not kalango-shell.service: the command as it is, and VTE does as always)
        let (argv, flags) = terminal_command(vec!["/bin/bash".into()]);
        assert_eq!(argv, vec!["/bin/bash".to_string()]);
        assert_eq!(flags, gtk::glib::SpawnFlags::DEFAULT);
        assert_eq!(vte4::ffi::VTE_SPAWN_NO_SYSTEMD_SCOPE, 1 << 26, "vtepty.h's value");
        // (in the session: the tab's own scope, and VTE's left out)
        assert_eq!(vte_spawn_flags(true).bits(), 1 << 26);
        assert_eq!(vte_spawn_flags(false), gtk::glib::SpawnFlags::DEFAULT);
    }

    #[test]
    fn a_scope_is_asked_for_only_where_systemd_answers() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!user_manager_answers(None));
        assert!(!user_manager_answers(Some(dir.path())));
        std::fs::create_dir(dir.path().join("systemd")).unwrap();
        // a file where the socket should be is no systemd
        std::fs::write(dir.path().join("systemd/private"), b"").unwrap();
        assert!(!user_manager_answers(Some(dir.path())));
        std::fs::remove_file(dir.path().join("systemd/private")).unwrap();
        let _listening = std::os::unix::net::UnixListener::bind(dir.path().join("systemd/private")).unwrap();
        assert!(user_manager_answers(Some(dir.path())));
    }

    /// Every program the shell starts for the person goes to a scope of its own: the terminal tabs and splits (the SFTP
    /// helper aside: it lives as long as its tab's connection, a part of the tab), and the apps started by name.
    #[test]
    fn every_tab_and_every_app_by_name_starts_in_its_scope() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut spawns = 0;
        for e in std::fs::read_dir(&src).unwrap().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.starts_with("terminal") || name == "terminal_sftp.rs" || !name.ends_with(".rs") {
                continue;
            }
            let s = std::fs::read_to_string(e.path()).unwrap();
            let code = &s[..s.find("\n#[cfg(test)]\n").unwrap_or(s.len())];
            for (at, _) in code.match_indices(".spawn_async(") {
                let fn_start = code[..at].rfind("fn ").unwrap();
                let call = &code[at..at + code[at..].find("|| {}").unwrap()];
                spawns += 1;
                assert!(code[fn_start..at].contains("terminal_command("), "{name}: a spawn outside its scope at byte {at}");
                // (VTE's own scope left out: it would ask for the same process, in the shell's slice)
                assert!(call.contains(", flags,"), "{name}: a spawn with flags other than terminal_command's at byte {at}");
            }
        }
        assert!(spawns >= 3, "only {spawns} spawns in the terminal");
        let mut dirs = vec![src];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let path = e.path();
                if path.is_dir() {
                    dirs.push(path);
                    continue;
                }
                // (this file: app_command itself, and these very words. The list is of the programs the shell starts
                // by name today: it keeps those in their scopes, it cannot find a new one written another way)
                if path.extension().is_none_or(|x| x != "rs") || path.ends_with("src/apps.rs") {
                    continue;
                }
                let s = std::fs::read_to_string(&path).unwrap();
                for app in [
                    "kalango_proc::command(\"xdg-email\")",
                    "kalango_proc::command(\"gnome-calendar\")",
                    "kalango_proc::command(\"gnome-control-center\")",
                    "kalango_proc::command(\"gnome-software\")",
                    "kalango_proc::command(t)",
                    "kalango_proc::command(&t)",
                    "kalango_proc::command(&bin).spawn()",
                ] {
                    assert!(!s.contains(app), "{}: {app} starts an app outside a scope: apps::app_command", path.display());
                }
                // (and a program that does not say which app it starts gives the portal no app id: program_command)
                for guess in ["app_command(\"xdg-email\"", "app_command(\"terminal\"", "app_command(t, t)", "app_command(&t, &t)"] {
                    assert!(!s.contains(guess), "{}: {guess} names an app the shell does not know: apps::program_command", path.display());
                }
            }
        }
        assert!(include_str!("terminal_ssh.rs").contains("in_app_scope(\"os.kalango.Remote\""));
    }

    #[test]
    fn a_terminal_tab_starts_inside_its_scope() {
        let argv = vec!["/bin/bash".to_string(), "--rcfile".into(), "/x/${HOME}/bashrc".into()];
        assert_eq!(
            scope_command("/usr/bin/systemd-run", &unnamed_scope_unit("aba", "abc123"), argv.clone()),
            [
                "/usr/bin/systemd-run",
                "--user",
                "--scope",
                "--quiet",
                "--collect",
                "--expand-environment=no",
                "--slice=app.slice",
                "--unit=kalango-aba-abc123.scope",
                "--",
                "/bin/bash",
                "--rcfile",
                "/x/${HOME}/bashrc",
            ]
        );
        // outside the session's shell (this test, a development session): as it is
        assert_eq!(in_unnamed_scope("aba", argv.clone()), argv);
        assert!(in_unnamed_scope("aba", Vec::new()).is_empty());
        assert_eq!(in_app_scope("os.kalango.Remote", argv.clone()), argv);
    }

    /// A tab runs whatever the person runs in it, and `xdg-email` or a terminal of the person's start an app the shell
    /// does not know: their scopes give xdg-desktop-portal no app id, as before (VTE's scope, the shell's unit).
    #[test]
    fn a_tab_or_a_program_of_an_unknown_app_names_no_app_to_the_portal() {
        for (what, tail) in [("aba", "abc123"), ("email", "4242"), ("terminal", "x9")] {
            let unit = unnamed_scope_unit(what, tail);
            assert_eq!(unit, format!("kalango-{what}-{tail}.scope"));
            // (the portal reads an id only from app-<launcher>-<id>-<random>.scope)
            assert!(!unit.starts_with("app-"), "{unit}");
        }
        let src = include_str!("apps.rs");
        let tab = &src[src.find("pub fn terminal_command").unwrap()..];
        assert!(tab[..tab.find("\n}\n").unwrap()].contains("in_unnamed_scope(\"aba\""), "a tab's scope names no app");
    }

    #[test]
    fn each_app_gets_a_scope_named_by_its_id_and_pid() {
        assert_eq!(app_scope_name("os.kalango.Mind.desktop", 4242), "app-kalango-os.kalango.Mind-4242.scope");
        assert_eq!(app_scope_name("org.mozilla.firefox", 7), "app-kalango-org.mozilla.firefox-7.scope");
        // escaped as systemd-escape does: a '-' inside the id, spaces, '/', a leading '.', anything outside ASCII
        assert_eq!(app_scope_name("google-chrome", 3), "app-kalango-google\\x2dchrome-3.scope");
        assert_eq!(app_scope_name("meu app/ção", 9), "app-kalango-meu\\x20app\\x2f\\xc3\\xa7\\xc3\\xa3o-9.scope");
        assert_eq!(app_scope_name(".x", 2), "app-kalango-\\x2ex-2.scope");
        assert_eq!(app_scope_name("", 1), "app-kalango-app-1.scope");
        // and read back as xdg-desktop-portal reads it (its expression for app-<launcher>-<id>-<random>.scope, then
        // the unescape): the same id, hyphens included
        for id in ["google-chrome", "os.kalango.Mind", "org.gnome.Evolution-alarm-notify", "meu app/ção"] {
            for tail in ["4242".to_string(), gtk::glib::uuid_string_random().replace('-', "")] {
                let unit = app_scope_unit(id, &tail);
                let inner = unit.strip_prefix("app-kalango-").and_then(|u| u.strip_suffix(&format!("-{tail}.scope"))).unwrap();
                assert!(!inner.contains('-'), "{unit}: the portal's expression would cut the id at a '-'");
                let mut bytes = Vec::new();
                let mut rest = inner.as_bytes();
                while let Some((&b, tail)) = rest.split_first() {
                    if b == b'\\' && tail.first() == Some(&b'x') {
                        bytes.push(u8::from_str_radix(std::str::from_utf8(&tail[1..3]).unwrap(), 16).unwrap());
                        rest = &tail[3..];
                    } else {
                        bytes.push(b);
                        rest = tail;
                    }
                }
                assert_eq!(String::from_utf8(bytes).unwrap(), id, "{unit}");
            }
        }
    }

    #[test]
    fn the_scope_request_has_systemds_signature_and_puts_the_pid_in_app_slice() {
        let v = app_scope_request("app-kalango-x-5.scope", 5);
        assert_eq!(v.type_().as_str(), "(ssa(sv)a(sa(sv)))");
        assert_eq!(v.child_value(0).get::<String>().as_deref(), Some("app-kalango-x-5.scope"));
        assert_eq!(v.child_value(1).get::<String>().as_deref(), Some("fail"));
        let props = v.child_value(2);
        let find = |k: &str| {
            (0..props.n_children())
                .map(|i| props.child_value(i))
                .find(|p| p.child_value(0).get::<String>().as_deref() == Some(k))
                .map(|p| p.child_value(1).as_variant().unwrap())
        };
        assert_eq!(find("PIDs").and_then(|v| v.get::<Vec<u32>>()), Some(vec![5]));
        assert_eq!(find("Slice").and_then(|v| v.get::<String>()).as_deref(), Some("app.slice"));
        assert_eq!(v.child_value(3).n_children(), 0);
    }
}
