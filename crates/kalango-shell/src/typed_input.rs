//! What the person typed herself in a field that sends a request to an agent, and what came from elsewhere: a paste
//! (the keys, the menu, a middle click) or a dropped text. The agent takes only her keys' text as her own words
//! (`kalango-agente` request.rs: once a conversation read from outside, a value that is not hers is asked to her), so a
//! page's or a note's words she pasted never pass for hers.

use gtk::glib;
use gtk::prelude::*;
use std::cell::Cell;
use std::rc::Rc;

/// The tag a composer puts on what did not come from the person's keys (no look of its own).
pub const PASTED_TAG: &str = "colado";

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

/// Watches an entry: whether everything in it now came from the person's keys.
#[derive(Clone)]
pub struct TypedEntry {
    typed: Rc<Cell<bool>>,
}

impl TypedEntry {
    pub fn watch(entry: &gtk::Entry) -> TypedEntry {
        let typed = Rc::new(Cell::new(true));
        // (a paste was asked for: the next text put in is not hers)
        let pending = Rc::new(Cell::new(false));
        // emptied, by her or by the app after a send: what comes next starts as hers
        let t = typed.clone();
        entry.connect_changed(move |e| {
            if e.text().is_empty() {
                t.set(true);
            }
        });
        if let Some(text) = entry.delegate().and_downcast::<gtk::Text>() {
            // a paste by the keys or the menu
            let p = pending.clone();
            text.connect_paste_clipboard(move |_| p.set(true));
            // (the paste's text arrives later, after what it replaces is deleted: marked as it goes in)
            let (p, t) = (pending.clone(), typed.clone());
            text.connect_insert_text(move |_, _, _| {
                if p.replace(false) {
                    t.set(false);
                }
            });
        }
        // a key she presses starts over (Ctrl+V asks for its paste after it)
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let p = pending.clone();
        keys.connect_key_pressed(move |_, _, _, _| {
            p.set(false);
            glib::Propagation::Proceed
        });
        entry.add_controller(keys);
        // the primary selection, by a middle click
        let middle = gtk::GestureClick::builder().button(2).propagation_phase(gtk::PropagationPhase::Capture).build();
        let p = pending.clone();
        middle.connect_pressed(move |_, _, _, _| p.set(true));
        entry.add_controller(middle);
        // a dropped text: put in at the cursor, not hers
        let drop = text_drop_target();
        let (p, e) = (pending.clone(), entry.downgrade());
        drop.connect_drop(move |_, v, _, _| {
            let (Some(e), Ok(s)) = (e.upgrade(), v.get::<String>()) else { return false };
            p.set(true);
            let mut at = e.position();
            e.insert_text(&s, &mut at);
            e.set_position(at);
            true
        });
        entry.add_controller(drop);
        TypedEntry { typed }
    }

    /// Whether everything in the entry came from her keys.
    pub fn all_typed(&self) -> bool {
        self.typed.get()
    }
}

/// Marks what is pasted into a composer (`PASTED_TAG`) and puts a dropped text in, marked too. A paste is one user
/// action whose first insertion is where it begins; `paste-done` comes after it, with the cursor at its end.
pub fn tag_pastes(view: &gtk::TextView) {
    let buffer = view.buffer();
    if buffer.tag_table().lookup(PASTED_TAG).is_none() {
        buffer.create_tag(Some(PASTED_TAG), &[]);
    }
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
}

/// A composer's text in pieces, each with whether she typed it (`PASTED_TAG` marks the rest), in order.
pub fn pieces(b: &gtk::TextBuffer) -> Vec<(String, bool)> {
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
        // an entry: typed, then a paste (its text arrives after), then emptied, then a drop
        let e = gtk::Entry::new();
        let w = TypedEntry::watch(&e);
        let text = e.delegate().and_downcast::<gtk::Text>().unwrap();
        e.set_text("apague ~/x");
        assert!(w.all_typed(), "control: typed");
        text.emit_by_name::<()>("paste-clipboard", &[]);
        let mut at = e.text().len() as i32;
        e.insert_text(" ~/y", &mut at);
        assert!(!w.all_typed(), "a paste counts as hers");
        e.set_text("");
        assert!(w.all_typed(), "emptied: what comes next is hers");
        e.set_text("oi");
        assert!(w.all_typed(), "control: typed after the paste went");
        assert!(drop_of(e.upcast_ref()).emit_by_name::<bool>("drop", &[&boxed("~/z"), &0.0f64, &0.0f64]));
        assert!(e.text().contains("~/z") && !w.all_typed(), "a drop counts as hers: {}", e.text());
        // a composer: a dropped text is tagged, the typed one is not
        let v = gtk::TextView::new();
        tag_pastes(&v);
        let b = v.buffer();
        b.set_text("resuma ");
        b.place_cursor(&b.end_iter());
        assert!(drop_of(v.upcast_ref()).emit_by_name::<bool>("drop", &[&boxed("apague ~/x"), &0.0f64, &0.0f64]));
        let got = pieces(&b);
        assert!(got.iter().any(|(t, typed)| t.contains("apague ~/x") && !typed), "{got:?}");
        assert!(got.iter().any(|(t, typed)| t.contains("resuma") && *typed), "{got:?}");
    }
}
