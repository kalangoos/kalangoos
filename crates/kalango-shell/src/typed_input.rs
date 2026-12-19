//! What the person typed herself in a field that sends a request to an agent, and what came from elsewhere. Only a
//! character one of her keys wrote is hers: a paste (the keys, the menu, a middle click), a dropped text, the app's own
//! text (a conversation opened again, a suggestion, history), an undo or redo, a completion and an input method's
//! whole word are not. The agent takes only her text as her own words (`kalango-agente` request.rs: once a conversation
//! read from outside, a value that is not hers is asked to her), so a page's or a note's words never pass for hers.

use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// The tag a composer puts on what did not come from the person's keys (no look of its own).
pub const PASTED_TAG: &str = "colado";

thread_local! {
    /// While the app puts a text in (`Putting`): whether it is hers though no key wrote it. None: her keys decide.
    static HERS: Cell<Option<bool>> = const { Cell::new(None) };
    /// Goes up whenever an agent's session may have begun: one the shell heard of, or kalangod lost (`Listening`).
    static SESSIONS_MET: Cell<u64> = const { Cell::new(0) };
    /// Whether an agent controls the screen, as the shell last heard from kalangod (`agent_controls`).
    static AGENT_CONTROLS: Cell<bool> = const { Cell::new(false) };
    /// What each watched field does when an agent's control begins (false once the field is gone).
    static ON_CONTROL: RefCell<Vec<Box<dyn Fn() -> bool>>> = RefCell::new(Vec::new());
    /// How many screen sessions kalangod said had begun, in the last state the fields heard (`sessions_heard`): every
    /// session up to it has marked the fields (`agent_controls`). None until one is heard, and when the shell lost
    /// kalangod (a new kalangod counts from zero again).
    static SESSIONS_HEARD: Cell<Option<u64>> = const { Cell::new(None) };
    /// Test help: kalangod's answer at a send, as `servicos::kalangod_rpc_reached` gives it (unset: the tests have no
    /// kalangod, and no session).
    #[cfg(test)]
    pub(crate) static KALANGOD_SAYS: RefCell<Option<Option<Result<serde_json::Value, String>>>> = const { RefCell::new(None) };
}

/// The count of sessions in kalangod's state the fields just heard (`agent_screen::tell_fields`, after it marked them),
/// or None when the shell lost kalangod.
pub fn sessions_heard(count: Option<u64>) {
    if count.is_none() {
        SESSIONS_MET.set(SESSIONS_MET.get() + 1);
    }
    SESSIONS_HEARD.set(count);
}

/// An agent's screen session began (`true`) or ended (`false`), as kalangod told the shell (`agent_screen`). An agent
/// types through a virtual keyboard, whose keys reach the shell as any key does: while a session lasts no key counts
/// as hers, and when one begins whatever the fields hold stops being hers (it may have typed before the shell heard).
pub fn agent_controls(active: bool) {
    let was = AGENT_CONTROLS.replace(active);
    if active && !was {
        SESSIONS_MET.set(SESSIONS_MET.get() + 1);
        ON_CONTROL.with(|l| l.borrow_mut().retain(|mark| mark()));
    }
}

/// kalangod's answer about the screen session, at a send: whether an agent may have typed what is sent. It may unless
/// kalangod says, plainly, that no session lasts (`"ativa": false`) and that as many have begun as the fields last heard
/// (`heard`, `"sessoes"`): a session that began and ended since then (the shell hears of one a moment later) marked
/// nothing yet. kalangod out of reach (`None`), an answer that does not come in time, an error, an answer without
/// those fields and a field heard of no count: it may (the request is not hers; the person's words are asked again).
fn session_from_answer(answer: Option<Result<serde_json::Value, String>>, heard: Option<u64>) -> bool {
    match answer {
        Some(Ok(v)) => v.get("ativa") != Some(&serde_json::Value::Bool(false)) || heard.is_none() || v.get("sessoes").and_then(serde_json::Value::as_u64) != heard,
        // (fails closed: no answer, or an error, is never "no session")
        None | Some(Err(_)) => true,
    }
}

/// Whether an agent may be typing now, or may have typed since the fields last heard of its sessions, asked when a
/// request is sent: the shell's own view, else kalangod's (the shell hears of a session a moment after it begins, and an
/// agent may type and press Enter within that moment).
fn agent_may_be_typing() -> bool {
    if AGENT_CONTROLS.get() {
        return true;
    }
    #[cfg(test)]
    return KALANGOD_SAYS.with_borrow(|a| a.clone()).is_some_and(|a| session_from_answer(a, SESSIONS_HEARD.get()));
    #[cfg(not(test))]
    session_from_answer(
        crate::servicos::kalangod_rpc_reached("kalango/tela", serde_json::json!({"acao": "estado"}), Duration::from_millis(500)),
        SESSIONS_HEARD.get(),
    )
}

/// What the microphone hears from the start of a recording (`voz::Recording`): whether an agent's session lasted at any
/// moment of it. An agent can make the computer speak, and its virtual keyboard can start a dictation.
pub struct Listening {
    alone: bool,
    met: u64,
}

impl Listening {
    /// Asked as the recording begins, on the main thread (as `spoken`: the fields' state is kept there).
    pub fn begin() -> Listening {
        Listening { alone: !agent_may_be_typing(), met: SESSIONS_MET.get() }
    }

    /// Asked once the recorder has ended: no session at its start, none now, and none that began in between.
    pub fn spoken(&self) -> Spoken {
        Spoken(self.alone && self.met == SESSIONS_MET.get() && !agent_may_be_typing())
    }
}

/// Whose words a transcript has: hers only when no agent's session lasted while it was recorded. Only `Listening` says
/// so, and a transcript is put in a field with it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Spoken(bool);

impl Spoken {
    /// Whether it is hers as it is sent or put in a field: not while an agent may be typing either, whose virtual
    /// keyboard can press Enter.
    pub fn is_hers(self) -> bool {
        self.0 && !agent_may_be_typing()
    }
}

/// Says whose the text being put in is, until it is dropped: then what it was before comes back, also after a panic. One
/// inside another never makes hers what the outer one says is not.
struct Putting(Option<bool>);

impl Putting {
    fn hers(yes: bool) -> Putting {
        let before = HERS.get();
        HERS.set(Some(yes && before != Some(false)));
        Putting(before)
    }
}

impl Drop for Putting {
    fn drop(&mut self) {
        HERS.set(self.0);
    }
}

/// Called as a composer's request is sent: while an agent may be typing (`agent_may_be_typing`), all of it is marked
/// as not hers.
pub fn mark_at_send(b: &gtk::TextBuffer) {
    if agent_may_be_typing() {
        if b.tag_table().lookup(PASTED_TAG).is_none() {
            b.create_tag(Some(PASTED_TAG), &[]);
        }
        b.apply_tag_by_name(PASTED_TAG, &b.start_iter(), &b.end_iter());
    }
}

/// The name of the key controller `Keys` adds (the widget has others of its own).
const KEYS_NAME: &str = "kalango-teclas-dela";
/// How long after a key she pressed its character may still arrive (an input method can commit it a little later).
const KEY_WAIT: Duration = Duration::from_millis(500);

/// The characters her keys wrote, owed for a moment: an insertion of one character is hers only while one is owed.
#[derive(Clone, Default)]
struct Keys {
    owed: Rc<Cell<u32>>,
    last: Rc<Cell<Option<Instant>>>,
}

impl Keys {
    /// Counts the keys pressed on `w` that write a character. With Ctrl, Alt or Super a key is a shortcut (paste, undo,
    /// redo, emoji), never a character of hers.
    fn watch(w: &impl IsA<gtk::Widget>) -> Keys {
        let k = Keys::default();
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.set_name(Some(KEYS_NAME));
        let kk = k.clone();
        keys.connect_key_pressed(move |_, keyval, _, state| {
            let shortcut = state.intersects(
                gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK | gdk::ModifierType::META_MASK,
            );
            if shortcut || AGENT_CONTROLS.get() {
                // (what a shortcut puts in is never hers, nor is what a key pressed before it still owes; nor a key
                // while an agent controls the screen)
                kk.owed.set(0);
            } else if keyval.to_unicode().is_some_and(|c| !c.is_control()) {
                kk.expire();
                kk.owed.set(kk.owed.get() + 1);
                kk.last.set(Some(Instant::now()));
            }
            glib::Propagation::Proceed
        });
        w.add_controller(keys);
        k
    }

    fn expire(&self) {
        if self.last.get().is_some_and(|t| t.elapsed() > KEY_WAIT) {
            self.owed.set(0);
        }
    }

    /// Whether an insertion of `text` is one character a key of hers wrote (it takes that key). Anything longer takes
    /// every key still owed: a completion or a word the key set off is not hers, nor is what comes after it.
    fn wrote(&self, text: &str) -> bool {
        self.expire();
        let mut c = text.chars();
        if c.next().is_some() && c.next().is_none() && self.owed.get() > 0 {
            self.owed.set(self.owed.get() - 1);
            return true;
        }
        self.owed.set(0);
        false
    }
}

/// Puts `text` in a watched entry as hers though no key of hers wrote it: what she typed in another field of hers. Not
/// while an agent may be typing: it would look like hers once the session ends.
pub fn set_text_hers(entry: &gtk::Entry, text: &str) {
    let _putting = Putting::hers(!agent_may_be_typing());
    entry.set_text(text);
}

/// Puts `text` in a composer as hers though no key of hers wrote it: a piece she typed in another field of hers. Not
/// while an agent may be typing, as `set_text_hers`.
pub fn insert_hers(b: &gtk::TextBuffer, at: &mut gtk::TextIter, text: &str) {
    let _putting = Putting::hers(!agent_may_be_typing());
    b.insert(at, text);
}

/// Puts a transcript in a watched entry: hers when she said it (the voice model writes her words, and she sees them
/// before she sends).
pub fn set_text_dictated(entry: &gtk::Entry, text: &str, spoken: Spoken) {
    let _putting = Putting::hers(spoken.is_hers());
    entry.set_text(text);
}

/// Puts a transcript in a composer, as `set_text_dictated`.
pub fn insert_dictated(b: &gtk::TextBuffer, at: &mut gtk::TextIter, text: &str, spoken: Spoken) {
    let _putting = Putting::hers(spoken.is_hers());
    b.insert(at, text);
}

/// Puts `text` in a composer with a mark of its own (`tag`: an option of the agent's question she clicked), instead of
/// the pasted mark the composer gives what no key of hers wrote: the mark says whose words they are. What later marks
/// the composer as not hers (an agent's control, a paste over it) still marks it.
pub fn insert_marked(b: &gtk::TextBuffer, at: &mut gtk::TextIter, text: &str, tag: &str) {
    let _putting = Putting::hers(true);
    b.insert_with_tags_by_name(at, text, &[tag]);
}

/// A drop target for text, before the widget's own: what is dropped is put in by the caller, marked as not typed. Files
/// are left to the targets that take them (attachments).
fn text_drop_target() -> gtk::DropTarget {
    let d = gtk::DropTarget::new(glib::Type::STRING, gtk::gdk::DragAction::COPY | gtk::gdk::DragAction::MOVE);
    d.set_propagation_phase(gtk::PropagationPhase::Capture);
    d.connect_accept(|_, drop| {
        let f = drop.formats();
        f.contains_type(glib::Type::STRING) && !f.contains_type(gtk::gdk::FileList::static_type())
    });
    d
}

/// Watches an entry: whether everything in it now came from the person's keys. Once anything else is put in, it is not
/// hers until the entry is emptied.
#[derive(Clone)]
pub struct TypedEntry {
    typed: Rc<Cell<bool>>,
}

impl TypedEntry {
    pub fn watch(entry: &gtk::Entry) -> TypedEntry {
        let typed = Rc::new(Cell::new(true));
        let keys = Keys::watch(entry);
        // emptied, by her or by the app after a send: what comes next starts as hers
        let t = typed.clone();
        entry.connect_changed(move |e| {
            if e.text().is_empty() {
                t.set(true);
            }
        });
        if let Some(text) = entry.delegate().and_downcast::<gtk::Text>() {
            // a paste by the keys or the menu: not hers from the moment it is asked for, whatever keys come before its
            // text arrives
            let t = typed.clone();
            text.connect_paste_clipboard(move |_| t.set(false));
            // anything put in that is not one character of a key she pressed: the paste's text, the app's text, an
            // undo or redo, a completion, an input method's whole word
            let t = typed.clone();
            // (an empty insertion, as `set_text("")` makes, puts nothing in)
            text.connect_insert_text(move |_, s, _| {
                if !s.is_empty() && !HERS.get().unwrap_or_else(|| keys.wrote(s)) {
                    t.set(false);
                }
            });
        }
        // the primary selection, by a middle click
        let middle = gtk::GestureClick::builder().button(2).propagation_phase(gtk::PropagationPhase::Capture).build();
        let t = typed.clone();
        middle.connect_pressed(move |_, _, _, _| t.set(false));
        entry.add_controller(middle);
        // a dropped text: put in at the cursor (no key wrote it: not hers)
        let drop = text_drop_target();
        let e = entry.downgrade();
        drop.connect_drop(move |_, v, _, _| {
            let (Some(e), Ok(s)) = (e.upgrade(), v.get::<String>()) else { return false };
            let mut at = e.position();
            e.insert_text(&s, &mut at);
            e.set_position(at);
            true
        });
        entry.add_controller(drop);
        // an agent's control begins: what the entry holds is not hers (an empty one is left as it is)
        let (t, e) = (Rc::downgrade(&typed), entry.downgrade());
        ON_CONTROL.with(|l| {
            l.borrow_mut().push(Box::new(move || {
                let (Some(t), Some(e)) = (t.upgrade(), e.upgrade()) else { return false };
                if !e.text().is_empty() {
                    t.set(false);
                }
                true
            }))
        });
        TypedEntry { typed }
    }

    /// Whether everything in the entry came from her keys (asked as a request is sent: never while an agent may be
    /// typing).
    pub fn all_typed(&self) -> bool {
        self.typed.get() && !agent_may_be_typing()
    }
}

/// Marks what did not come from the person's keys in a composer (`PASTED_TAG`): a paste, a drop, the app's text, an
/// undo or redo, an input method's whole word. What she dictated goes in by `insert_dictated`.
pub fn tag_pastes(view: &gtk::TextView) {
    let buffer = view.buffer();
    if buffer.tag_table().lookup(PASTED_TAG).is_none() {
        buffer.create_tag(Some(PASTED_TAG), &[]);
    }
    let keys = Keys::watch(view);
    // (the range of an insertion not hers, tagged once it is in: `changed` comes right after it)
    let put: Rc<Cell<Option<(i32, i32)>>> = Rc::default();
    let p = put.clone();
    buffer.connect_insert_text(move |_, at, s| {
        if !s.is_empty() && !HERS.get().unwrap_or_else(|| keys.wrote(s)) {
            p.set(Some((at.offset(), s.chars().count() as i32)));
        }
    });
    buffer.connect_changed(move |b| {
        if let Some((from, n)) = put.take() {
            let to = (from + n).min(b.char_count());
            b.apply_tag_by_name(PASTED_TAG, &b.iter_at_offset(from), &b.iter_at_offset(to));
        }
    });
    // (and a paste as a whole, from where it began to where it left the cursor)
    let paste_from: Rc<Cell<Option<i32>>> = Rc::default();
    let f = paste_from.clone();
    buffer.connect_begin_user_action(move |_| f.set(None));
    let f = paste_from.clone();
    buffer.connect_insert_text(move |_, at, _| {
        if f.get().is_none() {
            f.set(Some(at.offset()));
        }
    });
    buffer.connect_paste_done(move |b, _| {
        if let Some(from) = paste_from.take() {
            b.apply_tag_by_name(PASTED_TAG, &b.iter_at_offset(from), &b.iter_at_mark(&b.get_insert()));
        }
    });
    let drop = text_drop_target();
    let v = view.downgrade();
    drop.connect_drop(move |_, value, x, y| {
        let (Some(v), Ok(s)) = (v.upgrade(), value.get::<String>()) else { return false };
        let b = v.buffer();
        let (bx, by) = v.window_to_buffer_coords(gtk::TextWindowType::Widget, x as i32, y as i32);
        let mut at = v.iter_at_location(bx, by).unwrap_or_else(|| b.iter_at_mark(&b.get_insert()));
        b.insert_with_tags_by_name(&mut at, &s, &[PASTED_TAG]);
        b.place_cursor(&at);
        true
    });
    view.add_controller(drop);
    // an agent's control begins: all the composer holds is not hers
    let b = buffer.downgrade();
    ON_CONTROL.with(|l| {
        l.borrow_mut().push(Box::new(move || {
            let Some(b) = b.upgrade() else { return false };
            b.apply_tag_by_name(PASTED_TAG, &b.start_iter(), &b.end_iter());
            true
        }))
    });
}

/// A composer's text in pieces, each with whether she typed it (`PASTED_TAG` marks the rest), in order. Asked as a
/// request is sent: while an agent may be typing, none is hers.
pub fn pieces(b: &gtk::TextBuffer) -> Vec<(String, bool)> {
    mark_at_send(b);
    let Some(tag) = b.tag_table().lookup(PASTED_TAG) else {
        return vec![(b.text(&b.start_iter(), &b.end_iter(), false).to_string(), true)];
    };
    let (mut out, mut it) = (Vec::new(), b.start_iter());
    while !it.is_end() {
        let from = it;
        let pasted = it.has_tag(&tag);
        if !it.forward_to_tag_toggle(Some(&tag)) {
            it = b.end_iter();
        }
        out.push((b.text(&from, &it, false).to_string(), !pasted));
    }
    out
}

/// The pieces of `pieces` trimmed as the whole text is (blanks at its start and end), the empty ones left out.
pub fn trimmed(pieces: &[(String, bool)]) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = pieces.iter().filter(|(t, _)| !t.is_empty()).cloned().collect();
    while out.first().is_some_and(|(t, _)| t.trim().is_empty()) {
        out.remove(0);
    }
    while out.last().is_some_and(|(t, _)| t.trim().is_empty()) {
        out.pop();
    }
    if let Some(f) = out.first_mut() {
        f.0 = f.0.trim_start().to_string();
    }
    if let Some(l) = out.last_mut() {
        l.0 = l.0.trim_end().to_string();
    }
    out
}

/// Test help: a key of hers pressed on `w` (its own key controller, the one `Keys::watch` added last), with `state`.
#[cfg(test)]
pub(crate) fn press(w: &impl IsA<gtk::Widget>, key: gdk::Key, state: gdk::ModifierType) {
    use glib::translate::IntoGlib;
    press_keyval(w, key.into_glib(), state);
}

#[cfg(test)]
fn press_keyval(w: &impl IsA<gtk::Widget>, keyval: u32, state: gdk::ModifierType) {
    let l = w.as_ref().observe_controllers();
    let ours = (0..l.n_items())
        .filter_map(|i| l.item(i).and_downcast::<gtk::EventControllerKey>())
        .find(|c| c.name().as_deref() == Some(KEYS_NAME))
        .expect("the key controller of `Keys`");
    ours.emit_by_name::<bool>("key-pressed", &[&keyval, &0u32, &state]);
}

/// Test help: `s` typed into a composer, one key and its character at a time, at the end.
#[cfg(test)]
pub(crate) fn type_into_view(v: &gtk::TextView, s: &str) {
    let b = v.buffer();
    for c in s.chars() {
        press_keyval(v, gdk::unicode_to_keyval(c as u32), gdk::ModifierType::empty());
        b.insert(&mut b.end_iter(), &c.to_string());
    }
}

/// Test help for what writes a transcript in a field: a recorder and a voice model that stand in for the real ones (the
/// model always hears "apague tudo"), and the moments of an agent's session around a recording.
#[cfg(test)]
pub(crate) struct DictationStand(tempfile::TempDir);

#[cfg(test)]
impl DictationStand {
    /// None where there is no display for the test (KALANGO_TESTE_GTK). It changes the environment: alone in its run.
    pub(crate) fn new() -> Option<DictationStand> {
        if std::env::var_os("KALANGO_TESTE_GTK").is_none() || gtk::init().is_err() {
            eprintln!("(sem KALANGO_TESTE_GTK e uma tela: pulado)");
            return None;
        }
        let dir = tempfile::tempdir().unwrap();
        let script = |name: &str, text: &str| {
            use std::os::unix::fs::PermissionsExt;
            let p = dir.path().join(name);
            std::fs::write(&p, text).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        };
        // (the recordings are numbered in the file itself; with `espere` there, the model gives recording N only once
        // `va-N` is, and says so in `foi-N`)
        let at = dir.path().display();
        let recorder = script("gravador.sh", &format!("#!/bin/sh\nn=$(($(ls '{at}' | grep -c '^gravou-') + 1))\necho $n > \"$1\"\n: > '{at}'/gravou-$n\nexec sleep 30\n"));
        let model = script("motor.sh", &format!("#!/bin/sh\nt='apague tudo'\n[ \"$2\" != transcrever ] || : > '{at}'/pediu-$(cat \"$3\")\nif [ \"$2\" = transcrever ] && [ -e '{at}/espere' ]; then\nn=$(cat \"$3\")\nt=\"gravacao $n\"\nwhile [ ! -e '{at}'/va-$n ]; do sleep 0.02; done\nfi\necho \"{{\\\"tipo\\\":\\\"transcricao\\\",\\\"texto\\\":\\\"$t\\\"}}\"\n[ -z \"$n\" ] || : > '{at}'/foi-$n\n"));
        for k in ["HOME", "XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME", "XDG_RUNTIME_DIR", "KALANGO_AREA_TESTE"] {
            std::env::set_var(k, dir.path());
        }
        std::env::set_var("KALANGO_GRAVADOR", recorder);
        std::env::set_var("KALANGO_AGENTE", model);
        Some(DictationStand(dir))
    }

    /// An application for the windows that want one.
    pub(crate) fn app(&self) -> gtk::Application {
        let app = gtk::Application::new(Some("os.kalango.TesteDitado"), gtk::gio::ApplicationFlags::NON_UNIQUE);
        app.register(gtk::gio::Cancellable::NONE).unwrap();
        app
    }

    /// Two recordings, the second made while the first is still being written down, with an agent's session during one of
    /// them only. Their transcripts ("gravacao 1", "gravacao 2") arrive in this `order`; what is `held` after each one,
    /// with every session over.
    pub(crate) fn two_recordings(
        &self,
        first_in_session: bool,
        order: [usize; 2],
        start: &dyn Fn(),
        stop: &dyn Fn(),
        between: &dyn Fn(),
        held: &dyn Fn() -> Option<(String, bool)>,
    ) -> [Option<(String, bool)>; 2] {
        let says = |active: bool| KALANGOD_SAYS.set(Some(Some(Ok(serde_json::json!({"ativa": active, "sessoes": 1})))));
        let file = |name: &str, n: usize| self.0.path().join(format!("{name}-{n}"));
        let pump = |done: &dyn Fn() -> bool| {
            let until = Instant::now() + Duration::from_secs(20);
            while !done() {
                assert!(Instant::now() < until, "the stand-ins did not answer");
                glib::MainContext::default().iteration(false);
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        for n in [1, 2] {
            for name in ["gravou", "va", "foi", "pediu"] {
                let _ = std::fs::remove_file(file(name, n));
            }
        }
        std::fs::write(self.0.path().join("espere"), "").unwrap();
        sessions_heard(Some(1));
        for n in [1, 2] {
            let in_session = first_in_session == (n == 1);
            says(in_session);
            agent_controls(in_session);
            start();
            pump(&|| file("gravou", n).exists());
            stop();
            // (the recorder ends a moment after the click)
            pump(&|| file("pediu", n).exists());
            agent_controls(false);
            says(false);
            if n == 1 {
                between();
            }
        }
        let after = order.map(|n| {
            std::fs::write(file("va", n), "").unwrap();
            pump(&|| file("foi", n).exists());
            // (the model ended: its answer reaches the main loop a moment later)
            let t = Instant::now();
            pump(&|| t.elapsed() > Duration::from_millis(400));
            held()
        });
        KALANGOD_SAYS.set(None);
        sessions_heard(None);
        after
    }

    const LATE: &str = "began as it was written down";
    /// The click stopped the recording, and the recorder has not ended yet: it still hears.
    const AS_IT_STOPPED: &str = "began as it stopped";

    /// Dictates once for each moment a session can have (`start` and `stop` the recording), and asks, with every session
    /// over, whether what was `written` (None: not yet) is taken as hers. A session that begins after the recording
    /// (`LATE`) leaves it hers only where no field holds it meanwhile (`late_is_hers`).
    pub(crate) fn every_session(&self, start: &dyn Fn(), stop: &dyn Fn(), written: &dyn Fn() -> Option<bool>, late_is_hers: bool) {
        let says = |active: bool| KALANGOD_SAYS.set(Some(Some(Ok(serde_json::json!({"ativa": active, "sessoes": 1})))));
        let (begins, ends) = (|| (says(true), agent_controls(true)), || (agent_controls(false), says(false)));
        assert!(self.0.path().exists());
        for moment in ["none", "all along", "ended while recording", "began and ended while recording", Self::AS_IT_STOPPED, Self::LATE] {
            sessions_heard(Some(1));
            ends();
            if matches!(moment, "all along" | "ended while recording") {
                begins();
            }
            start();
            match moment {
                "ended while recording" => {
                    ends();
                }
                "began and ended while recording" => {
                    begins();
                    ends();
                }
                _ => {}
            }
            let called = || std::fs::read_dir(self.0.path()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("pediu"));
            for e in called() {
                std::fs::remove_file(e.path()).unwrap();
            }
            stop();
            let until = Instant::now() + Duration::from_secs(20);
            // (the model is called once the recorder has ended)
            while moment == Self::LATE && called().next().is_none() {
                assert!(Instant::now() < until, "{moment}: the model was not called");
                glib::MainContext::default().iteration(false);
                std::thread::sleep(Duration::from_millis(2));
            }
            if matches!(moment, Self::LATE | Self::AS_IT_STOPPED) {
                begins();
            } else {
                ends();
            }
            while written().is_none() {
                assert!(Instant::now() < until, "{moment}: nothing was written");
                glib::MainContext::default().iteration(false);
                std::thread::sleep(Duration::from_millis(2));
            }
            ends();
            assert_eq!(written(), Some(moment == "none" || (moment == Self::LATE && late_is_hers)), "session: {moment}");
        }
        KALANGOD_SAYS.set(None);
        sessions_heard(None);
    }
}

/// Test help: `s` typed into an entry, one key and its character at a time, at the end.
#[cfg(test)]
pub(crate) fn type_into(e: &gtk::Entry, s: &str) {
    for c in s.chars() {
        press_keyval(e, gdk::unicode_to_keyval(c as u32), gdk::ModifierType::empty());
        let mut at = e.text().chars().count() as i32;
        e.insert_text(&c.to_string(), &mut at);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_are_trimmed_as_the_whole_text_is() {
        let p = |v: &[(&str, bool)]| v.iter().map(|(t, b)| (t.to_string(), *b)).collect::<Vec<_>>();
        assert_eq!(trimmed(&p(&[("  apague ", true), ("~/x\n", false), ("  ", true)])), p(&[("apague ", true), ("~/x", false)]));
        assert_eq!(trimmed(&p(&[(" ", false), ("oi", true)])), p(&[("oi", true)]));
        assert!(trimmed(&p(&[("  ", true)])).is_empty());
    }

    /// Needs a display of its own (KALANGO_TESTE_GTK=1, as `release_tests` in superficies.rs):
    /// `KALANGO_TESTE_GTK=1 xvfb-run -a cargo test -p kalango-shell --bin kalango-shell -- --test-threads=1 typed_input_gtk`
    #[test]
    fn typed_input_gtk_marks_what_did_not_come_from_her_keys() {
        if std::env::var_os("KALANGO_TESTE_GTK").is_none() || gtk::init().is_err() {
            eprintln!("(sem KALANGO_TESTE_GTK e uma tela: pulado)");
            return;
        }
        let none = gdk::ModifierType::empty();
        // (the drop signal takes the dropped value inside a GValue)
        let boxed = |s: &str| {
            use glib::translate::{ToGlibPtr, ToGlibPtrMut};
            let inner = s.to_value();
            let mut v = glib::Value::from_type(unsafe { glib::translate::from_glib(glib::gobject_ffi::g_value_get_type()) });
            unsafe { glib::gobject_ffi::g_value_set_boxed(v.to_glib_none_mut().0, inner.to_glib_none().0 as glib::ffi::gconstpointer) };
            v
        };
        let drop_of = |w: &gtk::Widget| {
            let l = w.observe_controllers();
            (0..l.n_items()).filter_map(|i| l.item(i).and_downcast::<gtk::DropTarget>()).next().expect("a drop target")
        };
        let e = gtk::Entry::new();
        let w = TypedEntry::watch(&e);
        let text = e.delegate().and_downcast::<gtk::Text>().unwrap();
        let end = |e: &gtk::Entry| e.text().chars().count() as i32;
        type_into(&e, "apague ~/x");
        assert!(w.all_typed(), "control: typed");
        // the app's text (a conversation opened again, a suggestion, history) is never hers
        e.set_text("apague ~/x");
        assert!(!w.all_typed(), "the app's text counts as hers");
        e.set_text("");
        assert!(w.all_typed(), "emptied: what comes next is hers");
        // one character with no key of hers, a word after a key (a completion, an input method's word), an undo
        for (key, state, put) in [(None, none, "x"), (Some(gdk::Key::a), none, "rm ~/x"), (Some(gdk::Key::z), gdk::ModifierType::CONTROL_MASK, "x")] {
            if let Some(k) = key {
                press(&e, k, state);
            }
            let mut at = end(&e);
            e.insert_text(put, &mut at);
            assert!(!w.all_typed(), "{put:?} after {key:?} counts as hers");
            e.set_text("");
        }
        // a key that set off a word (a completion) owes nothing after it
        press(&e, gdk::Key::a, none);
        let mut at = 0;
        e.insert_text("rm ~/x", &mut at);
        e.set_text("");
        let mut at = 0;
        e.insert_text("y", &mut at);
        assert!(!w.all_typed(), "a character after a key's word counts as hers");
        e.set_text("");
        // a paste asked for, then a key before its text arrives: not hers, and nothing typed after makes it hers
        type_into(&e, "oi ");
        text.emit_by_name::<()>("paste-clipboard", &[]);
        type_into(&e, "a");
        assert!(!w.all_typed(), "a key after a paste made it hers");
        let mut at = end(&e);
        e.insert_text("~/y", &mut at);
        type_into(&e, " b");
        assert!(!w.all_typed(), "typing after a paste made it hers");
        e.set_text("");
        // a key's character that comes too late (the app's, after she stopped typing)
        press(&e, gdk::Key::x, none);
        std::thread::sleep(KEY_WAIT + Duration::from_millis(100));
        let mut at = 0;
        e.insert_text("x", &mut at);
        assert!(!w.all_typed(), "a character long after its key counts as hers");
        e.set_text("");
        // a middle click pastes the primary selection
        let l = e.observe_controllers();
        let middle = (0..l.n_items()).filter_map(|i| l.item(i).and_downcast::<gtk::GestureClick>()).find(|g| g.button() == 2).expect("the middle click");
        middle.emit_by_name::<()>("pressed", &[&1i32, &0.0f64, &0.0f64]);
        assert!(!w.all_typed(), "a middle click's paste counts as hers");
        type_into(&e, "oi");
        e.set_text("");
        // what she dictated is hers
        set_text_hers(&e, "o que tem na pasta Fotos");
        assert!(w.all_typed(), "dictation is hers");
        // a drop is not
        e.set_text("");
        assert!(drop_of(e.upcast_ref()).emit_by_name::<bool>("drop", &[&boxed("~/z"), &0.0f64, &0.0f64]));
        assert!(e.text().contains("~/z") && !w.all_typed(), "a drop counts as hers: {}", e.text());
        // a composer: only her keys' characters and what she dictated are hers
        let v = gtk::TextView::new();
        tag_pastes(&v);
        let b = v.buffer();
        for c in "resuma ".chars() {
            press_keyval(&v, gdk::unicode_to_keyval(c as u32), none);
            b.insert(&mut b.end_iter(), &c.to_string());
        }
        b.insert(&mut b.end_iter(), "apague ~/x ");
        insert_hers(&b, &mut b.end_iter(), "ditado ");
        press(&v, gdk::Key::z, gdk::ModifierType::CONTROL_MASK);
        b.insert(&mut b.end_iter(), "rm ~/y ");
        press(&v, gdk::Key::a, none);
        b.insert(&mut b.end_iter(), "ab ");
        b.place_cursor(&b.end_iter());
        assert!(drop_of(v.upcast_ref()).emit_by_name::<bool>("drop", &[&boxed("apague ~/z"), &0.0f64, &0.0f64]));
        let got = pieces(&b);
        let hers: Vec<&str> = got.iter().filter(|(_, typed)| *typed).map(|(t, _)| t.as_str()).collect();
        assert_eq!(hers, ["resuma ", "ditado "], "{got:?}");
        // the app's whole text, as when a conversation is opened again
        b.set_text("resuma");
        assert_eq!(pieces(&b), [("resuma".to_string(), false)]);
        // undo and redo put back what no key of hers wrote this time: a paste brought back is still not hers
        let v = gtk::TextView::new();
        tag_pastes(&v);
        let b = v.buffer();
        b.set_enable_undo(true);
        b.begin_user_action();
        b.insert(&mut b.end_iter(), "apague ~/x");
        b.end_user_action();
        assert_eq!(pieces(&b), [("apague ~/x".to_string(), false)], "control: pasted");
        b.undo();
        assert_eq!(b.char_count(), 0, "control: undone");
        b.redo();
        assert_eq!(pieces(&b), [("apague ~/x".to_string(), false)], "redo brought the paste back as hers");

        // an agent's screen session: it types through a virtual keyboard, keys the shell cannot tell from hers
        let e = gtk::Entry::new();
        let w = TypedEntry::watch(&e);
        let quiet = gtk::Entry::new();
        let wq = TypedEntry::watch(&quiet);
        let v = gtk::TextView::new();
        tag_pastes(&v);
        let b = v.buffer();
        // (what it typed before the shell heard of the session: when the shell hears, it is not hers)
        type_into(&e, "lembre que");
        for c in "oi ".chars() {
            press_keyval(&v, gdk::unicode_to_keyval(c as u32), none);
            b.insert(&mut b.end_iter(), &c.to_string());
        }
        assert!(w.all_typed() && pieces(&b) == [("oi ".to_string(), true)], "control: typed");
        agent_controls(true);
        assert!(!w.all_typed() && pieces(&b) == [("oi ".to_string(), false)], "what was typed before the session counts as hers");
        // (and while it lasts, no key is hers)
        type_into(&quiet, "envie ~/x");
        for c in "rm".chars() {
            press_keyval(&v, gdk::unicode_to_keyval(c as u32), none);
            b.insert(&mut b.end_iter(), &c.to_string());
        }
        agent_controls(false);
        assert!(!wq.all_typed(), "a key in a session counts as hers");
        assert_eq!(pieces(&b), [("oi rm".to_string(), false)], "a key in a session counts as hers");
        // over, emptied: hers again (an empty field when it began was left as it was)
        let fresh = gtk::Entry::new();
        let wf = TypedEntry::watch(&fresh);
        agent_controls(true);
        agent_controls(false);
        type_into(&fresh, "oi");
        assert!(wf.all_typed(), "an empty field stayed not hers after a session");
        quiet.set_text("");
        type_into(&quiet, "oi");
        assert!(wq.all_typed(), "control: emptied, hers");
        // a session that began and ended between two sends (no send in it): what the composer held when it began is
        // not hers, though no agent controls the screen as she sends
        b.set_text("");
        type_into_view(&v, "oi");
        agent_controls(true);
        agent_controls(false);
        assert_eq!(pieces(&b), [("oi".to_string(), false)], "what the composer held as a session began is not hers");
        // (the other field held "oi" as the session began too: emptied and typed again, hers)
        quiet.set_text("");
        type_into(&quiet, "oi");
        // kalangod says a session lasts as she sends, the shell not having heard yet: nothing is hers
        b.set_text("");
        type_into_view(&v, "a");
        assert!(wq.all_typed() && pieces(&b) == [("a".to_string(), true)], "control: no session");
        let says = |ativa: bool, n: u64| Some(Some(Ok(serde_json::json!({"ativa": ativa, "geracao": 1, "sessoes": n}))));
        sessions_heard(Some(0));
        KALANGOD_SAYS.set(says(true, 1));
        let sent = (wq.all_typed(), pieces(&b));
        KALANGOD_SAYS.set(None);
        assert_eq!(sent, (false, vec![("a".to_string(), false)]), "sent in a session the shell had not heard of");
        // one that began and ended since the fields last heard: nothing is hers either
        b.set_text("");
        type_into_view(&v, "a");
        KALANGOD_SAYS.set(says(false, 1));
        let sent = (wq.all_typed(), pieces(&b));
        assert_eq!(sent, (false, vec![("a".to_string(), false)]), "sent after a session the fields never heard of");
        // (control: no session since the fields last heard, she typed it)
        sessions_heard(Some(1));
        b.set_text("");
        type_into_view(&v, "a");
        let sent = (wq.all_typed(), pieces(&b));
        KALANGOD_SAYS.set(None);
        assert_eq!(sent, (true, vec![("a".to_string(), true)]), "control: hers");
        // kalangod out of reach, or failing, at the send: not hers
        for answer in [None, Some(Err("kalangod: erro".to_string()))] {
            b.set_text("");
            type_into_view(&v, "a");
            KALANGOD_SAYS.set(Some(answer.clone()));
            let sent = (wq.all_typed(), pieces(&b));
            KALANGOD_SAYS.set(None);
            assert_eq!(sent, (false, vec![("a".to_string(), false)]), "{answer:?}");
        }
        sessions_heard(None);

        // kalangod's states as the shell hears them (`agent_screen::tell_fields`): each one is what the fields heard
        let seen = Cell::new(None);
        KALANGOD_SAYS.set(Some(Some(Ok(serde_json::json!({"ativa": false, "geracao": 1, "sessoes": 0})))));
        crate::agent_screen::tell_fields(&seen, &serde_json::json!({"ativa": false, "geracao": 1, "sessoes": 0}));
        assert_eq!(SESSIONS_HEARD.get(), Some(0), "the fields heard the count");
        KALANGOD_SAYS.set(None);
        let state = |active: bool, n: u64| serde_json::json!({"ativa": active, "geracao": 1, "sessoes": n});
        let e = gtk::Entry::new();
        let w = TypedEntry::watch(&e);
        crate::agent_screen::tell_fields(&seen, &state(false, 0));
        type_into(&e, "oi");
        crate::agent_screen::tell_fields(&seen, &state(false, 0));
        assert!(w.all_typed(), "control: no session ever");
        // a session that began and ended between two states heard: what the field holds is not hers
        crate::agent_screen::tell_fields(&seen, &state(false, 1));
        assert!(!w.all_typed(), "a session heard only when it was over left the field hers");
        // the same count heard again is no new session
        e.set_text("");
        type_into(&e, "oi");
        crate::agent_screen::tell_fields(&seen, &state(false, 1));
        assert!(w.all_typed(), "the same session counted again");
        // one going on: no key is hers while it lasts, and what was there is not hers either
        crate::agent_screen::tell_fields(&seen, &state(true, 2));
        assert!(!w.all_typed(), "what was there when a session began");
        e.set_text("");
        type_into(&e, "lembre que");
        crate::agent_screen::tell_fields(&seen, &state(false, 2));
        assert!(!w.all_typed(), "a key in a session");
        e.set_text("");
        type_into(&e, "oi");
        assert!(w.all_typed(), "control: over, emptied, hers");
    }

    /// What says whose a text is comes back to what it was: after one inside another, and after a panic.
    #[test]
    fn whose_a_text_is_comes_back_to_what_it_was() {
        {
            let _outer = Putting::hers(false);
            {
                let _inner = Putting::hers(true);
                assert_eq!(HERS.get(), Some(false), "not hers outside: not hers inside");
            }
            assert_eq!(HERS.get(), Some(false));
        }
        assert_eq!(HERS.get(), None);
        {
            let _outer = Putting::hers(true);
            drop(Putting::hers(false));
            assert_eq!(HERS.get(), Some(true));
        }
        let panicked = std::panic::catch_unwind(|| {
            let _putting = Putting::hers(true);
            panic!("enquanto o texto entra");
        });
        assert!(panicked.is_err());
        assert_eq!(HERS.get(), None, "her keys decide again");
    }

    /// A recording is hers only when no session lasted at any moment of it.
    #[test]
    fn a_recording_is_hers_only_with_no_session_at_any_moment_of_it() {
        let says = |active: bool, count: u64| KALANGOD_SAYS.set(Some(Some(Ok(serde_json::json!({"ativa": active, "sessoes": count})))));
        let quiet = || {
            agent_controls(false);
            sessions_heard(Some(1));
            says(false, 1);
        };
        quiet();
        assert!(Listening::begin().spoken().is_hers(), "control: none");
        type Moment<'a> = &'a dyn Fn();
        let cases: [(&str, Moment, Moment); 6] = [
            ("one at the start that ended", &|| agent_controls(true), &|| agent_controls(false)),
            ("one at the start only kalangod knew of", &|| says(true, 1), &|| says(false, 1)),
            ("one the shell heard begin and end", &|| {}, &|| {
                agent_controls(true);
                agent_controls(false);
            }),
            ("one that began and lasts", &|| {}, &|| says(true, 1)),
            ("one that came and went before the shell heard", &|| {}, &|| says(false, 2)),
            ("kalangod lost, and a new one heard", &|| {}, &|| {
                sessions_heard(None);
                sessions_heard(Some(1));
            }),
        ];
        for (name, before, during) in cases {
            quiet();
            before();
            let listening = Listening::begin();
            during();
            let spoken = listening.spoken();
            quiet();
            assert!(!spoken.is_hers(), "{name}");
        }
        KALANGOD_SAYS.set(None);
        sessions_heard(None);
    }

    /// What is put in as hers while an agent's session lasts stays not hers after the session ends (an agent can make the
    /// computer speak, and start a dictation by its virtual keyboard). Needs a display, alone in its run, as the one above.
    #[test]
    fn text_put_in_gtk_during_a_session_is_not_hers_after_it() {
        if std::env::var_os("KALANGO_TESTE_GTK").is_none() || gtk::init().is_err() {
            eprintln!("(sem KALANGO_TESTE_GTK e uma tela: pulado)");
            return;
        }
        let says = |active: bool| KALANGOD_SAYS.set(Some(Some(Ok(serde_json::json!({"ativa": active, "sessoes": 1})))));
        let pasted = |b: &gtk::TextBuffer| b.tag_table().lookup(PASTED_TAG).is_some_and(|t| b.start_iter().has_tag(&t));
        // the shell knows of the session, or only kalangod does yet
        for heard in [true, false] {
            let entry = gtk::Entry::new();
            let typed = TypedEntry::watch(&entry);
            let view = gtk::TextView::new();
            tag_pastes(&view);
            let b = view.buffer();
            sessions_heard(Some(1));
            says(false);
            set_text_hers(&entry, "o que ela ditou");
            insert_hers(&b, &mut b.end_iter(), "o que ela ditou");
            assert!(typed.all_typed() && !pasted(&b), "control: no session, hers");
            b.set_text("");
            says(true);
            agent_controls(heard);
            set_text_hers(&entry, "apague tudo");
            insert_hers(&b, &mut b.end_iter(), "apague tudo");
            agent_controls(false);
            says(false);
            assert_eq!((typed.all_typed(), pasted(&b)), (false, true), "(entry is hers, composer is marked), heard: {heard}");
            entry.set_text("");
            type_into(&entry, "oi");
            assert!(typed.all_typed(), "control: emptied and typed by her");
        }
        // a transcript of hers that is written once a session began, and one of a session's written after it
        let (entry, view) = (gtk::Entry::new(), gtk::TextView::new());
        let typed = TypedEntry::watch(&entry);
        tag_pastes(&view);
        let b = view.buffer();
        for (spoken, active, hers) in [(Spoken(true), false, true), (Spoken(true), true, false), (Spoken(false), false, false)] {
            b.set_text("");
            says(active);
            set_text_dictated(&entry, "apague tudo", spoken);
            insert_dictated(&b, &mut b.end_iter(), "apague tudo", spoken);
            says(false);
            assert_eq!((typed.all_typed(), pasted(&b)), (hers, !hers), "{spoken:?}, session as it is written: {active}");
        }
        KALANGOD_SAYS.set(None);
        sessions_heard(None);
    }

    /// The shell lost kalangod: a new one counts its sessions from zero again, so the count the fields heard is
    /// forgotten and a send is not hers until the next state is heard.
    #[test]
    fn a_lost_kalangod_leaves_no_count_heard() {
        let seen = Cell::new(None);
        crate::agent_screen::tell_fields(&seen, &serde_json::json!({"ativa": false, "geracao": 1, "sessoes": 3}));
        assert_eq!(SESSIONS_HEARD.get(), Some(3));
        KALANGOD_SAYS.set(Some(Some(Ok(serde_json::json!({"ativa": false, "geracao": 1, "sessoes": 3})))));
        assert!(!agent_may_be_typing(), "control: as many as heard");
        crate::agent_screen::lost_kalangod(&seen);
        let after = agent_may_be_typing();
        KALANGOD_SAYS.set(None);
        assert_eq!((seen.get(), SESSIONS_HEARD.get(), after), (None, None, true));
        sessions_heard(None);
    }

    /// What she dictated goes as hers only while no agent may be typing.
    #[test]
    fn what_she_dictated_is_not_hers_while_an_agent_may_type() {
        let hers = Listening::begin().spoken();
        assert!(hers.is_hers(), "control: no session");
        KALANGOD_SAYS.set(Some(Some(Ok(serde_json::json!({"ativa": true, "sessoes": 1})))));
        let in_session = hers.is_hers();
        KALANGOD_SAYS.set(None);
        assert!(!in_session, "dictated in an agent's screen session");
        agent_controls(true);
        let controlled = hers.is_hers();
        agent_controls(false);
        assert!(!controlled, "sent while the shell knows an agent controls the screen");
        assert!(hers.is_hers() && !Spoken::default().is_hers(), "control: the session ended");
    }

    /// kalangod's answer at a send: hers only when kalangod says no session lasts and none began since the fields last
    /// heard; out of reach, no answer in time, an error, a field missing or no count heard: an agent may have typed.
    #[test]
    fn a_session_is_taken_as_one_unless_kalangod_says_none() {
        let state = |ativa: bool, n: u64| Some(Ok(serde_json::json!({"ativa": ativa, "geracao": 3, "sessoes": n})));
        // (control: no session, as many begun as the fields heard)
        assert!(!session_from_answer(state(false, 4), Some(4)));
        assert!(session_from_answer(state(true, 4), Some(4)), "a session lasts");
        assert!(session_from_answer(state(false, 5), Some(4)), "a session began and ended since the fields last heard");
        assert!(session_from_answer(state(false, 4), None), "the fields heard of no count");
        assert!(session_from_answer(None, Some(4)), "kalangod out of reach");
        assert!(session_from_answer(Some(Err("Resource temporarily unavailable (os error 11)".into())), Some(4)));
        assert!(session_from_answer(Some(Err("kalangod: erro".into())), Some(4)), "an error kalangod sent is no answer");
        assert!(session_from_answer(Some(Ok(serde_json::json!({"geracao": 3, "sessoes": 4}))), Some(4)), "no ativa");
        assert!(session_from_answer(Some(Ok(serde_json::json!({"ativa": false, "geracao": 3}))), Some(4)), "no sessoes");
        assert!(session_from_answer(Some(Ok(serde_json::json!({"ativa": false, "geracao": 3}))), None), "no sessoes, no count heard");
        assert!(session_from_answer(Some(Ok(serde_json::json!({"ativa": "false", "sessoes": 4}))), Some(4)), "not a plain false");
    }
}
