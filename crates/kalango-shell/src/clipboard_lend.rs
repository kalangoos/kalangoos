//! Pastes a text of the shell's own making (a dictation) and leaves the clipboard as it was: what is on it is read first, the
//! text takes its place marked as a password manager marks a secret (no history keeps it, ours included), the window in use
//! gets the paste keys, and then what was there comes back.
//!
//! What the person copied is never lost. The clipboard is taken only when all of what is on it was read (every kind, whole,
//! in memory only) and is still what is there; otherwise it is not touched, and the caller keeps the text for her. It is never
//! given back in part: an html without its picture is not what she copied.
//!
//! Whether the window took the text is seen by who asks for it, never guessed from the keys: when nobody asks (a program that
//! pastes with other keys, no field in use) what was there comes back too, and the caller keeps the text. But a window that is
//! stalled pastes when it goes on, and then it must find the text: while it is in use and behind, nothing comes back.
//!
//! A Wayland connection and a thread of its own for each paste (ext-data-control-v1, as `clipboard_watch`): nothing here waits
//! on the thread of the screens.

use crate::clipboard_watch::{SECRET_MARK, TEXT};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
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
/// How often it is seen whether the window is stalled.
const LOOK: Duration = Duration::from_millis(200);
/// How long what is on the clipboard may take to be read (the program that copied writes it when it can: a picture may be
/// compressed only then).
const READ_WITHIN: Duration = Duration::from_secs(3);

/// The most of a copy that is held, however much memory there is.
const MOST: usize = 1024 * 1024 * 1024;

/// How much of a copy may be held: a quarter of the memory that is free, and never more than `MOST`.
fn room() -> usize {
    let info = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let kib = info.lines().find_map(|l| l.strip_prefix("MemAvailable:")?.split_whitespace().next()?.parse::<usize>().ok());
    // (not known: what a large screen takes uncompressed)
    kib.map_or(64 * 1024 * 1024, |k| k / 4 * 1024).min(MOST)
}

/// What became of the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lent {
    /// The window in use read it. What was on the clipboard is back (or something copied since is there).
    Pasted,
    /// It did not reach a window, and it is not on the clipboard either: what she had copied is there.
    Not(Why),
}

/// Why the text was not pasted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    /// What is on the clipboard could not be read whole: it was not touched.
    Unreadable,
    /// Something was copied at that moment: it is there.
    Copied,
    /// The window in use is not the one the text is for.
    Elsewhere,
    /// Nobody asked for it.
    NoTaker,
    Failed(String),
}

/// What to do with a text that is on the clipboard.
#[derive(Debug, PartialEq)]
enum Next {
    /// nothing, for this long
    Wait(Duration),
    Done(Lent),
}

/// From when it was put there (`since`), when it was last asked for, when the window was last seen stalled (`behind`), and
/// whether another copy took its place.
fn next(since: Instant, asked: Option<Instant>, behind: Option<Instant>, replaced: bool, now: Instant) -> Next {
    if replaced {
        // (read and then replaced: it was pasted; not read: the keys found the other copy)
        return Next::Done(if asked.is_some() { Lent::Pasted } else { Lent::Not(Why::Copied) });
    }
    let (until, then) = match asked {
        Some(t) => (t + QUIET, Lent::Pasted),
        // (one that goes on has the keys to take first)
        None => (behind.map_or(since, |b| b + QUIET).max(since + ASKED_WITHIN), Lent::Not(Why::NoTaker)),
    };
    match until.checked_duration_since(now) {
        Some(d) if !d.is_zero() => Next::Wait(d),
        _ => Next::Done(then),
    }
}

/// Each kind of a copy and its bytes.
type Content = Vec<(String, Arc<Vec<u8>>)>;

/// The text as it is lent: a text of every usual kind, and the mark that keeps it out of any history.
fn lent(text: &str) -> Content {
    let bytes = Arc::new(text.as_bytes().to_vec());
    let mut c: Content = TEXT.iter().map(|m| (m.to_string(), bytes.clone())).collect();
    c.push((SECRET_MARK.into(), Arc::new(b"secret".to_vec())));
    c
}

/// What was on the clipboard, as it goes back: as it came, with the mark of one put back.
fn put_back(mut was: Content) -> Content {
    was.retain(|(m, _)| m != PUT_BACK_MARK);
    was.push((PUT_BACK_MARK.into(), Arc::new(b"1".to_vec())));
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
    /// what was there had been put back by the shell, and not copied since
    ours: bool,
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
fn send(bytes: Arc<Vec<u8>>, fd: OwnedFd) {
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

/// Reads one kind of the copy, until its end: `None` when it fails, takes too long or there is no room for it (`left`, for
/// all the kinds together). The thread that reads never outlives the wait, whatever the other program does.
fn read_kind(mut from: impl Read + AsRawFd, until: Instant, left: &AtomicUsize) -> Option<Vec<u8>> {
    let (mut data, mut part) = (Vec::new(), vec![0u8; 64 * 1024]);
    loop {
        let wait = until.checked_duration_since(Instant::now())?;
        let mut p = libc::pollfd { fd: from.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one descriptor, owned by `from` for the whole call.
        if unsafe { libc::poll(&mut p, 1, wait.as_millis() as i32 + 1) } <= 0 {
            continue;
        }
        match from.read(&mut part) {
            Ok(0) => return Some(data),
            Ok(n) => {
                left.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |l| l.checked_sub(n)).ok()?;
                data.extend_from_slice(&part[..n]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
}

/// Puts `text` in the window in use with `keys` (what presses the paste keys, or says why not), as the head of this file says.
/// `behind` says whether that window is still in use and has yet to take the keys, pressed that long ago. `done` is told once,
/// from another thread, as soon as it is known. The thread goes on for as long as what it put back is on the clipboard.
pub fn lend(
    text: &str, keys: impl FnOnce() -> Result<(), Why> + Send + 'static, behind: impl Fn(Duration) -> bool + Send + 'static,
    done: impl FnOnce(Lent) + Send + 'static,
) {
    let text = text.to_string();
    std::thread::spawn(move || {
        let alone = one();
        let (c, l) = match Clipboard::open() {
            Ok(c) => c.lend(&text, keys, behind, room()),
            Err(e) => (None, Lent::Not(Why::Failed(e))),
        };
        drop(alone);
        done(l);
        if let Some(mut c) = c {
            static END: Mutex<Option<Instant>> = Mutex::new(None);
            let left = secret_left(&mut END.lock().unwrap_or_else(|e| e.into_inner()), c.s.ours, Instant::now());
            c.serve(left);
        }
    });
}

/// How long a password that was on the clipboard stays after it is put back. Who copied it takes it away after a while, and
/// may not do it for a copy that is ours by then.
const SECRET_FOR: Duration = Duration::from_secs(30);

/// How long what is put back may stay if it is a secret: the time counts from the first time it was put back, so that one
/// dictation after another does not keep it there. `end`: of the last one.
fn secret_left(end: &mut Option<Instant>, ours: bool, now: Instant) -> Duration {
    let ends = end.filter(|_| ours).unwrap_or(now + SECRET_FOR);
    *end = Some(ends);
    ends.saturating_duration_since(now)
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
            seat: None, manager: None, offers: HashMap::new(), selection: None, content: (0, vec![]), asked: None, replaced: false, ours: false,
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

    /// What became of the text, and who serves what went back (until something else is copied).
    fn lend(mut self, text: &str, keys: impl FnOnce() -> Result<(), Why>, behind: impl Fn(Duration) -> bool, room: usize) -> (Option<Clipboard>, Lent) {
        let was = match self.read(room) {
            Ok(was) => was,
            Err(why) => return (None, Lent::Not(why)),
        };
        let l = self.paste(text, keys, behind).unwrap_or_else(|e| Lent::Not(Why::Failed(e)));
        match self.give_back(&was) {
            Ok(()) => (Some(self), l),
            // (this connection ended, and took the text with it: another one gives hers back, unless something was copied)
            Err(_) => {
                let again = Clipboard::open().and_then(|mut c| {
                    if c.s.selection.is_none() {
                        c.give_back(&was)?;
                    }
                    Ok(c)
                });
                (again.ok(), l)
            }
        }
    }

    /// The text on the clipboard and the keys, until it is known whether the window took it.
    fn paste(&mut self, text: &str, keys: impl FnOnce() -> Result<(), Why>, behind: impl Fn(Duration) -> bool) -> Result<Lent, String> {
        self.put(lent(text))?;
        let settled = Instant::now() + SETTLE;
        while let Some(d) = settled.checked_duration_since(Instant::now()) {
            self.dispatch(Some(d))?;
        }
        self.s.asked = None;
        if self.s.replaced {
            // (the keys would paste the other copy)
            return Ok(Lent::Not(Why::Copied));
        }
        let since = Instant::now();
        // (no keys, no paste)
        if let Err(why) = keys() {
            return Ok(Lent::Not(why));
        }
        let mut stalled = None;
        loop {
            if self.s.asked.is_none() && !self.s.replaced && behind(since.elapsed()) {
                stalled = Some(Instant::now());
            }
            match next(since, self.s.asked, stalled, self.s.replaced, Instant::now()) {
                Next::Done(l) => return Ok(l),
                Next::Wait(d) => self.dispatch(Some(if self.s.asked.is_none() { d.min(LOOK) } else { d }))?,
            }
        }
    }

    /// What was there comes back, unless something else was copied since: that one stays.
    fn give_back(&mut self, was: &Option<Content>) -> Result<(), String> {
        self.queue.roundtrip(&mut self.s).map_err(|e| e.to_string())?;
        if self.s.replaced {
            return Ok(());
        }
        match was {
            Some(c) => self.put(put_back(c.clone())),
            // (there was nothing)
            None => {
                self.device.set_selection(None);
                self.con.flush().map_err(|e| e.to_string())?;
                self.s.replaced = true;
                Ok(())
            }
        }
    }

    /// All of what is on the clipboard (`None`: it is empty), in at most `room` bytes. An error, and nothing was touched: some
    /// of it did not come, or something else was copied meanwhile.
    fn read(&mut self, room: usize) -> Result<Option<Content>, Why> {
        let Some(offer) = self.s.selection.clone() else { return Ok(None) };
        let mut mimes = self.s.offers.get(&offer.id().protocol_id()).cloned().unwrap_or_default();
        // (our own mark, of a copy put back before: it goes on again)
        self.s.ours = mimes.iter().any(|m| m == PUT_BACK_MARK);
        mimes.retain(|m| m != PUT_BACK_MARK);
        let until = Instant::now() + READ_WITHIN;
        let left = Arc::new(AtomicUsize::new(room));
        let (tx, rx) = mpsc::channel();
        for (i, m) in mimes.iter().enumerate() {
            let Ok((reader, writer)) = os_pipe::pipe() else { return Err(Why::Unreadable) };
            offer.receive(m.clone(), writer.as_fd());
            let (tx, left) = (tx.clone(), left.clone());
            std::thread::spawn(move || {
                let _ = tx.send((i, read_kind(reader, until, &left)));
            });
            // (after the request is sent: the compositor has its own copy of it)
            let _ = self.con.flush();
            drop(writer);
        }
        drop(tx);
        let mut got: Vec<(usize, Vec<u8>)> = Vec::new();
        for (i, data) in rx {
            got.push((i, data.ok_or(Why::Unreadable)?));
        }
        // (in the order they were offered: some programs take the first one)
        got.sort_by_key(|(i, _)| *i);
        self.queue.roundtrip(&mut self.s).map_err(|e| Why::Failed(e.to_string()))?;
        if self.s.selection.as_ref().map(|o| o.id()) != Some(offer.id()) {
            return Err(Why::Copied);
        }
        Ok(Some(got.into_iter().map(|(i, d)| (mimes[i].clone(), Arc::new(d))).collect()))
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

    /// Gives what this connection put on the clipboard to who asks, until something else is copied; a secret, for `secret_for`
    /// at most.
    fn serve(&mut self, secret_for: Duration) {
        let end = self.s.content.1.iter().any(|(m, _)| m == SECRET_MARK).then(|| Instant::now() + secret_for);
        while !self.s.replaced {
            let left = end.map(|e| e.saturating_duration_since(Instant::now()));
            if left.is_some_and(|l| l.is_zero()) {
                // (what was copied until now stays; the protocol has no "only if it is still mine")
                if self.queue.roundtrip(&mut self.s).is_ok() && !self.s.replaced {
                    self.device.set_selection(None);
                    let _ = self.queue.roundtrip(&mut self.s);
                }
                return;
            }
            if self.dispatch(left).is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_there_comes_back_only_after_the_text_was_read() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let next = |since, asked, replaced, now| super::next(since, asked, None, replaced, now);
        assert_eq!(next(t0, None, false, at(100)), Next::Wait(Duration::from_millis(1900)));
        assert_eq!(next(t0, None, false, at(2000)), Next::Done(Lent::Not(Why::NoTaker)), "nobody read it");
        // read at 300 ms: back once nobody asked again for a while, and a second question counts again
        assert_eq!(next(t0, Some(at(300)), false, at(400)), Next::Wait(Duration::from_millis(400)));
        assert_eq!(next(t0, Some(at(700)), false, at(900)), Next::Wait(Duration::from_millis(300)));
        assert_eq!(next(t0, Some(at(700)), false, at(1200)), Next::Done(Lent::Pasted));
        // read at the last moment: still the time of a second question
        assert_eq!(next(t0, Some(at(1990)), false, at(2100)), Next::Wait(Duration::from_millis(390)));
        // she copied something meanwhile: it is hers, and nothing is put over it
        assert_eq!(next(t0, Some(at(300)), true, at(400)), Next::Done(Lent::Pasted));
        assert_eq!(next(t0, None, true, at(5000)), Next::Done(Lent::Not(Why::Copied)), "and the window never got the text");
        // a stalled window: not while it is, nor right after, when it has the keys to take
        let stalled = |behind, asked, now| super::next(t0, asked, Some(at(behind)), false, at(now));
        assert_eq!(stalled(4900, None, 5000), Next::Wait(Duration::from_millis(400)));
        assert_eq!(stalled(4900, None, 5400), Next::Done(Lent::Not(Why::NoTaker)), "it went on, and no field took it");
        assert_eq!(stalled(4900, Some(at(5000)), 5500), Next::Done(Lent::Pasted));
        assert_eq!(stalled(100, None, 700), Next::Wait(Duration::from_millis(1300)), "never sooner than the others");
    }

    #[test]
    fn one_dictation_after_another_does_not_keep_a_password() {
        let (t0, mut end) = (Instant::now(), None);
        let at = |s: u64| t0 + Duration::from_secs(s);
        assert_eq!(secret_left(&mut end, false, at(0)), Duration::from_secs(30));
        assert_eq!(secret_left(&mut end, true, at(20)), Duration::from_secs(10));
        assert_eq!(secret_left(&mut end, true, at(29)), Duration::from_secs(1), "the first end still counts");
        assert_eq!(secret_left(&mut end, true, at(40)), Duration::ZERO);
        assert_eq!(secret_left(&mut end, false, at(50)), Duration::from_secs(30), "another copy of hers");
    }

    #[test]
    fn neither_the_text_nor_what_comes_back_is_a_new_copy() {
        use crate::clipboard_watch::choose;
        let kinds = |c: &Content| c.iter().map(|(m, _)| m.clone()).collect::<Vec<_>>();
        let l = lent("apague tudo");
        assert_eq!(choose(&kinds(&l)), None);
        assert!(l.iter().any(|(m, b)| m == "text/plain;charset=utf-8" && b.as_slice() == b"apague tudo"));
        let was: Content = vec![("text/html".into(), Arc::new(b"<b>oi</b>".to_vec())), ("text/plain".into(), Arc::new(b"oi".to_vec()))];
        assert!(choose(&kinds(&was)).is_some(), "control: a copy of hers");
        let back = put_back(was.clone());
        assert_eq!(choose(&kinds(&back)), None);
        assert_eq!(back[..2], was[..], "as it was, in the same order");
        // one put back twice has the mark once; a secret stays marked as one
        assert_eq!(put_back(back.clone()), back);
        assert!(kinds(&put_back(lent("senha"))).iter().any(|m| m == SECRET_MARK));
    }
}

/// With a real compositor and other programs copying and pasting (each one a Wayland connection of its own):
/// `KALANGO_TESTE_NIRI=1 WAYLAND_DISPLAY=… cargo test -p kalango-shell lent_for_real`, never in the person's session (it
/// changes the clipboard).
#[cfg(test)]
mod with_a_compositor {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn kind(m: &str, bytes: Vec<u8>) -> (String, Arc<Vec<u8>>) {
        (m.into(), Arc::new(bytes))
    }

    fn picture(mib: usize) -> Vec<u8> {
        (0..mib * 1024 * 1024).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect()
    }

    /// A program copies, and answers who asks only after `slow`.
    fn copy(content: Content, slow: Duration) {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut c = Clipboard::open().unwrap();
            c.put(content).unwrap();
            tx.send(()).unwrap();
            std::thread::sleep(slow);
            c.serve(SECRET_FOR);
        });
        rx.recv().unwrap();
    }

    /// What another program finds on the clipboard, without the shell's mark.
    fn there() -> Content {
        Clipboard::open().unwrap().read(MOST).unwrap().unwrap_or_default()
    }

    /// The window in use: pastes the text when the keys come.
    fn window(read: mpsc::Sender<String>) -> impl FnOnce() -> Result<(), Why> + Send + 'static {
        move || {
            std::thread::spawn(move || {
                let c = there();
                let text = c.iter().find(|(m, _)| TEXT.contains(&m.as_str())).map(|(_, b)| String::from_utf8_lossy(b).into_owned());
                read.send(text.unwrap_or_default()).unwrap();
            });
            Ok(())
        }
    }

    fn lend_to(text: &str, keys: impl FnOnce() -> Result<(), Why> + Send + 'static) -> Lent {
        let (tx, rx) = mpsc::channel();
        lend(text, keys, |_| false, move |l| tx.send(l).unwrap());
        rx.recv_timeout(Duration::from_secs(30)).unwrap()
    }

    /// `lend_to` with nobody pressing the keys: whether they were to be pressed.
    fn lend_unpressed(text: &str) -> (Lent, bool) {
        let pressed = Arc::new(AtomicBool::new(false));
        let p = pressed.clone();
        let l = lend_to(text, move || {
            p.store(true, Ordering::Relaxed);
            Ok(())
        });
        (l, pressed.load(Ordering::Relaxed))
    }

    #[test]
    fn lent_for_real() {
        if std::env::var_os("KALANGO_TESTE_NIRI").is_none() {
            // (straight to the output: the tests' own is shown only for one that fails, and a skipped one passes)
            let how = if std::env::var_os("GITHUB_ACTIONS").is_some() { "::warning title=Teste pulado::" } else { "" };
            let _ = writeln!(std::io::stdout(), "{how}lent_for_real (o ditado colado, num compositor de verdade) foi pulado: sem KALANGO_TESTE_NIRI");
            return;
        }
        let now = Duration::ZERO;
        // a picture and its html, as a browser offers them, through two dictations in a row; small, large and very large
        for mib in [3, 9, 65] {
            let hers = vec![kind("text/html", b"<img src=x>".to_vec()), kind("image/png", picture(mib))];
            copy(hers.clone(), now);
            for words in ["primeiro ditado", "segundo ditado"] {
                let (tx, rx) = mpsc::channel();
                assert_eq!(lend_to(words, window(tx)), Lent::Pasted, "{mib} MiB, {words}");
                assert_eq!(rx.recv_timeout(Duration::from_secs(10)).unwrap(), words);
                assert!(there() == hers, "{mib} MiB, after {words}: every kind is back, whole and in order");
            }
        }
        let word = |w: &str| vec![kind("text/plain;charset=utf-8", w.as_bytes().to_vec())];
        // nobody pastes: hers is back
        copy(word("dela"), now);
        assert_eq!(lend_unpressed("ninguém cola"), (Lent::Not(Why::NoTaker), true));
        assert_eq!(there(), word("dela"));
        // a stalled window pastes only when it goes on: the text, and hers is back after that
        let (tx, rx) = mpsc::channel();
        let (went_on, seen) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (l, w) = (mpsc::channel(), went_on.clone());
        let keys = move || {
            std::thread::spawn(move || {
                std::thread::sleep(ASKED_WITHIN + Duration::from_secs(2));
                w.store(true, Ordering::Relaxed);
                window(tx)().unwrap();
            });
            Ok(())
        };
        let s = seen.clone();
        lend("janela travada", keys, move |_| !went_on.load(Ordering::Relaxed) && { s.store(true, Ordering::Relaxed); true }, move |x| l.0.send(x).unwrap());
        assert_eq!(l.1.recv_timeout(Duration::from_secs(30)).unwrap(), Lent::Pasted);
        assert!(seen.load(Ordering::Relaxed) && rx.recv_timeout(Duration::from_secs(10)).unwrap() == "janela travada");
        assert_eq!(there(), word("dela"));
        // another window is in use when the keys were to be pressed
        assert_eq!(lend_to("outra janela", || Err(Why::Elsewhere)), Lent::Not(Why::Elsewhere));
        assert_eq!(there(), word("dela"));
        // it does not fit in what may be held: never touched
        let (c, l) = Clipboard::open().unwrap().lend("sem lugar", || panic!("keys"), |_| false, 3);
        assert!(c.is_none() && l == Lent::Not(Why::Unreadable));
        assert_eq!(there(), word("dela"));
        // the program that copied takes longer than is waited: never touched
        copy(word("lenta"), READ_WITHIN + Duration::from_secs(1));
        assert_eq!(lend_unpressed("dona lenta"), (Lent::Not(Why::Unreadable), false));
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(there(), word("lenta"), "it answers when it can");
        // something is copied while hers is read
        copy(word("antiga"), Duration::from_millis(900));
        let copier = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            copy(vec![kind("text/plain", b"nova".to_vec())], now);
        });
        assert_eq!(lend_unpressed("cópia durante a leitura"), (Lent::Not(Why::Copied), false));
        copier.join().unwrap();
        assert_eq!(there(), vec![kind("text/plain", b"nova".to_vec())]);
        // something is copied between the text and the keys
        let copier = std::thread::spawn(move || {
            let mut c = Clipboard::open().unwrap();
            let secret = |c: &Clipboard| {
                c.s.selection.as_ref().and_then(|o| c.s.offers.get(&o.id().protocol_id())).is_some_and(|k| k.iter().any(|m| m == SECRET_MARK))
            };
            while !secret(&c) {
                c.dispatch(Some(Duration::from_secs(5))).unwrap();
            }
            copy(vec![kind("text/plain", b"mais nova".to_vec())], now);
        });
        assert_eq!(lend_unpressed("cópia antes das teclas"), (Lent::Not(Why::Copied), false));
        copier.join().unwrap();
        assert_eq!(there(), vec![kind("text/plain", b"mais nova".to_vec())]);
        // a password that was put back does not stay; what is no password does
        for (content, stays) in [(put_back(lent("senha")), false), (put_back(word("dela")), true)] {
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let mut c = Clipboard::open().unwrap();
                c.put(content).unwrap();
                tx.send(()).unwrap();
                c.serve(Duration::from_millis(600));
            });
            rx.recv().unwrap();
            assert!(!there().is_empty());
            std::thread::sleep(Duration::from_millis(1200));
            assert_eq!(!there().is_empty(), stays);
        }
    }
}
