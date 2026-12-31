//! One worker thread per app. It alone talks to that app through Accessibility, so an app that
//! hangs delays nothing but its own windows.

use crate::app::{Event, post};
use crate::ffi::{self, Cf, Element, Id, NIL, Observer, Size, boolean, name, string};
use crate::geom::{Point, Rect};
use crate::tree::Wid;
use crate::world::{Kind, Report};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub enum Req {
    /// Look at the app's windows again.
    Sync,
    ReadFocus,
    /// `quick`: a step of an animation; skip the read-back.
    SetFrame { wid: Wid, rect: Rect, seq: u64, quick: bool },
    Raise(Wid),
    Close(Wid),
    Minimize(Wid),
    NativeFullscreen(Wid, Option<bool>),
    Stop,
}

struct Shared {
    queue: Mutex<Vec<Req>>,
    /// The thread's run loop and the source that wakes it.
    wake: OnceLock<(Cf, Cf)>,
}

pub struct Worker(Arc<Shared>);

impl Worker {
    pub fn start(pid: i32, bundle: String) -> Worker {
        let shared = Arc::new(Shared { queue: Mutex::new(vec![Req::Sync]), wake: OnceLock::new() });
        let theirs = shared.clone();
        let run = move || State::new(pid, bundle).run(&theirs);
        std::thread::Builder::new().name(format!("app {pid}")).stack_size(512 << 10).spawn(run).expect("a thread");
        Worker(shared)
    }
    pub fn send(&self, r: Req) {
        self.0.queue.lock().expect("not poisoned").push(r);
        if let Some((rl, src)) = self.0.wake.get() {
            unsafe {
                ffi::CFRunLoopSourceSignal(src.id());
                ffi::CFRunLoopWakeUp(rl.id());
            }
        }
    }
}

/// Let the workers finish, so that no app is left with a setting that one had changed for the moment (`calm_ui`).
pub fn finish(all: impl Iterator<Item = Worker>, patience: Duration) -> bool {
    let threads: Vec<_> = all.map(|w| Arc::downgrade(&w.0)).collect(); // Dropping a worker tells it to stop.
    let end = Instant::now() + patience;
    while threads.iter().any(|t| t.strong_count() > 0) {
        if Instant::now() >= end {
            return false; // Its app hangs.
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.send(Req::Stop);
    }
}

/// What the observer callback saw since the worker last looked. Same thread, so plain cells.
#[derive(Default)]
struct Seen {
    windows: Cell<bool>,
    created: RefCell<Vec<Element>>,
    focus: Cell<bool>,
    moved: RefCell<Vec<Wid>>,
}

extern "C" fn observed(_: Id, element: Id, notification: Id, refcon: Id) {
    let seen = unsafe { &*refcon.cast::<Seen>() };
    let is = |n: Id| unsafe { ffi::CFEqual(notification, n) != 0 };
    if is(name!("AXWindowMoved")) || is(name!("AXWindowResized")) {
        if let Some(w) = ffi::window_of(element) {
            let mut m = seen.moved.borrow_mut();
            if !m.contains(&w) {
                m.push(w);
            }
        }
    } else if is(name!("AXFocusedWindowChanged")) {
        seen.focus.set(true);
    } else {
        if is(name!("AXWindowCreated")) {
            seen.created.borrow_mut().extend(Cf::keep(element).map(Element));
        }
        seen.windows.set(true);
    }
}

struct Known {
    el: Element,
    /// `None`: not a window Tilescape should manage.
    kind: Option<Kind>,
    report: Report,
    born: Instant,
    /// Since when it is on its way into or out of full screen.
    changing: Option<Instant>,
}

struct State {
    pid: i32,
    bundle: String,
    app: Element,
    observer: Option<Observer>,
    seen: Box<Seen>,
    wins: HashMap<Wid, Known>,
    /// Windows the app announced but does not list, and since when.
    unlisted: Vec<(Element, Instant)>,
    sent: Option<Vec<Report>>,
    /// When to look at the windows again unprompted, and how long to wait after a failure.
    again: Option<Instant>,
    backoff: Duration,
    /// Turn the app's own animated resizing back on at this time.
    restore_ui: Option<Instant>,
}

/// Apps finish setting up a new window after announcing it; its type can change meanwhile.
const SETTLING: Duration = Duration::from_millis(1200);

impl State {
    fn new(pid: i32, bundle: String) -> State {
        State {
            pid,
            bundle,
            app: Element::app(pid),
            observer: None,
            seen: Box::default(),
            wins: HashMap::new(),
            unlisted: vec![],
            sent: None,
            again: None,
            backoff: Duration::from_millis(50),
            restore_ui: None,
        }
    }

    fn run(mut self, shared: &Shared) {
        extern "C" fn nothing(_: Id) {}
        let source = ffi::loop_source(nothing);
        unsafe {
            let rl = ffi::CFRunLoopGetCurrent();
            ffi::CFRunLoopAddSource(rl, source.id(), ffi::kCFRunLoopDefaultMode);
            let _ = shared.wake.set((Cf::keep(rl).expect("a run loop"), source));
        }
        loop {
            let mut todo = std::mem::take(&mut *shared.queue.lock().expect("not poisoned"));
            if todo.iter().any(|r| matches!(r, Req::Stop)) {
                break;
            }
            // Only the last position asked for matters.
            let last: HashMap<Wid, u64> = todo.iter().filter_map(|r| if let Req::SetFrame { wid, seq, .. } = r { Some((*wid, *seq)) } else { None }).collect();
            todo.retain(|r| if let Req::SetFrame { wid, seq, .. } = r { last[wid] == *seq } else { true });
            let idle = todo.is_empty();
            ffi::pooled(|| {
                todo.into_iter().for_each(|r| self.handle(r));
                self.follow_up();
            });
            if !idle {
                continue; // More may have arrived while those were being done.
            }
            let now = Instant::now();
            let next = [self.again, self.restore_ui].into_iter().flatten().min();
            let wait = next.map_or(1e9, |t| t.saturating_duration_since(now).as_secs_f64());
            unsafe { ffi::CFRunLoopRunInMode(ffi::kCFRunLoopDefaultMode, wait, 1) };
        }
        if let Some(o) = &self.observer {
            unsafe { ffi::CFRunLoopRemoveSource(ffi::CFRunLoopGetCurrent(), o.source(), ffi::kCFRunLoopDefaultMode) };
        }
        if self.restore_ui.is_some() {
            self.app.set_bool(name!("AXEnhancedUserInterface"), true);
        }
    }

    /// Act on what the observer noticed and on timers that ran out.
    fn follow_up(&mut self) {
        let now = Instant::now();
        let due = self.again.is_some_and(|t| t <= now);
        if self.seen.windows.take() || due {
            self.again = None;
            self.sync();
        }
        if self.seen.focus.take() {
            self.read_focus();
        }
        for w in self.seen.moved.take() {
            let Some(k) = self.wins.get_mut(&w) else { continue };
            if let Some(r) = frame(&k.el).filter(|r| !r.near(&k.report.frame, 0.5)) {
                k.report.frame = r;
                if k.kind.is_some() {
                    post(Event::Frame { wid: w, rect: r });
                }
            }
        }
        if self.restore_ui.is_some_and(|t| t <= now) {
            self.app.set_bool(name!("AXEnhancedUserInterface"), true);
            self.restore_ui = None;
        }
    }

    fn observe(&mut self) -> bool {
        if self.observer.is_some() {
            return true;
        }
        let Some(o) = Observer::new(self.pid, observed) else { return false };
        let refcon: Id = (&raw const *self.seen).cast_mut().cast();
        if o.add(&self.app, name!("AXWindowCreated"), refcon) != 0 {
            return false; // Still launching.
        }
        o.add(&self.app, name!("AXFocusedWindowChanged"), refcon);
        unsafe { ffi::CFRunLoopAddSource(ffi::CFRunLoopGetCurrent(), o.source(), ffi::kCFRunLoopDefaultMode) };
        self.observer = Some(o);
        true
    }

    fn retry(&mut self) {
        self.again = Some(Instant::now() + self.backoff);
        self.backoff = (self.backoff * 2).min(Duration::from_secs(5));
    }

    /// Read the app's windows and report them if anything changed.
    fn sync(&mut self) {
        let list = if self.observe() { self.app.get(name!("AXWindows")) } else { Err(ffi::AX_CANNOT_COMPLETE) };
        let mut list: Vec<Element> = match list {
            Ok(l) => ffi::items(&l).into_iter().filter_map(Cf::keep).map(Element).collect(),
            Err(e) if e == ffi::AX_CANNOT_COMPLETE => {
                if self.sent.is_none() {
                    post(Event::Windows { pid: self.pid, list: vec![], focused: None }); // Do not hold up the start.
                    self.sent = Some(vec![]);
                }
                return self.retry();
            }
            Err(_) => vec![],
        };
        let now = Instant::now();
        // Apps leave out windows on a Space that is not showing, as when one opens on the desktop
        // while another app fills the screen. Those are known from their announcement only.
        self.unlisted.extend(self.seen.created.take().into_iter().map(|e| (e, now)));
        self.unlisted.retain(|(e, since)| {
            let Some(id) = e.window_id().filter(|id| !self.wins.contains_key(id)) else { return false };
            let away = ffi::has_space(id) && ffi::server_window(id).is_some_and(|w| !w.on_screen);
            if away {
                list.push(Element(e.0.clone()));
            }
            !away && now.duration_since(*since) < SETTLING
        });
        if !self.unlisted.is_empty() {
            self.again = Some(now + Duration::from_millis(150));
        }
        let (mut listed, mut silent) = (vec![], false);
        for el in list {
            let Some(id) = el.window_id() else { continue };
            listed.push(id);
            let known = self.wins.contains_key(&id);
            if !known {
                self.subscribe(&el);
                let report = Report { id, kind: Kind::Tile, title: String::new(), frame: Rect::default(), minimized: false, native_full: false };
                self.wins.insert(id, Known { el, kind: None, report, born: now, changing: None });
            }
            silent |= self.read(id, now).is_err_and(|e| e == ffi::AX_CANNOT_COMPLETE) && self.wins[&id].kind.is_none();
        }
        // Accessibility leaves out windows on other Spaces and of hidden apps, so a missing
        // window is gone only if the window server agrees. On its way into or out of full screen
        // a window is on no Space at all, for about half a second.
        self.wins.retain(|id, k| {
            if listed.contains(id) || k.el.window_id().is_some() && (k.report.minimized || ffi::has_space(*id)) {
                k.changing = None;
                return true;
            }
            k.report.native_full |= k.el.get(name!("AXFullScreen")).ok().and_then(|v| boolean(v.id())) == Some(true);
            k.report.native_full && k.el.window_id().is_some() && now.duration_since(*k.changing.get_or_insert(now)) < SETTLING
        });
        if self.wins.values().any(|k| k.changing.is_some() || now.duration_since(k.born) < SETTLING) {
            self.again = Some(now + Duration::from_millis(150));
        }
        // The app hung between the list and a new window: nobody else would ask about that one again.
        if silent {
            self.retry();
        } else {
            self.backoff = Duration::from_millis(50);
        }

        let mut out: Vec<Report> = self.wins.values().filter_map(|k| Some(Report { kind: k.kind?, ..k.report.clone() })).collect();
        out.sort_by_key(|r| r.id);
        let same = |a: &Report, b: &Report| (a.id, a.kind, a.minimized, a.native_full) == (b.id, b.kind, b.minimized, b.native_full);
        let changed = self.sent.as_ref().is_none_or(|s| s.len() != out.len() || !s.iter().zip(&out).all(|(a, b)| same(a, b)));
        if changed {
            self.sent = Some(out.clone());
            post(Event::Windows { pid: self.pid, list: out, focused: self.focused_window() });
        }
    }

    fn subscribe(&self, el: &Element) {
        let Some(o) = &self.observer else { return };
        let refcon: Id = (&raw const *self.seen).cast_mut().cast();
        for n in [
            name!("AXUIElementDestroyed"),
            name!("AXWindowMoved"),
            name!("AXWindowResized"),
            name!("AXWindowMiniaturized"),
            name!("AXWindowDeminiaturized"),
        ] {
            o.add(el, n, refcon);
        }
    }

    fn read(&mut self, id: Wid, now: Instant) -> Result<(), i32> {
        let k = self.wins.get_mut(&id).expect("listed");
        let attrs = [
            name!("AXPosition"),
            name!("AXSize"),
            name!("AXMinimized"),
            name!("AXFullScreen"),
            name!("AXTitle"),
            name!("AXSubrole"),
            name!("AXCloseButton"),
            name!("AXFullScreenButton"),
            name!("AXIdentifier"),
        ];
        let v = k.el.get_all(&attrs)?;
        if v.len() != attrs.len() {
            return Ok(());
        }
        let r = &mut k.report;
        if let Some(f) = ffi::ax_rect(v[0].id(), v[1].id()) {
            if k.kind.is_none() {
                r.frame = f;
            } else if !f.near(&r.frame, 0.5) {
                self.seen.moved.borrow_mut().push(id); // `follow_up` tells of it. Noted here, it would go unnoticed.
            }
        }
        r.minimized = boolean(v[2].id()).unwrap_or(false);
        r.native_full = boolean(v[3].id()).unwrap_or(false);
        r.title = string(v[4].id()).unwrap_or_default();
        // Minimized windows call themselves dialogs, so keep the earlier answer for those.
        let young = now.duration_since(k.born) < SETTLING;
        if (k.kind.is_none() || young) && (!r.minimized || k.kind.is_none()) && !r.native_full {
            // Only elements answer to attribute reads, so an error value here means "no button".
            let button = |b: &Cf| Element(b.clone()).get(name!("AXEnabled")).ok().map(|e| boolean(e.id()).unwrap_or(false));
            let traits = Traits {
                bundle: &self.bundle,
                subrole: &string(v[5].id()).unwrap_or_default(),
                identifier: &string(v[8].id()).unwrap_or_default(),
                layer: ffi::server_window(id).map_or(0, |w| w.layer),
                close: button(&v[6]).is_some(),
                full_screen: button(&v[7]),
                minimized: r.minimized,
            };
            k.kind = classify(&traits);
        } else if r.native_full && k.kind.is_none() {
            k.kind = Some(Kind::Tile);
        }
        Ok(())
    }

    fn focused_window(&self) -> Option<Wid> {
        self.app.get(name!("AXFocusedWindow")).ok().and_then(|w| ffi::window_of(w.id()))
    }

    fn read_focus(&mut self) {
        let wid = self.focused_window();
        if wid.is_some_and(|w| !self.wins.contains_key(&w)) {
            self.sync(); // Focused before it was announced.
        }
        post(Event::Focused { pid: self.pid, wid });
    }

    fn handle(&mut self, r: Req) {
        match r {
            Req::Sync => self.sync(),
            Req::ReadFocus => self.read_focus(),
            Req::SetFrame { wid, rect, seq, quick } => self.set_frame(wid, rect, seq, quick),
            Req::Raise(w) => {
                if let Some(k) = self.wins.get(&w) {
                    k.el.set_bool(name!("AXMain"), true);
                    k.el.act(name!("AXRaise"));
                }
            }
            Req::Close(w) => {
                if let Some(b) = self.wins.get(&w).and_then(|k| k.el.get(name!("AXCloseButton")).ok()) {
                    Element(b).act(name!("AXPress"));
                }
            }
            Req::Minimize(w) => {
                if let Some(k) = self.wins.get(&w) {
                    k.el.set_bool(name!("AXMinimized"), true);
                }
            }
            Req::NativeFullscreen(w, on) => {
                if let Some(k) = self.wins.get(&w) {
                    k.el.set_bool(name!("AXFullScreen"), on.unwrap_or(!k.report.native_full));
                }
            }
            Req::Stop => {}
        }
    }

    fn set_frame(&mut self, wid: Wid, want: Rect, seq: u64, quick: bool) {
        self.calm_ui();
        let Some(k) = self.wins.get_mut(&wid) else { return post(Event::Placed { wid, seq, rect: None }) };
        let pos = ffi::ax_point(Point { x: want.x, y: want.y });
        let size = ffi::ax_size(Size { w: want.w, h: want.h });
        k.el.set(name!("AXPosition"), &pos);
        if !k.report.frame.same_size(&want, 0.5) {
            k.el.set(name!("AXSize"), &size);
        } else if quick {
            k.report.frame = want;
            return;
        }
        if quick {
            k.report.frame = want;
            return;
        }
        let mut got = frame(&k.el);
        // Some apps clamp the size to the screen they were on before the move.
        if got.is_some_and(|g| !g.near(&want, 1.0)) {
            k.el.set(name!("AXSize"), &size);
            k.el.set(name!("AXPosition"), &pos);
            got = frame(&k.el);
        }
        if let Some(g) = got {
            k.report.frame = g;
        }
        post(Event::Placed { wid, seq, rect: got });
    }

    /// Apps in this mode (Chrome with some assistive tools, for one) animate every resize
    /// themselves, which looks broken under ours. Switch it off while Tilescape is at work.
    fn calm_ui(&mut self) {
        let attr = name!("AXEnhancedUserInterface");
        if self.restore_ui.is_some() || self.app.get(attr).ok().and_then(|v| boolean(v.id())) == Some(true) {
            if self.restore_ui.is_none() {
                self.app.set_bool(attr, false);
            }
            self.restore_ui = Some(Instant::now() + Duration::from_secs(3));
        }
    }
}

fn frame(el: &Element) -> Option<Rect> {
    let v = el.get_all(&[name!("AXPosition"), name!("AXSize")]).ok()?;
    ffi::ax_rect(v.first().map_or(NIL, Cf::id), v.get(1).map_or(NIL, Cf::id))
}

struct Traits<'a> {
    bundle: &'a str,
    subrole: &'a str,
    identifier: &'a str,
    layer: i32,
    close: bool,
    /// Whether the full-screen button exists, and is enabled.
    full_screen: Option<bool>,
    minimized: bool,
}

/// Apps whose normal windows lack a usable full-screen button.
const NO_BUTTON_NEEDED: &[&str] = &[
    "com.google.Chrome",
    "com.apple.ActivityMonitor",
    "org.alacritty",
    "net.kovidgoyal.kitty",
    "com.github.wez.wezterm",
    "com.googlecode.iterm2",
    "org.gnu.Emacs",
    "com.microsoft.VSCode",
    "com.valvesoftware.steam",
    "org.gimp.gimp-2.10",
    "org.qutebrowser.qutebrowser",
];

/// Tile it, float it, or leave it alone.
fn classify(t: &Traits) -> Option<Kind> {
    if std::env::var_os("TILESCAPE_ONLY_PIDS").is_some() {
        return (t.layer == 0 && t.subrole == "AXStandardWindow").then_some(Kind::Tile); // Test windows are plain on purpose; see scripts/sandbox.sh.
    }
    let standard = t.subrole == "AXStandardWindow";
    // Tooltips, menus, the pill shown while sharing a window, Ghostty's drop-down terminal.
    let popup = t.layer != 0 && !matches!(t.subrole, "AXDialog" | "AXSystemDialog")
        || !standard && !t.close && t.subrole != "AXDialog"
        || t.identifier == "com.mitchellh.ghostty.quickTerminal";
    if popup {
        return None;
    }
    if t.minimized {
        return Some(Kind::Tile);
    }
    if !standard {
        return Some(Kind::Float);
    }
    // Windows that cannot go full screen are not made to be large: settings, copy progress, ...
    // Ghostty without title bars has neither button, which is fine.
    let bare = t.bundle == "com.mitchellh.ghostty" && !t.close;
    let big = t.full_screen == Some(true) || bare || NO_BUTTON_NEEDED.contains(&t.bundle);
    Some(if big { Kind::Tile } else { Kind::Float })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workers_finish_when_told() {
        let all: Vec<Worker> = (0..3).map(|_| Worker::start(std::process::id() as i32, String::new())).collect();
        assert!(finish(all.into_iter(), Duration::from_secs(5)));
    }

    #[test]
    fn sorts_windows_the_way_aerospace_does() {
        let base = Traits { bundle: "x", subrole: "AXStandardWindow", identifier: "", layer: 0, close: true, full_screen: Some(true), minimized: false };
        assert_eq!(classify(&base), Some(Kind::Tile));
        assert_eq!(classify(&Traits { full_screen: Some(false), ..base }), Some(Kind::Float), "System Settings");
        assert_eq!(classify(&Traits { subrole: "AXDialog", full_screen: None, close: false, ..base }), Some(Kind::Float), "file picker");
        assert_eq!(classify(&Traits { subrole: "AXUnknown", full_screen: None, close: false, ..base }), None, "tooltip");
        assert_eq!(classify(&Traits { layer: 3, ..base }), None, "always-on-top panel");
        let ghostty = Traits { bundle: "com.mitchellh.ghostty", ..base };
        assert_eq!(classify(&Traits { close: false, full_screen: None, ..ghostty }), Some(Kind::Tile), "no title bar");
        assert_eq!(classify(&Traits { identifier: "com.mitchellh.ghostty.quickTerminal", ..ghostty }), None);
        assert_eq!(classify(&Traits { bundle: "com.google.Chrome", full_screen: Some(false), ..base }), Some(Kind::Tile), "dragged-out tab");
    }
}
