//! Screen tests against the design's golds (`testes/design/<variant>.png` and `.json`: a frame of the FigCraft file of
//! kalangoos/design exported at 1x, with the place of each layer). A widget is drawn alone, as GTK draws it on screen,
//! and compared with the gold: where its parts are (the layers' boxes) and how many pixels differ.
//!
//! They need a display (KALANGO_TESTE_GTK=1, an Xvfb) and run one per process, as every GTK test here:
//! `Xvfb :121 & KALANGO_TESTE_GTK=1 DISPLAY=:121 GDK_BACKEND=x11 WAYLAND_DISPLAY= cargo test -p kalango-shell --bin
//! kalango-shell -- --test-threads=1 the_card_matches_the_design`. The captures, side by side with the gold, go to
//! `$KALANGO_CAPTURAS` (or the test's own folder).

use gtk::prelude::*;
use gtk::{gdk, glib};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

/// The person's own files a test of these screens could touch by mistake (the default apps, the portal's permission
/// store, the Mind's store), with when each last changed: the same at the test's end, or it leaked.
static REAL_FILES: Mutex<Vec<(PathBuf, Option<SystemTime>)>> = Mutex::new(Vec::new());

fn when_changed(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// Straight (not premultiplied) RGBA pixels.
pub struct Image {
    pub w: usize,
    pub h: usize,
    pub px: Vec<[u8; 4]>,
}

/// A layer of the gold: its box relative to the frame.
#[derive(Clone, Debug)]
pub struct Node {
    pub name: String,
    pub kind: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

pub fn gold_dir() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/testes/design"))
}

/// The layers of a gold, in the file's order.
pub fn nodes(variant: &str) -> Vec<Node> {
    let text = std::fs::read_to_string(gold_dir().join(format!("{variant}.json"))).expect("the gold's JSON");
    let v: serde_json::Value = serde_json::from_str(&text).expect("JSON");
    v["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .map(|n| Node {
            name: n["name"].as_str().unwrap_or("").to_string(),
            kind: n["type"].as_str().unwrap_or("").to_string(),
            x: n["x"].as_f64().unwrap_or(0.0),
            y: n["y"].as_f64().unwrap_or(0.0),
            w: n["w"].as_f64().unwrap_or(0.0),
            h: n["h"].as_f64().unwrap_or(0.0),
        })
        .collect()
}

/// The first layer of a kind with that name.
pub fn node<'a>(nodes: &'a [Node], name: &str, kind: &str) -> &'a Node {
    nodes.iter().find(|n| n.name == name && n.kind == kind).unwrap_or_else(|| panic!("the gold has no {kind} «{name}»"))
}

/// A GTK test's own world: XDG folders, HOME and fonts of its own (Inter found where the system's fontconfig finds
/// it, only read), Portuguese, the shell's style sheet in the dark theme. None: KALANGO_TESTE_GTK not set (the test is skipped).
pub fn isolated(name: &str) -> Option<PathBuf> {
    if !crate::gtk_test::wanted() {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("kalango-ouro-{name}-{}", std::process::id()));
    for d in ["config", "data/applications", "share", "etc", "cache", "state", "home", "fc", "run"] {
        std::fs::create_dir_all(dir.join(d)).unwrap();
    }
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.join("run"), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    // (asked before the environment changes: where Inter is for the person's fontconfig)
    let inter = kalango_proc::command("fc-match")
        .args(["-f", "%{file}", "Inter"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .filter(|f| f.contains("Inter"))
        .and_then(|f| Path::new(&f).parent().map(Path::to_path_buf));
    let fonts = format!(
        "<?xml version=\"1.0\"?>\n<!DOCTYPE fontconfig SYSTEM \"fonts.dtd\">\n<fontconfig>\n<include ignore_missing=\"yes\">/etc/fonts/fonts.conf</include>\n{}<cachedir>{}</cachedir>\n</fontconfig>\n",
        inter.map(|d| format!("<dir>{}</dir>\n", d.display())).unwrap_or_default(), dir.join("fc").display());
    std::fs::write(dir.join("fonts.conf"), fonts).unwrap();
    // (the person's home, before the test's takes its place)
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let files = [".config/mimeapps.list", ".local/share/applications/mimeapps.list", ".local/share/flatpak/db", ".local/share/kalango/mind"];
        *REAL_FILES.lock().unwrap() = files.iter().map(|f| (home.join(f), when_changed(&home.join(f)))).collect();
    }
    // (GTK has not started in this process yet: one GTK test per process)
    for (k, v) in [
        ("LANGUAGE", "pt_BR".into()),
        ("HOME", dir.join("home")),
        ("XDG_CONFIG_HOME", dir.join("config")),
        ("XDG_DATA_HOME", dir.join("data")),
        ("XDG_CACHE_HOME", dir.join("cache")),
        ("XDG_STATE_HOME", dir.join("state")),
        ("XDG_CONFIG_DIRS", dir.join("etc")),
        ("XDG_DATA_DIRS", PathBuf::from(format!("{}:/usr/local/share:/usr/share", dir.join("share").display()))),
        ("FONTCONFIG_FILE", dir.join("fonts.conf")),
        ("XDG_CURRENT_DESKTOP", "KalangoOS".into()),
        ("GSK_RENDERER", "cairo".into()),
        ("XDG_RUNTIME_DIR", dir.join("run")),
        // the theme leaves the desktop's settings alone (it writes color-scheme outside the development session)
        ("KALANGO_SHELL_DEV", "1".into()),
        ("GSETTINGS_BACKEND", "memory".into()),
    ] {
        std::env::set_var(k, v);
    }
    assert!(crate::gtk_test::started());
    crate::tema::iniciar(&gdk::Display::default().unwrap());
    Some(dir)
}

/// Runs GTK's loop for a while (layout, the style, the textures).
pub fn run(ms: u64) {
    let ctx = glib::MainContext::default();
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        ctx.iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn from_texture(t: &gdk::Texture) -> Image {
    let (w, h) = (t.width() as usize, t.height() as usize);
    let mut data = vec![0u8; w * h * 4];
    // (GDK's default memory format: B8G8R8A8, premultiplied)
    t.download(&mut data, w * 4);
    let px = data
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| {
            let a = u32::from(p[3]);
            let un = |c: u8| (u32::from(c) * 255 + a / 2).checked_div(a).map_or(0, |v| v.min(255) as u8);
            [un(p[2]), un(p[1]), un(p[0]), p[3]]
        })
        .collect();
    Image { w, h, px }
}

/// A widget's border box in its own coordinates (GTK's `width()` is the content box, without padding and border).
fn border_box(w: &impl IsA<gtk::Widget>) -> gtk::graphene::Rect {
    w.compute_bounds(w).expect("laid out")
}

/// The widget's size on screen: its border box, as the design measures a frame.
pub fn size(w: &impl IsA<gtk::Widget>) -> (i32, i32) {
    let b = border_box(w);
    (b.width().round() as i32, b.height().round() as i32)
}

/// The widget drawn alone (its own background and border, not the window's), at 1x.
pub fn render(window: &gtk::Window, widget: &impl IsA<gtk::Widget>) -> Image {
    let (w, h) = size(widget);
    let paintable = gtk::WidgetPaintable::new(Some(widget));
    let snap = gtk::Snapshot::new();
    paintable.snapshot(&snap, w as f64, h as f64);
    let node = snap.to_node().expect("something drawn");
    let renderer = window.renderer().expect("the window's renderer");
    from_texture(&renderer.render_texture(&node, Some(&gtk::graphene::Rect::new(0.0, 0.0, w as f32, h as f32))))
}

pub fn load(path: &Path) -> Image {
    from_texture(&gdk::Texture::from_filename(path).unwrap_or_else(|e| panic!("{}: {e}", path.display())))
}

/// Over a backdrop (the dimmed desktop under a dialog): the colours the eye sees.
fn over(p: [u8; 4], bg: [u8; 3]) -> [u8; 3] {
    let a = p[3] as f64 / 255.0;
    [0, 1, 2].map(|i| (p[i] as f64 * a + bg[i] as f64 * (1.0 - a)).round() as u8)
}

/// How far two pictures are: the share of pixels whose colour differs by more than `tolerance` on some channel, and
/// the mean difference (0–255), over a backdrop, outside the `masks` (x, y, w, h).
pub struct Diff {
    pub differing: f64,
    pub mean: f64,
}

pub fn diff(a: &Image, b: &Image, bg: [u8; 3], tolerance: u8, masks: &[(usize, usize, usize, usize)]) -> Diff {
    // (over the part both have: a size that differs is a check of its own)
    let (mut n, mut differing, mut sum) = (0usize, 0usize, 0f64);
    for y in 0..a.h.min(b.h) {
        for x in 0..a.w.min(b.w) {
            if masks.iter().any(|(mx, my, mw, mh)| x >= *mx && x < mx + mw && y >= *my && y < my + mh) {
                continue;
            }
            let (p, q) = (over(a.px[y * a.w + x], bg), over(b.px[y * b.w + x], bg));
            let d = (0..3).map(|i| p[i].abs_diff(q[i])).max().unwrap_or(0);
            n += 1;
            sum += d as f64;
            if d > tolerance {
                differing += 1;
            }
        }
    }
    Diff { differing: differing as f64 / n.max(1) as f64, mean: sum / n.max(1) as f64 }
}

/// The mean colour of a box (over the backdrop): to check fills (the chosen row, the buttons) by value.
pub fn mean_colour(a: &Image, bg: [u8; 3], (x0, y0, w, h): (usize, usize, usize, usize)) -> [f64; 3] {
    let mut s = [0f64; 3];
    for y in y0..(y0 + h).min(a.h) {
        for x in x0..(x0 + w).min(a.w) {
            let p = over(a.px[y * a.w + x], bg);
            for i in 0..3 {
                s[i] += p[i] as f64;
            }
        }
    }
    let n = (w * h).max(1) as f64;
    s.map(|v| v / n)
}

/// Where a text is inked inside a box (x0, y0, x1, y1, inclusive): the pixels far from the box's commonest colour (its
/// background), over the backdrop.
pub fn ink(a: &Image, bg: [u8; 3], (bx, by, bw, bh): (usize, usize, usize, usize)) -> Option<(usize, usize, usize, usize)> {
    let (x1, y1) = ((bx + bw).min(a.w), (by + bh).min(a.h));
    let mut counts: std::collections::HashMap<[u8; 3], usize> = std::collections::HashMap::new();
    for y in by..y1 {
        for x in bx..x1 {
            *counts.entry(over(a.px[y * a.w + x], bg)).or_default() += 1;
        }
    }
    let ground = counts.into_iter().max_by_key(|(_, n)| *n)?.0;
    let mut b: Option<(usize, usize, usize, usize)> = None;
    for y in by..y1 {
        for x in bx..x1 {
            let p = over(a.px[y * a.w + x], bg);
            if (0..3).map(|i| p[i].abs_diff(ground[i])).max().unwrap_or(0) > 60 {
                b = Some(match b {
                    None => (x, y, x, y),
                    Some((l, t, r, d)) => (l.min(x), t.min(y), r.max(x), d.max(y)),
                });
            }
        }
    }
    b
}

/// The texts' boxes of a gold, a little larger (where a text drawn by Pango may reach), to leave them out of the
/// pixel comparison: each text is compared by where it is inked instead.
pub fn text_boxes(nodes: &[Node], pad: usize) -> Vec<(usize, usize, usize, usize)> {
    nodes
        .iter()
        .filter(|n| n.kind == "text")
        .map(|n| {
            let (x, y) = ((n.x.floor() as usize).saturating_sub(pad), (n.y.floor() as usize).saturating_sub(pad));
            (x, y, n.w.ceil() as usize + 2 * pad, n.h.ceil() as usize + 2 * pad)
        })
        .collect()
}

/// The capture, the gold and where they differ (in red), side by side, as a PNG.
pub fn side_by_side(a: &Image, b: &Image, bg: [u8; 3], path: &Path) {
    let (w, h) = (a.w.max(b.w), a.h.max(b.h));
    let gap = 8;
    let (tw, th) = (w * 3 + gap * 2, h);
    let mut out = vec![[40u8, 40, 48]; tw * th];
    let px = |img: &Image, x: usize, y: usize| if x < img.w && y < img.h { over(img.px[y * img.w + x], bg) } else { bg };
    for y in 0..h {
        for x in 0..w {
            let (p, q) = (px(a, x, y), px(b, x, y));
            out[y * tw + x] = p;
            out[y * tw + w + gap + x] = q;
            let d = (0..3).map(|i| p[i].abs_diff(q[i])).max().unwrap_or(0);
            out[y * tw + 2 * (w + gap) + x] = if d > 40 { [239, 162, 166] } else { [p[0] / 3, p[1] / 3, p[2] / 3] };
        }
    }
    let bytes: Vec<u8> = out.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect();
    let t = gdk::MemoryTexture::new(tw as i32, th as i32, gdk::MemoryFormat::R8g8b8a8, &glib::Bytes::from_owned(bytes), tw * 4);
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    t.save_to_png(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
}

/// The test's folders taken away at its end, after checking nothing of the person's changed; its captures stay (in `KALANGO_CAPTURAS`, or in the test's own
/// `capturas`, the only thing then left of it).
pub fn clean(dir: &Path) {
    for (p, before) in REAL_FILES.lock().unwrap().iter() {
        assert_eq!(when_changed(p), *before, "the test touched the person's {}", p.display());
    }
    let own = std::env::var_os("KALANGO_CAPTURAS").is_none();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if !(own && e.file_name() == "capturas") {
            let _ = std::fs::remove_dir_all(e.path()).or_else(|_| std::fs::remove_file(e.path()));
        }
    }
    if !own {
        let _ = std::fs::remove_dir(dir);
    }
}

/// Where the captures go: `$KALANGO_CAPTURAS`, or the test's own folder.
pub fn captures(dir: &Path) -> PathBuf {
    std::env::var_os("KALANGO_CAPTURAS").map(PathBuf::from).unwrap_or_else(|| dir.join("capturas"))
}

/// A widget's border box inside another's (x, y, w, h), from the other's top-left corner.
pub fn bounds(w: &impl IsA<gtk::Widget>, root: &impl IsA<gtk::Widget>) -> (f64, f64, f64, f64) {
    let (b, r) = (w.compute_bounds(root).expect("laid out"), border_box(root));
    ((b.x() - r.x()) as f64, (b.y() - r.y()) as f64, b.width() as f64, b.height() as f64)
}

/// The comparisons of a test, all made before it fails (so every difference shows at once, with the captures written).
#[derive(Default)]
pub struct Checks(std::cell::RefCell<Vec<String>>);

impl Checks {
    fn record(&self, ok: bool, line: String) {
        eprintln!("{} {line}", if ok { "  ok" } else { "FALHA" });
        if !ok {
            self.0.borrow_mut().push(line);
        }
    }

    /// The widget's box is the layer's, within `tol` px (`size`: its width and height too; the width, which a text may
    /// set, within `stretch` of it too).
    pub fn at(&self, what: &str, got: (f64, f64, f64, f64), want: &Node, tol: f64, stretch: f64, size: bool) {
        let ok = (got.0 - want.x).abs() <= tol
            && (got.1 - want.y).abs() <= tol
            && (!size || ((got.2 - want.w).abs() <= tol.max(want.w * stretch) && (got.3 - want.h).abs() <= tol));
        self.record(ok, format!("{what}: on screen {got:?}, in the design ({}, {}, {}, {})", want.x, want.y, want.w, want.h));
    }

    /// Each text of the gold is inked where the capture inks it: its edges within `tol` px (a text wider, narrower,
    /// moved or missing shows here). `skip`: texts the test does not draw as the design (who asked, with no icon).
    /// `stretch`: how much longer or shorter a line may be (a share of its length).
    pub fn texts(&self, variant: &str, shot: &Image, gold: &Image, bg: [u8; 3], nodes: &[Node], tol: usize, stretch: f64, skip: &[&str]) {
        for n in nodes.iter().filter(|n| n.kind == "text" && !skip.contains(&n.name.as_str())) {
            let pad = 6usize;
            // (its own line box: the line above may hang a descender into a larger one)
            let region = ((n.x.floor() as usize).saturating_sub(pad), n.y.round() as usize, n.w.ceil() as usize + 2 * pad, n.h.round() as usize);
            let (a, b) = (ink(shot, bg, region), ink(gold, bg, region));
            let ok = match (a, b) {
                (Some(a), Some(b)) => {
                    // (along the line, a share of its length: two engines lay a long line out a little apart)
                    let along = tol.max(((b.2 - b.0) as f64 * stretch).round() as usize);
                    a.0.abs_diff(b.0) <= tol && a.1.abs_diff(b.1) <= tol && a.2.abs_diff(b.2) <= along && a.3.abs_diff(b.3) <= tol
                }
                _ => false,
            };
            self.record(ok, format!("{variant}: text «{}» inked at {a:?}, in the design {b:?}", n.name));
        }
    }

    pub fn that(&self, ok: bool, line: String) {
        self.record(ok, line);
    }

    pub fn finish(self) {
        let failed = self.0.into_inner();
        assert!(failed.is_empty(), "{} differences from the design:\n{}", failed.len(), failed.join("\n"));
    }
}
