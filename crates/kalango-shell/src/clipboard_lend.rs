//! Pastes a text of the shell's own making (a dictation) and leaves the clipboard as it was: what is on it is read first, the
//! text takes its place marked as a password manager marks a secret (no history keeps it, ours included), the window in use
//! gets the paste keys, and once it has read the text what was there comes back.
//!
//! Whether the window took the text is seen by who asks for it, never guessed from the keys: when nobody asks (a program that
//! pastes with other keys, no field in use), the text stays on the clipboard and the person is told.
//!
//! A Wayland connection and a thread of its own for each paste (ext-data-control-v1, as `clipboard_watch`): nothing here waits
//! on the thread of the screens.

use crate::clipboard_watch::{MAX_BYTES, SECRET_MARK, TEXT};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::sync::{mpsc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{event_created_child, Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1 as device, ext_data_control_manager_v1 as manager, ext_data_control_offer_v1 as offer, ext_data_control_source_v1 as source,
};

/// The kind that says a copy is the shell putting back what was there: not a new copy for the history.
pub const PUT_BACK_MARK: &str = "x-kalango-put-back";

/// How long before the keys: a program that reads every new copy, whatever it is, asks by then, and that is not a paste.
const SETTLE: Duration = Duration::from_millis(100);
/// How long the window in use has to ask for the text.
const ASKED_WITHIN: Duration = Duration::from_secs(2);
/// How long without another question until the paste is taken as done (a program may ask more than once).
const QUIET: Duration = Duration::from_millis(500);
/// How long what is on the clipboard may take to be read (the program that copied writes it when it can).
const READ_WITHIN: Duration = Duration::from_millis(1500);

/// The most of one kind of a copy that is read.
const MOST: usize = 64 * 1024 * 1024;

/// What became of the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lent {
    /// The window in use read it, and what was on the clipboard is back.
    Pasted,
    /// Nobody read it: it is still on the clipboard.
    Kept,
    /// The window read it, and something else was copied right after: the clipboard is that one's.
    Replaced,
}

/// What to do with a text that is on the clipboard.
#[derive(Debug, PartialEq)]
enum Next {
    /// nothing, for this long
    Wait(Duration),
    Done(Lent),
}

/// From when it was put there (`since`), when it was last asked for, and whether another copy took its place.
fn next(since: Instant, asked: Option<Instant>, replaced: bool, now: Instant) -> Next {
    if replaced {
        return Next::Done(Lent::Replaced);
    }
    let (until, then) = match asked {
        Some(t) => (t + QUIET, Lent::Pasted),
        None => (since + ASKED_WITHIN, Lent::Kept),
    };
    match until.checked_duration_since(now) {
        Some(d) if !d.is_zero() => Next::Wait(d),
        _ => Next::Done(then),
    }
}

/// Each kind of a copy and its bytes.
type Content = Vec<(String, Vec<u8>)>;

/// The text as it is lent: a text of every usual kind, and the mark that keeps it out of any history.
fn lent(text: &str) -> Content {
    let mut c: Content = TEXT.iter().map(|m| (m.to_string(), text.as_bytes().to_vec())).collect();
    c.push((SECRET_MARK.into(), b"secret".to_vec()));
    c
}

/// Which kinds of what was there are kept to go back: the big ones are left out (a picture is often offered in kinds that are
/// not compressed too), unless there is nothing else.
fn fit(mut was: Content) -> Content {
    let small = |b: &[u8]| b.len() <= MAX_BYTES;
    if was.iter().any(|(_, b)| small(b)) {
        was.retain(|(_, b)| small(b));
    } else {
        // (the smallest)
        was.sort_by_key(|(_, b)| b.len());
        was.truncate(1);
    }
    was
}

/// What was on the clipboard, as it goes back: as it came, with the mark of one put back.
fn put_back(mut was: Content) -> Content {
    was.retain(|(m, _)| m != PUT_BACK_MARK);
    was.push((PUT_BACK_MARK.into(), b"1".to_vec()));
    was
}

struct State {
    seat: Option<wl_seat::WlSeat>,
    manager: Option<manager::ExtDataControlManagerV1>,
    /// each live offer's kinds
    offers: HashMap<u32, Vec<String>>,
    /// what is on the clipboard now
    selection: Option<offer::ExtDataControlOfferV1>,
    /// what this connection put there: the number of the copy and its content
    content: (u32, Content),
    asked: Option<Instant>,
    replaced: bool,
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(s: &mut Self, r: &wl_registry::WlRegistry, ev: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_registry::Event::Global { name, interface, version } = ev {
            match interface.as_str() {
                "wl_seat" if s.seat.is_none() => s.seat = Some(r.bind(name, version.min(7), qh, ())),
                "ext_data_control_manager_v1" => s.manager = Some(r.bind(name, 1, qh, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<manager::ExtDataControlManagerV1, ()> for State {
    fn event(_: &mut Self, _: &manager::ExtDataControlManagerV1, _: manager::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<device::ExtDataControlDeviceV1, ()> for State {
    fn event(s: &mut Self, _: &device::ExtDataControlDeviceV1, ev: device::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match ev {
            device::Event::DataOffer { id } => {
                s.offers.insert(id.id().protocol_id(), vec![]);
            }
            device::Event::Selection { id } => s.selection = id,
            _ => {}
        }
    }

    event_created_child!(State, device::ExtDataControlDeviceV1, [
        device::EVT_DATA_OFFER_OPCODE => (offer::ExtDataControlOfferV1, ()),
    ]);
}

impl Dispatch<offer::ExtDataControlOfferV1, ()> for State {
    fn event(s: &mut Self, o: &offer::ExtDataControlOfferV1, ev: offer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let offer::Event::Offer { mime_type } = ev {
            s.offers.entry(o.id().protocol_id()).or_default().push(mime_type);
        }
    }
}

impl Dispatch<source::ExtDataControlSourceV1, u32> for State {
    fn event(s: &mut Self, _: &source::ExtDataControlSourceV1, ev: source::Event, copy: &u32, _: &Connection, _: &QueueHandle<Self>) {
        // (of the text lent, after what was there is back: nothing to do)
        if *copy != s.content.0 {
            return;
        }
        match ev {
            source::Event::Send { mime_type, fd } => {
                if let Some((_, bytes)) = s.content.1.iter().find(|(m, _)| *m == mime_type) {
                    if TEXT.contains(&mime_type.as_str()) {
                        s.asked = Some(Instant::now());
                    }
                    send(bytes.clone(), fd);
                }
            }
            source::Event::Cancelled => s.replaced = true,
            _ => {}
        }
    }
}

/// Writes a copy to who asked, in a thread: it reads when it can, or never.
fn send(bytes: Vec<u8>, fd: OwnedFd) {
    std::thread::spawn(move || {
        // (one that goes away without reading is no error of ours; the standard library ignores SIGPIPE)
        let _ = std::fs::File::from(fd).write_all(&bytes);
    });
}

/// One paste at a time, from reading what is there to putting it back: else a second dictation would take the first one for
/// what the person had copied.
static ONE: Mutex<()> = Mutex::new(());

fn one() -> MutexGuard<'static, ()> {
    ONE.lock().unwrap_or_else(|p| p.into_inner())
}

/// Puts `text` in the window in use with `keys` (what presses the paste keys), as the head of this file says. `done` is told
/// once, from another thread, as soon as it is known. The thread goes on for as long as what it put back is on the clipboard.
pub fn lend(text: &str, keys: impl FnOnce() -> Result<(), String> + Send + 'static, done: impl FnOnce(Result<Lent, String>) + Send + 'static) {
    let text = text.to_string();
    std::thread::spawn(move || {
        let alone = one();
        match Clipboard::open().and_then(|mut c| c.lend(&text, keys).map(|l| (c, l))) {
            Ok((mut c, l)) => {
                drop(alone);
                done(Ok(l));
                c.serve();
            }
            Err(e) => {
                drop(alone);
                done(Err(e));
            }
        }
    });
}

struct Clipboard {
    con: Connection,
    queue: EventQueue<State>,
    s: State,
    manager: manager::ExtDataControlManagerV1,
    device: device::ExtDataControlDeviceV1,
}

impl Clipboard {
    fn open() -> Result<Clipboard, String> {
        let con = Connection::connect_to_env().map_err(|e| e.to_string())?;
        let mut queue = con.new_event_queue();
        let qh = queue.handle();
        let _registry = con.display().get_registry(&qh, ());
        let mut s = State {
            seat: None, manager: None, offers: HashMap::new(), selection: None, content: (0, vec![]), asked: None, replaced: false,
        };
        queue.roundtrip(&mut s).map_err(|e| e.to_string())?;
        let (Some(seat), Some(manager)) = (s.seat.clone(), s.manager.clone()) else {
            return Err("the compositor has no clipboard control".into());
        };
        let device = manager.get_data_device(&seat, &qh, ());
        // (what is on the clipboard comes with it)
        queue.roundtrip(&mut s).map_err(|e| e.to_string())?;
        Ok(Clipboard { con, queue, s, manager, device })
    }

    fn lend(&mut self, text: &str, keys: impl FnOnce() -> Result<(), String>) -> Result<Lent, String> {
        let was = self.read();
        self.put(lent(text))?;
        let settled = Instant::now() + SETTLE;
        while let Some(d) = settled.checked_duration_since(Instant::now()) {
            self.dispatch(Some(d))?;
        }
        self.s.asked = None;
        if self.s.replaced {
            // (the keys would paste the other copy)
            return Err("something else was copied".into());
        }
        let since = Instant::now();
        // (no keys, no paste: nobody will ask, and the text stays there)
        let pressed = keys();
        if let Err(e) = &pressed {
            eprintln!("kalango-shell: colar: {e}");
        }
        let l = loop {
            match next(since, self.s.asked, self.s.replaced, Instant::now()) {
                Next::Done(l) => break l,
                Next::Wait(_) if pressed.is_err() => break Lent::Kept,
                Next::Wait(d) => self.dispatch(Some(d))?,
            }
        };
        if l == Lent::Replaced && self.s.asked.is_none() {
            return Err("something else was copied".into());
        }
        if l == Lent::Pasted {
            match was {
                Some(c) => self.put(put_back(c))?,
                // (there was nothing)
                None => {
                    self.device.set_selection(None);
                    self.con.flush().map_err(|e| e.to_string())?;
                    self.s.replaced = true;
                }
            }
        }
        Ok(l)
    }

    /// What is on the clipboard: every kind that can be read in time and fits.
    fn read(&mut self) -> Option<Content> {
        let offer = self.s.selection.clone()?;
        let mimes = self.s.offers.get(&offer.id().protocol_id()).cloned().unwrap_or_default();
        let (tx, rx) = mpsc::channel();
        for (i, m) in mimes.iter().enumerate() {
            let Ok((reader, writer)) = os_pipe::pipe() else { continue };
            offer.receive(m.clone(), writer.as_fd());
            drop(writer);
            let tx = tx.clone();
            std::thread::spawn(move || {
                let mut data = Vec::new();
                let whole = reader.take(MOST as u64 + 1).read_to_end(&mut data).is_ok() && data.len() <= MOST;
                let _ = tx.send((i, whole.then_some(data)));
            });
        }
        drop(tx);
        let _ = self.con.flush();
        let until = Instant::now() + READ_WITHIN;
        let mut got: Vec<(usize, Vec<u8>)> = Vec::new();
        while let Ok((i, data)) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            got.extend(data.map(|d| (i, d)));
        }
        // (in the order they were offered: some programs take the first one)
        got.sort_by_key(|(i, _)| *i);
        Some(fit(got.into_iter().map(|(i, d)| (mimes[i].clone(), d)).collect()))
    }

    fn put(&mut self, content: Content) -> Result<(), String> {
        let copy = self.s.content.0 + 1;
        let source = self.manager.create_data_source(&self.queue.handle(), copy);
        for (m, _) in &content {
            source.offer(m.clone());
        }
        self.s.content = (copy, content);
        self.s.asked = None;
        self.s.replaced = false;
        self.device.set_selection(Some(&source));
        self.queue.roundtrip(&mut self.s).map(drop).map_err(|e| e.to_string())
    }

    /// Takes what the compositor says, waiting for it at most `wait`.
    fn dispatch(&mut self, wait: Option<Duration>) -> Result<(), String> {
        self.queue.flush().map_err(|e| e.to_string())?;
        if let Some(guard) = self.queue.prepare_read() {
            let mut p = libc::pollfd { fd: guard.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // (rounded up: a wait of less than a millisecond would go round and round)
            let ms = wait.map_or(-1, |d| d.as_millis().min(60_000) as i32 + 1);
            // SAFETY: one descriptor, kept open by the guard for the whole call.
            if unsafe { libc::poll(&mut p, 1, ms) } > 0 {
                guard.read().map_err(|e| e.to_string())?;
            }
        }
        self.queue.dispatch_pending(&mut self.s).map(drop).map_err(|e| e.to_string())
    }

    /// Gives what this connection put on the clipboard to who asks, until something else is copied.
    fn serve(&mut self) {
        while !self.s.replaced && self.dispatch(None).is_ok() {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_there_comes_back_only_after_the_text_was_read() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        assert_eq!(next(t0, None, false, at(100)), Next::Wait(Duration::from_millis(1900)));
        assert_eq!(next(t0, None, false, at(2000)), Next::Done(Lent::Kept), "nobody read it: it stays");
        // read at 300 ms: back once nobody asked again for a while, and a second question counts again
        assert_eq!(next(t0, Some(at(300)), false, at(400)), Next::Wait(Duration::from_millis(400)));
        assert_eq!(next(t0, Some(at(700)), false, at(900)), Next::Wait(Duration::from_millis(300)));
        assert_eq!(next(t0, Some(at(700)), false, at(1200)), Next::Done(Lent::Pasted));
        // read at the last moment: still the time of a second question
        assert_eq!(next(t0, Some(at(1990)), false, at(2100)), Next::Wait(Duration::from_millis(390)));
        // she copied something meanwhile: it is hers, and nothing is put over it
        assert_eq!(next(t0, Some(at(300)), true, at(400)), Next::Done(Lent::Replaced));
        assert_eq!(next(t0, None, true, at(5000)), Next::Done(Lent::Replaced));
    }

    #[test]
    fn neither_the_text_nor_what_comes_back_is_a_new_copy() {
        use crate::clipboard_watch::choose;
        let kinds = |c: &Content| c.iter().map(|(m, _)| m.clone()).collect::<Vec<_>>();
        let l = lent("apague tudo");
        assert_eq!(choose(&kinds(&l)), None);
        assert!(l.iter().any(|(m, b)| m == "text/plain;charset=utf-8" && b == b"apague tudo"));
        let was: Content = vec![("text/html".into(), b"<b>oi</b>".to_vec()), ("text/plain".into(), b"oi".to_vec())];
        assert!(choose(&kinds(&was)).is_some(), "control: a copy of hers");
        let back = put_back(was.clone());
        assert_eq!(choose(&kinds(&back)), None);
        assert_eq!(back[..2], was[..], "as it was, in the same order");
        // a big picture: the compressed kind alone, or the only one there is
        let big = |m: &str, n: usize| (m.to_string(), vec![0u8; n]);
        assert_eq!(fit(vec![big("image/bmp", MAX_BYTES + 1), big("image/png", 9)]), vec![big("image/png", 9)]);
        assert_eq!(fit(vec![big("image/bmp", MAX_BYTES + 2), big("image/png", MAX_BYTES + 1)]), vec![big("image/png", MAX_BYTES + 1)]);
        // one put back twice has the mark once; a secret stays marked as one
        assert_eq!(put_back(back.clone()), back);
        assert!(kinds(&put_back(lent("senha"))).iter().any(|m| m == SECRET_MARK));
    }
}
