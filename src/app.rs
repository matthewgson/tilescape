//! The running app: events come in, the `World` decides, and the differences go out to the
//! per-app workers, the stage and the keyboard focus. Everything here is on the main thread, and
//! nothing here waits for another app.

use crate::ax::{self, Req, Worker};
use crate::command::{self, Command};
use crate::config::{self, Style};
use crate::events::{Feed, Subscriber};
use crate::ffi::{self, Cf, Id, NIL, msg, name};
use crate::fx::{Change, Fx};
use crate::geom::{Point, Rect};
use crate::keys::Keys;
use crate::motion::Motion;
use crate::tree::Wid;
use crate::world::{self, Effect, Kind, Report, Shown, Verdict, World};
use crate::{aerospace, ipc, query, screen};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::os::unix::process::CommandExt;
use std::sync::{Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

pub enum Event {
    /// The complete list of an app's windows.
    Windows { pid: i32, list: Vec<Report>, focused: Option<Wid> },
    /// An app's own idea of its focused window.
    Focused { pid: i32, wid: Option<Wid> },
    /// A window moved, and not because Tilescape moved it.
    Frame { wid: Wid, rect: Rect },
    /// A window was moved as asked; `rect` is what it settled for.
    Placed { wid: Wid, seq: u64, rect: Option<Rect> },
    Key { keys: u32, down: bool },
    Cli { args: Vec<String>, reply: mpsc::Sender<ipc::Reply> },
    Subscribe(Subscriber),
    /// The main loop is running.
    Running,
    AppStarted(i32),
    AppGone(i32),
    AppActivated(i32),
    AppHidden(i32, bool),
    ScreensChanged,
    /// An app went full screen or came back, or the user went to another Space.
    SpaceChanged,
    Woke,
    MouseUp,
    /// With the exit code: see `App::stop`.
    Stop(i32),
}

static INBOX: Mutex<Vec<Event>> = Mutex::new(vec![]);
static MAIN: OnceLock<(Cf, Cf)> = OnceLock::new();
thread_local!(static APP: RefCell<Option<App>> = const { RefCell::new(None) });

/// Hand an event to the main thread, from any thread.
pub fn post(e: Event) {
    INBOX.lock().expect("not poisoned").push(e);
    if let Some((rl, src)) = MAIN.get() {
        unsafe {
            ffi::CFRunLoopSourceSignal(src.id());
            ffi::CFRunLoopWakeUp(rl.id());
        }
    }
}

extern "C" fn drain(_: Id) {
    ffi::pooled(|| {
        APP.with(|a| {
            // Busy means AppKit ran the loop inside one of our own calls; that call drains after.
            let Ok(mut a) = a.try_borrow_mut() else { return };
            let Some(app) = a.as_mut() else { return };
            loop {
                let events = std::mem::take(&mut *INBOX.lock().expect("not poisoned"));
                if events.is_empty() {
                    break;
                }
                events.into_iter().for_each(|e| app.handle(e));
                app.finish();
            }
        });
    });
}

extern "C" fn timer(_: Id, _: Id) {
    ffi::pooled(|| APP.with(|a| a.try_borrow_mut().ok().and_then(|mut a| a.as_mut().map(App::finish))));
}

/// The frame last asked of a window.
struct Sent {
    rect: Rect,
    seq: u64,
    parked: bool,
    settled: bool,
    /// What it settled for.
    got: Rect,
    /// Times the app moved it back, and when last.
    strikes: u8,
    struck: Instant,
}

/// Real windows moving step by step, when pictures are not available.
struct Live {
    items: Vec<(Wid, Rect, Rect)>,
    began: Instant,
    motion: Motion,
}

impl Live {
    /// Where the windows that `moves` leaves alone were going. A new movement ends this one, and they
    /// would stop halfway.
    fn unfinished(self, moves: &[(Wid, Rect, bool)]) -> impl Iterator<Item = (Wid, Rect)> {
        self.items.into_iter().filter(|i| !moves.iter().any(|m| m.0 == i.0)).map(|i| (i.0, i.2))
    }
}

struct Drag {
    wid: Wid,
    resizing: bool,
    rect: Rect,
}

pub struct App {
    world: World,
    fx: Fx,
    keys: Keys,
    workers: HashMap<i32, Worker>,
    exits: ffi::Exits,
    timer: ffi::Timer,
    sent: HashMap<Wid, Sent>,
    seq: u64,
    /// What each monitor showed after the last commit.
    shown: HashMap<u32, (String, Vec<Shown>)>,
    live: Option<Live>,
    drag: Option<Drag>,
    /// The layout may have changed; `true` = animate.
    dirty: Option<bool>,
    /// The frontmost app, and the window Tilescape believes has the keyboard.
    front: i32,
    keyboard: Option<Wid>,
    desk: Id,
    /// The keys being held, and when to repeat what they do.
    held: Option<(u32, Instant)>,
    /// Startup: apps that have not reported yet, and when to stop waiting for them.
    starting: Option<(HashSet<i32>, Instant)>,
    /// Timed jobs.
    rescreen: Option<Instant>,
    reapply: Option<Instant>,
    forget: Option<Instant>,
    save_at: Option<Instant>,
    saved: String,
    /// Last values given to the callbacks.
    told: (String, u32, Option<Wid>),
    /// Status bars that want to know what changes.
    feed: Feed,
    /// Testing next to another window manager: no hot keys, no focus changes.
    hands_off: bool,
    trace: bool,
    /// The `aerospace` command talks to Tilescape.
    answering: bool,
}

/// Two window managers would fight over every window.
fn aerospace_is_running() -> bool {
    let id = ffi::cfstr("bobko.aerospace");
    ffi::pooled(|| msg!(usize; msg!(Id; ffi::class(c"NSRunningApplication"), c"runningApplicationsWithBundleIdentifier:", Id = id.id()), c"count")) > 0
}

pub fn run(answer_aerospace: bool) -> Result<(), String> {
    stop_on_signals(); // Before there is any other thread: one that does not block them would let them end Tilescape on the spot.
    if std::env::var_os("TILESCAPE_HANDS_OFF").is_none() && aerospace_is_running() {
        return Err("AeroSpace is running; quit it first".into());
    }
    ipc::serve()?;
    let answering = answer_aerospace && aerospace::serve().inspect_err(|e| eprintln!("tilescape: the aerospace command will not work: {e}")).is_ok();
    let app = msg!(Id; ffi::class(c"NSApplication"), c"sharedApplication");
    // "Prohibited" apps cannot be activated, so starting Tilescape never takes the keyboard. It becomes an
    // accessory (able to hold the keyboard on an empty workspace) once it is running; in the sandbox, never.
    msg!(bool; app, c"setActivationPolicy:", i64 = 2);
    crate::permission::wait();
    ffi::ax_timeout(1.0);
    let source = ffi::loop_source(drain);
    unsafe {
        let rl = ffi::CFRunLoopGetMain();
        ffi::CFRunLoopAddSource(rl, source.id(), ffi::kCFRunLoopCommonModes);
        let _ = MAIN.set((Cf::keep(rl).expect("a run loop"), source));
    }
    watch_system();
    let mut a = ffi::pooled(App::start)?;
    a.answering = answering;
    APP.with(|slot| *slot.borrow_mut() = Some(a));
    drain(NIL);
    post(Event::Running);
    msg!((); app, c"run");
    Ok(())
}

unsafe extern "C" {
    fn pthread_sigmask(how: i32, s: *const u32, old: *mut u32) -> i32;
    fn sigwait(s: *const u32, sig: *mut i32) -> i32;
}

/// Turn SIGTERM and SIGINT into an orderly stop that brings every window back on screen.
fn stop_on_signals() {
    let set = 1u32 << (15 - 1) | 1 << (2 - 1);
    unsafe { pthread_sigmask(1, &set, std::ptr::null_mut()) };
    let wait = move || {
        let mut sig = 0;
        unsafe { sigwait(&set, &mut sig) };
        if MAIN.get().is_none() {
            std::process::exit(1); // Still waiting for the permission, with no window moved and nobody to read events.
        }
        post(Event::Stop(1));
    };
    std::thread::Builder::new().name("signals".into()).stack_size(64 << 10).spawn(wait).expect("a thread");
}

fn watch_system() {
    extern "C" fn workspace(_: Id, note: Id) {
        let what = ffi::nsstring(msg!(Id; note, c"name"));
        if what == "NSWorkspaceDidWakeNotification" || what == "NSWorkspaceSessionDidBecomeActiveNotification" {
            return post(Event::Woke);
        }
        if what == "NSWorkspaceActiveSpaceDidChangeNotification" {
            return post(Event::SpaceChanged);
        }
        let app = msg!(Id; msg!(Id; note, c"userInfo"), c"objectForKey:", Id = name!("NSWorkspaceApplicationKey"));
        if app.is_null() {
            return;
        }
        let pid = msg!(i32; app, c"processIdentifier");
        post(match what.as_str() {
            "NSWorkspaceDidLaunchApplicationNotification" => Event::AppStarted(pid),
            "NSWorkspaceDidTerminateApplicationNotification" => Event::AppGone(pid),
            "NSWorkspaceDidActivateApplicationNotification" => Event::AppActivated(pid),
            "NSWorkspaceDidHideApplicationNotification" => Event::AppHidden(pid, true),
            "NSWorkspaceDidUnhideApplicationNotification" => Event::AppHidden(pid, false),
            _ => return,
        });
    }
    extern "C" fn screens(_: Id, _: Id) {
        post(Event::ScreensChanged);
    }
    /// Another program, such as System Settings, asks Tilescape to quit. When this returns, macOS ends it.
    extern "C" fn quits(_: Id, _: Id) {
        post(Event::Stop(1));
        drain(NIL);
    }
    extern "C" fn mouse_up(_: Id, _: Id) {
        post(Event::MouseUp);
    }
    let observe = |center: Id, what: Id, f: extern "C" fn(Id, Id)| {
        msg!(Id; center, c"addObserverForName:object:queue:usingBlock:", Id = what, Id = NIL, Id = NIL, Id = ffi::block(f));
    };
    let ws = msg!(Id; msg!(Id; ffi::class(c"NSWorkspace"), c"sharedWorkspace"), c"notificationCenter");
    for n in [
        name!("NSWorkspaceDidLaunchApplicationNotification"),
        name!("NSWorkspaceDidTerminateApplicationNotification"),
        name!("NSWorkspaceDidActivateApplicationNotification"),
        name!("NSWorkspaceDidHideApplicationNotification"),
        name!("NSWorkspaceDidUnhideApplicationNotification"),
        name!("NSWorkspaceDidWakeNotification"),
        name!("NSWorkspaceSessionDidBecomeActiveNotification"),
        name!("NSWorkspaceActiveSpaceDidChangeNotification"),
    ] {
        observe(ws, n, workspace);
    }
    let own = msg!(Id; ffi::class(c"NSNotificationCenter"), c"defaultCenter");
    observe(own, name!("NSApplicationDidChangeScreenParametersNotification"), screens);
    observe(own, name!("NSApplicationWillTerminateNotification"), quits);
    // Only button releases, which are rare: this does not wake Tilescape when the mouse moves.
    let up = msg!(Id; ffi::class(c"NSEvent"), c"addGlobalMonitorForEventsMatchingMask:handler:", u64 = 1 << 2, Id = ffi::block(mouse_up));
    if !up.is_null() {
        unsafe { ffi::CFRetain(up) };
    }
}

impl App {
    fn start() -> Result<App, String> {
        let cfg = config::load().unwrap_or_else(|e| {
            eprintln!("tilescape: {e}\ntilescape: using the built-in settings");
            config::parse(config::DEFAULT).expect("the built-in config is valid")
        });
        cfg.warnings.iter().for_each(|w| eprintln!("tilescape: {w}"));
        let mons = screen::monitors();
        if mons.is_empty() {
            return Err("no display".into());
        }
        let hands_off = std::env::var_os("TILESCAPE_HANDS_OFF").is_some();
        let mut fx = Fx::new();
        fx.configure(&cfg, &mons, !hands_off);
        let mut a = App {
            world: World::new(cfg, mons),
            fx,
            keys: Keys::new(),
            workers: HashMap::new(),
            exits: ffi::Exits::new(|pid| post(Event::AppGone(pid))),
            timer: ffi::Timer::new(timer),
            sent: HashMap::new(),
            seq: 0,
            shown: HashMap::new(),
            live: None,
            drag: None,
            dirty: Some(false),
            front: 0,
            keyboard: None,
            desk: desk(),
            held: None,
            starting: None,
            rescreen: None,
            reapply: None,
            forget: Some(Instant::now() + Duration::from_secs(15)),
            save_at: None,
            saved: String::new(),
            told: Default::default(),
            feed: Feed::default(),
            hands_off,
            trace: std::env::var_os("TILESCAPE_TRACE").is_some(),
            answering: false,
        };
        if let Some(t) = std::fs::read_to_string(ipc::dir().join("layout")).ok().and_then(|t| Some(t.strip_prefix(&boot_line())?.to_string())) {
            a.world.restore(&t);
        }
        a.told = (a.world.focused_ws().into(), a.world.focused_monitor(), None);
        let ws = msg!(Id; ffi::class(c"NSWorkspace"), c"sharedWorkspace");
        let list = msg!(Id; ws, c"runningApplications");
        for i in 0..msg!(usize; list, c"count") {
            a.adopt(msg!(Id; list, c"objectAtIndex:", usize = i));
        }
        let front = msg!(Id; ws, c"frontmostApplication");
        a.front = if front.is_null() { 0 } else { msg!(i32; front, c"processIdentifier") };
        a.starting = Some((a.workers.keys().copied().collect(), Instant::now() + Duration::from_millis(900)));
        a.bind_keys();
        Ok(a)
    }

    /// Start looking after an app, if it is one with ordinary windows.
    fn adopt(&mut self, app: Id) {
        if app.is_null() {
            return;
        }
        let pid = msg!(i32; app, c"processIdentifier");
        let only = std::env::var("TILESCAPE_ONLY_PIDS").ok();
        let wanted = match &only {
            Some(l) => l.split(',').any(|p| p == pid.to_string()),
            None => msg!(i64; app, c"activationPolicy") == 0,
        };
        if pid <= 0 || pid == std::process::id() as i32 || !wanted || self.workers.contains_key(&pid) || !self.exits.watch(pid) {
            return;
        }
        let info = world::App {
            name: ffi::nsstring(msg!(Id; app, c"localizedName")),
            bundle: ffi::nsstring(msg!(Id; app, c"bundleIdentifier")),
            hidden: msg!(bool; app, c"isHidden"),
        };
        self.workers.insert(pid, Worker::start(pid, info.bundle.clone()));
        self.world.apps.insert(pid, info);
    }

    fn adopt_pid(&mut self, pid: i32) {
        self.adopt(msg!(Id; ffi::class(c"NSRunningApplication"), c"runningApplicationWithProcessIdentifier:", i32 = pid));
    }

    fn bind_keys(&mut self) {
        if self.hands_off {
            return;
        }
        self.held = None; // Nobody will hear of the release.
        let list = if self.world.enabled { self.world.cfg.bindings(&self.world.mode) } else { &[] };
        let taken = self.keys.set(list);
        if !taken.is_empty() {
            eprintln!("tilescape: another app already uses {}", taken.join(", "));
        }
    }

    fn touch(&mut self, animate: bool) {
        self.dirty = Some(animate || self.dirty == Some(true));
    }

    fn send(&self, wid: Wid, r: Req) {
        if let Some(w) = self.world.wins.get(&wid).and_then(|w| self.workers.get(&w.pid)) {
            w.send(r);
        }
    }

    // --- Events -----------------------------------------------------------------------------

    fn handle(&mut self, e: Event) {
        let now = Instant::now();
        match e {
            Event::Key { keys, down: true } => {
                let Some(b) = self.world.cfg.bound(&self.world.mode, keys).cloned() else { return };
                if b.run.iter().any(Command::repeats) {
                    self.held = Some((keys, now + Duration::from_millis(300)));
                }
                self.run(&b.run);
                self.say(|| format!("key {} handled in {:?}", b.text, now.elapsed()));
            }
            Event::Key { .. } => self.held = None,
            Event::Cli { args, reply } => {
                let r = query::answer(&self.world, &args).unwrap_or_else(|| {
                    let c = command::parse_args(&args)?;
                    let r = self.run_one(&c);
                    self.finish();
                    r.map(|()| String::new())
                });
                let _ = reply.send(r);
            }
            Event::Subscribe(s) => self.feed.add(s), // `finish` sends it how things are.
            Event::Windows { pid, list, focused } => {
                if !self.workers.contains_key(&pid) {
                    return;
                }
                let fresh = self.world.sync_app(pid, &list, now);
                for wid in &fresh {
                    if self.starting.is_some() && let Some(r) = list.iter().find(|r| r.id == *wid) {
                        self.world.keep_on_monitor(*wid, r.frame);
                    }
                    self.apply_rules(*wid);
                }
                if let Some((waiting, _)) = &mut self.starting {
                    waiting.remove(&pid);
                }
                self.sent.retain(|w, _| self.world.wins.contains_key(w));
                let wins = &self.world.wins;
                self.fx.forget(|w| wins.contains_key(&w));
                self.touch(true);
                // The first window of an empty workspace gets the keyboard, but not if it opened behind
                // a full-screen app: that would end the full screen.
                if pid != self.front && let Some(f) = self.world.typing_in() && fresh.contains(&f) && ffi::server_window(f).is_some_and(|w| !w.on_screen) {
                    self.say(|| format!("{f} opened out of sight; the keyboard stays"));
                    self.keyboard = Some(f);
                }
                if pid == self.front && focused.is_some_and(|f| fresh.contains(&f) || self.starting.is_some()) {
                    self.native_focus(focused);
                }
            }
            Event::Focused { pid, wid } => {
                if pid == self.front {
                    self.native_focus(wid);
                }
            }
            Event::Frame { wid, rect } => self.moved_itself(wid, rect, now),
            Event::Placed { wid, seq, rect } => self.placed(wid, seq, rect),
            Event::MouseUp => self.dropped(),
            Event::Running => {
                if !self.hands_off {
                    msg!(bool; msg!(Id; ffi::class(c"NSApplication"), c"sharedApplication"), c"setActivationPolicy:", i64 = 1);
                }
            }
            Event::AppStarted(pid) => self.adopt_pid(pid),
            Event::AppGone(pid) => {
                self.workers.remove(&pid);
                self.world.app_gone(pid, now);
                self.touch(true);
            }
            Event::AppActivated(pid) => {
                self.front = pid;
                self.adopt_pid(pid); // Some apps only become ordinary ones when used.
                if let Some(w) = self.workers.get(&pid) {
                    w.send(Req::ReadFocus);
                }
            }
            Event::AppHidden(pid, hidden) => {
                self.world.app_hidden(pid, hidden, now);
                self.touch(true);
            }
            Event::ScreensChanged => self.rescreen = Some(now + Duration::from_millis(250)),
            // Apps only list the windows of the Space that is showing.
            Event::SpaceChanged => self.workers.values().for_each(|w| w.send(Req::Sync)),
            Event::Woke => {
                self.held = None;
                self.rescreen = Some(now + Duration::from_millis(500));
                self.reapply = Some(now + Duration::from_secs(2));
            }
            Event::Stop(code) => self.stop(code),
        }
    }

    fn native_focus(&mut self, wid: Option<Wid>) {
        let Some(wid) = wid.filter(|_| !self.hands_off) else { return };
        // Whether the window we think has the keyboard is really still there.
        let alive = self.world.typing_in().is_none_or(|f| self.sent.get(&f).is_none_or(|s| s.parked) || ffi::server_window(f).is_some_and(|s| s.on_screen));
        let v = self.world.native_focus(wid, alive, Instant::now());
        self.say(|| format!("macOS focused {wid}: {v:?}"));
        match v {
            Verdict::Ignore => {
                if self.world.typing_in() == Some(wid) {
                    self.keyboard = Some(wid);
                }
            }
            Verdict::Accepted | Verdict::Reject => {
                self.keyboard = Some(wid); // On `Reject` the next commit sees the mismatch and fixes it.
                self.touch(true);
            }
        }
    }

    fn apply_rules(&mut self, wid: Wid) {
        let Some(w) = self.world.wins.get(&wid) else { return };
        let app = self.world.apps.get(&w.pid).cloned().unwrap_or_default();
        let has = |s: &str, part: &Option<String>| part.as_ref().is_none_or(|p| s.to_lowercase().contains(&p.to_lowercase()));
        let hit = |r: &&config::Rule| r.app_id.as_ref().is_none_or(|i| *i == app.bundle) && has(&app.name, &r.app_name) && has(&w.title, &r.title);
        let run: Vec<Command> = self.world.cfg.rules.iter().filter(hit).flat_map(|r| r.run.clone()).collect();
        for c in run {
            self.world.apply_to(wid, &c);
        }
    }

    // --- Windows that move on their own ------------------------------------------------------

    fn moved_itself(&mut self, wid: Wid, rect: Rect, now: Instant) {
        let Some(kind) = self.world.wins.get(&wid).map(|w| w.kind) else { return };
        // macOS moves windows about when displays change, and it says so before the world knows the new ones.
        if self.world.mons.iter().any(|m| ffi::display_frame(m.id) != m.frame) {
            self.rescreen.get_or_insert(now + Duration::from_millis(250));
        }
        if self.rescreen.is_some() {
            return; // It puts everything in its place.
        }
        let Some(s) = self.sent.get_mut(&wid).filter(|s| s.settled) else { return };
        if self.live.is_some() {
            return;
        }
        let was = std::mem::replace(&mut s.got, rect);
        // Another window that moves meanwhile, because its app was slow, is not what the user holds.
        if ffi::mouse_down() && !s.parked && self.drag.as_ref().is_none_or(|d| d.wid == wid) {
            let resizing = self.drag.as_ref().is_some_and(|d| d.wid == wid && d.resizing) || !rect.same_size(&was, 1.0);
            self.drag = Some(Drag { wid, resizing, rect });
            if kind == Kind::Tile && resizing {
                self.world.dragged_edges(wid, rect);
                self.touch(false);
            } else {
                self.draw_borders(None);
            }
            return;
        }
        if kind == Kind::Float && !s.parked {
            self.world.floated(wid, rect);
            s_rect(&mut self.sent, wid, rect);
            return self.touch(false);
        }
        if s.parked && rect.near(&was, 60.0) {
            return; // macOS nudges parked windows a little; they are still out of sight.
        }
        // The app moved a window that Tilescape placed. Put it back, but do not fight over it.
        s.strikes = if now.duration_since(s.struck) > Duration::from_secs(5) { 1 } else { s.strikes.saturating_add(1) };
        s.struck = now;
        if s.strikes <= 3 {
            s.rect = Rect::default(); // Differs from any real frame, so it is sent again.
            self.reapply = Some(now + Duration::from_millis(120));
        }
        self.touch(false);
    }

    fn dropped(&mut self) {
        let Some(d) = self.drag.take() else { return };
        match self.world.wins.get(&d.wid).map(|w| w.kind) {
            Some(Kind::Float) => {
                self.world.floated(d.wid, d.rect);
                s_rect(&mut self.sent, d.wid, d.rect);
            }
            Some(Kind::Tile) => {
                if !d.resizing {
                    self.world.dropped(d.wid, ffi::pointer());
                }
                s_rect(&mut self.sent, d.wid, Rect::default());
            }
            None => return,
        }
        self.touch(true);
    }

    fn placed(&mut self, wid: Wid, seq: u64, rect: Option<Rect>) {
        let Some(s) = self.sent.get_mut(&wid).filter(|s| s.seq == seq) else { return };
        s.settled = true;
        let parked = s.parked;
        self.fx.settled(wid, rect.filter(|_| !parked));
        let (Some(got), false) = (rect, parked) else { return };
        s.got = got;
        let want = s.rect;
        if self.trace {
            eprintln!("tilescape: placed {wid}: asked {want:?}, got {got:?}");
        }
        if got.near(&want, 1.0) || self.world.wins.get(&wid).is_none_or(|w| w.kind == Kind::Float) {
            return;
        }
        // It refused to get that small. Remember, and make room.
        let (w, h) = self.world.mins.get(&wid).copied().unwrap_or((1.0, 1.0));
        let min = (if got.w > want.w + 2.0 { got.w } else { w }, if got.h > want.h + 2.0 { got.h } else { h });
        if min != (w, h) {
            self.say(|| format!("window {wid} needs at least {min:?}"));
            self.world.mins.insert(wid, min);
            self.touch(true);
        } else {
            self.draw_borders(None);
        }
    }

    // --- Commands ---------------------------------------------------------------------------

    fn run(&mut self, cmds: &[Command]) {
        for c in cmds {
            if let Err(e) = self.run_one(c) {
                self.say(|| e);
            }
        }
    }

    fn run_one(&mut self, c: &Command) -> Result<(), String> {
        if !self.world.enabled && !matches!(c, Command::Enable(_) | Command::Quit) {
            return Err("Tilescape is turned off (tilescape enable on)".into());
        }
        if matches!(c, Command::Balance | Command::Flatten) {
            self.world.mins.clear();
        }
        for e in self.world.run(c)? {
            match e {
                Effect::Refocus => self.keyboard = None,
                Effect::Close(w) => {
                    let of = self.shown.iter().find(|(_, (_, list))| list.iter().any(|s| s.wid == w));
                    if let Some((mon, (ws, list))) = of {
                        self.fx.hold(*mon, (ws.clone(), self.world.spot(ws)), list);
                    }
                    self.send(w, Req::Close(w));
                }
                Effect::Minimize(w) => self.send(w, Req::Minimize(w)),
                Effect::NativeFullscreen(w) => self.send(w, Req::NativeFullscreen(w)),
                Effect::Exec(s) => self.exec(vec!["/bin/bash".into(), "-c".into(), s]),
                Effect::Mouse { window, lazy } => self.move_mouse(window, lazy),
                Effect::ModeChanged => {
                    self.bind_keys();
                    let hook = self.world.cfg.on_mode_changed.clone();
                    self.run(&hook);
                }
                Effect::Reload => {
                    let cfg = config::load()?;
                    let warnings = cfg.warnings.join("\n");
                    self.world.cfg = cfg;
                    if self.world.cfg.modes.iter().all(|m| m.0 != self.world.mode) {
                        self.world.mode = "main".into();
                    }
                    self.rescreen();
                    self.bind_keys();
                    if !warnings.is_empty() {
                        return Err(warnings);
                    }
                }
                Effect::EnabledChanged => {
                    self.bind_keys();
                    self.sent.clear();
                    self.shown.clear();
                    if !self.world.enabled {
                        self.unpark();
                    }
                }
                Effect::Quit => post(Event::Stop(0)), // After answering whoever asked.
            }
        }
        // Another app, such as a launcher, may have taken the keyboard since.
        let away = self.world.typing_in().is_some_and(|w| self.world.wins[&w].pid != self.front);
        if away && c.moves_focus() {
            self.keyboard = None;
        }
        self.touch(true);
        Ok(())
    }

    /// Start a program and forget about it, off the main thread.
    fn exec(&self, argv: Vec<String>) {
        if argv.is_empty() || self.hands_off {
            return;
        }
        let env = [("FOCUSED_WORKSPACE", self.world.focused_ws().to_string()), ("PREV_WORKSPACE", self.world.previous_ws().to_string())];
        let run = move || {
            let mut c = program(&argv);
            for (k, v) in env {
                c.env(format!("TILESCAPE_{k}"), &v).env(format!("AEROSPACE_{k}"), &v);
            }
            if let Err(e) = c.status() {
                eprintln!("tilescape: {}: {e}", argv[0]);
            }
        };
        let _ = std::thread::Builder::new().name("exec".into()).stack_size(128 << 10).spawn(run);
    }

    fn move_mouse(&self, window: bool, lazy: bool) {
        if self.hands_off {
            return;
        }
        let mon = self.world.mon(self.world.focused_monitor()).visible;
        let area = if window { self.world.focused().and_then(|w| self.sent.get(&w)).map_or(mon, |s| s.rect) } else { mon };
        if !lazy || !area.contains(ffi::pointer()) {
            ffi::warp_pointer(area.center());
        }
    }

    // --- Making it so -----------------------------------------------------------------------

    /// Runs after every batch of events and whenever the timer fires: due jobs, the commit, the
    /// animation, and the next timer.
    fn finish(&mut self) {
        let now = Instant::now();
        let due = |t: &mut Option<Instant>| t.take_if(|t| *t <= now).is_some();
        if due(&mut self.rescreen) {
            self.rescreen();
        }
        if due(&mut self.reapply) {
            self.sent.values_mut().filter(|s| s.settled && !s.parked && !s.got.near(&s.rect, 1.0)).for_each(|s| s.rect = Rect::default());
            self.touch(false);
        }
        if due(&mut self.forget) {
            self.world.forget_missing();
        }
        if due(&mut self.save_at) {
            self.save();
        }
        if let Some((keys, at)) = self.held && at <= now {
            let run = self.world.cfg.bound(&self.world.mode, keys).map(|b| b.run.clone()).unwrap_or_default();
            self.held = Some((keys, now + Duration::from_millis(45)));
            self.run(&run);
        }
        if self.starting.as_ref().is_some_and(|(w, t)| w.is_empty() || *t <= now) {
            self.starting = None;
            self.dirty = Some(false);
            self.commit();
            self.say(|| format!("started: {} windows of {} apps", self.world.wins.len(), self.workers.len()));
            let hook = self.world.cfg.after_startup.clone();
            self.run(&hook);
        }
        if self.starting.is_none() {
            if self.dirty.is_some() {
                self.commit();
            }
            self.feed.tell(&self.world); // What needed no commit, and new subscribers.
        }
        self.step_live();
        let fx = self.fx.tick(&self.world.cfg);
        let live = self.live.as_ref().map(|_| now + Duration::from_micros(8300));
        let held = self.held.map(|h| h.1);
        let start = self.starting.as_ref().map(|s| s.1);
        let next = [fx, live, held, start, self.rescreen, self.reapply, self.forget, self.save_at].into_iter().flatten().min();
        self.timer.fire_in(next.map(|t| t.saturating_duration_since(Instant::now()).as_secs_f64()));
    }

    fn rescreen(&mut self) {
        let mons = screen::monitors();
        if mons.is_empty() {
            return;
        }
        self.world.set_monitors(mons);
        self.fx.configure(&self.world.cfg, &self.world.mons, false);
        self.sent.clear(); // macOS moves windows about when displays change.
        self.shown.clear();
        self.touch(false);
    }

    fn commit(&mut self) {
        let animate = self.dirty.take().unwrap_or(false);
        if !self.world.enabled {
            let ids: Vec<u32> = self.world.mons.iter().map(|m| m.id).collect();
            ids.into_iter().for_each(|m| self.fx.borders(m, &[], &self.world.cfg, None));
            return;
        }
        let t = Instant::now();
        let p = self.world.place();
        let dragged = self.drag.as_ref().map(|d| d.wid);
        // Which real windows have to move.
        let shown = p.shown.iter().map(|s| (s.wid, s.rect, false));
        let parked = p.parked.iter().map(|(w, r)| (*w, *r, true));
        let moves: Vec<(Wid, Rect, bool)> = shown
            .chain(parked)
            .filter(|(w, r, park)| Some(*w) != dragged && self.sent.get(w).is_none_or(|s| s.parked != *park || !s.rect.near(r, 0.01)))
            .collect();
        let going: HashSet<Wid> = moves.iter().filter(|m| !m.2).map(|m| m.0).collect();

        let style = self.world.cfg.style;
        let animate = animate && self.drag.is_none() && style != Style::Off;
        let mut stepped = vec![];
        let mut motions: HashMap<u32, Option<Motion>> = HashMap::new();
        for m in self.world.mons.iter().map(|m| m.id).collect::<Vec<_>>() {
            let after: Vec<Shown> = p.shown.iter().filter(|s| s.mon == m).copied().collect();
            let to = self.world.active_on(m).to_string();
            let before = self.shown.insert(m, (to.clone(), after.clone()));
            let Some((from, before)) = before.filter(|_| animate) else { continue };
            motions.insert(m, Some(self.world.cfg.windows));
            let find = |w: Wid| before.iter().find(|b| b.wid == w);
            let same = from == to && before.len() == after.len() && after.iter().all(|a| find(a.wid).is_some_and(|b| b.rect == a.rect));
            if same {
                continue;
            }
            if !self.fx.snapshots {
                if from == to {
                    let pairs = after.iter().filter_map(|a| Some((a.wid, find(a.wid)?.rect, a.rect)));
                    stepped.extend(pairs.filter(|x| going.contains(&x.0)));
                } else {
                    motions.insert(m, None);
                }
                continue;
            }
            let resized = after.iter().any(|a| going.contains(&a.wid) && self.sent.get(&a.wid).is_none_or(|s| !s.got.same_size(&a.rect, 1.0)));
            let fresh = if from == to { after.iter().map(|a| a.wid).filter(|w| find(*w).is_none()).collect() } else { HashSet::new() };
            let c = Change {
                mon: m,
                moving: after.iter().map(|a| a.wid).filter(|w| going.contains(w)).collect(),
                resized,
                fresh,
                before,
                after,
                focus: self.world.focused(),
                from: (from.clone(), self.world.spot(&from)),
                to: (to.clone(), self.world.spot(&to)),
            };
            if c.from != c.to {
                motions.insert(m, None);
            }
            self.fx.cover(c, &self.world.cfg);
        }

        if let Some(l) = self.live.take_if(|_| !moves.is_empty()) {
            for (wid, rect) in l.unfinished(&moves).filter(|(w, _)| Some(*w) != dragged) {
                if let Some(s) = self.sent.get(&wid) {
                    self.send(wid, Req::SetFrame { wid, rect, seq: s.seq, quick: false });
                }
            }
        }
        if !stepped.is_empty() {
            self.live = Some(Live { items: stepped.clone(), began: t, motion: self.world.cfg.windows });
        }
        let first = self.seq + 1;
        for &(wid, rect, parked) in &moves {
            self.seq += 1;
            let old = self.sent.remove(&wid);
            let (strikes, struck, got) = old.map_or((0, t, Rect::default()), |s| (s.strikes, s.struck, s.got));
            self.sent.insert(wid, Sent { rect, seq: self.seq, parked, settled: false, got, strikes, struck });
        }
        self.draw_borders_with(&motions);
        // Now, so that a bar changes together with the windows.
        if self.feed.tell(&self.world) {
            self.say(|| format!("told status bars after {:?}", t.elapsed()));
        }
        self.fx.start();
        for ((wid, rect, _), seq) in moves.into_iter().zip(first..) {
            if !stepped.iter().any(|s| s.0 == wid) {
                self.send(wid, Req::SetFrame { wid, rect, seq, quick: false });
            }
        }
        self.sync_keyboard();
        self.callbacks();
        if self.save_at.is_none() {
            self.save_at = Some(t + Duration::from_millis(500));
        }
        self.say(|| format!("commit in {:?}", t.elapsed()));
    }

    fn draw_borders(&mut self, motion: Option<Motion>) {
        let all = self.world.mons.iter().map(|m| (m.id, motion)).collect();
        self.draw_borders_with(&all);
    }

    fn draw_borders_with(&mut self, motions: &HashMap<u32, Option<Motion>>) {
        let focused = self.world.focused();
        for (m, (_, list)) in &self.shown {
            let ring = |s: &Shown| {
                // Hug the real window if it settled for slightly less than its tile.
                let real = self.sent.get(&s.wid).filter(|x| x.settled && x.got.w > 1.0 && x.got.near(&s.rect, 40.0)).map(|x| x.got);
                let rect = self.drag.as_ref().filter(|d| d.wid == s.wid).map(|d| d.rect).or(real).unwrap_or(s.rect);
                (s.wid, rect, focused == Some(s.wid))
            };
            let all: Vec<_> = list.iter().map(ring).collect();
            // The stage is above every window, so a covered window's border would show through.
            let covered = |a: &(Wid, Rect, bool)| !a.2 && all.iter().any(|b| b.0 != a.0 && a.1.overlap(&b.1) > 0.0);
            let list: Vec<_> = all.iter().filter(|a| !covered(a)).copied().collect();
            self.fx.borders(*m, &list, &self.world.cfg, motions.get(m).copied().flatten());
        }
    }

    fn step_live(&mut self) {
        let Some(l) = &self.live else { return };
        let t = l.began.elapsed().as_secs_f64();
        let done = t >= l.motion.lands(1000.0);
        // Real windows do not bounce: every step costs the app a redraw.
        let k = l.motion.at(t).min(1.0);
        for (wid, from, to) in &l.items {
            let Some(s) = self.sent.get(wid) else { continue };
            let rect = if done { *to } else { from.lerp(to, k) };
            self.send(*wid, Req::SetFrame { wid: *wid, rect, seq: s.seq, quick: !done });
        }
        if done {
            self.live = None;
        }
    }

    /// Give the keyboard to the window the world considers focused, if it does not have it.
    fn sync_keyboard(&mut self) {
        let want = self.world.typing_in();
        if self.hands_off {
            return self.say(|| format!("the keyboard belongs to {want:?}"));
        }
        if want == self.keyboard {
            return;
        }
        if want.is_some_and(|w| ffi::server_window(w).is_none()) {
            return; // Closed a moment ago; its app will say so, and the world picks another.
        }
        let had = std::mem::replace(&mut self.keyboard, want);
        if let Some(w) = want {
            let pid = self.world.wins[&w].pid;
            self.world.asked_focus(w, Instant::now());
            if !ffi::give_keyboard(pid, w) {
                let app = msg!(Id; ffi::class(c"NSRunningApplication"), c"runningApplicationWithProcessIdentifier:", i32 = pid);
                msg!(bool; app, c"activateWithOptions:", u64 = 2);
            }
            self.send(w, Req::Raise(w));
        } else if had.is_some() {
            // An empty workspace: take the keyboard, or typing would go to a window out of sight.
            let m = self.world.mon(self.world.focused_monitor()).frame;
            let height = ffi::display_frame(ffi::main_display()).h;
            msg!((); self.desk, c"setFrameOrigin:", Point = Point { x: m.x + 10.0, y: height - m.bottom() + 10.0 });
            msg!((); self.desk, c"makeKeyAndOrderFront:", Id = NIL);
            let wid = msg!(i64; self.desk, c"windowNumber") as u32;
            if !ffi::give_keyboard(std::process::id() as i32, wid) {
                msg!((); msg!(Id; ffi::class(c"NSApplication"), c"sharedApplication"), c"activateIgnoringOtherApps:", bool = true);
            }
        }
    }

    fn callbacks(&mut self) {
        let now = (self.world.focused_ws().to_string(), self.world.focused_monitor(), self.world.focused());
        if now == self.told {
            return;
        }
        let old = std::mem::replace(&mut self.told, now.clone());
        if old.0 != now.0 {
            self.exec(self.world.cfg.on_workspace_change.clone());
        }
        let mut hooks = vec![];
        if old.1 != now.1 {
            hooks.extend(self.world.cfg.on_monitor_changed.clone());
        }
        if old.2 != now.2 {
            hooks.extend(self.world.cfg.on_focus_changed.clone());
        }
        // Only effects: a hook that changed the focus again could go on forever.
        hooks.retain(|c| matches!(c, Command::Exec(_) | Command::MoveMouse { .. }));
        self.run(&hooks);
        self.dirty = None;
    }

    // --- Saving and stopping ----------------------------------------------------------------

    fn save(&mut self) {
        let s = self.world.save();
        if s != self.saved && self.world.enabled {
            let d = ipc::dir();
            // Write aside and rename, so a crash cannot leave half a file.
            let ok = std::fs::write(d.join("layout.new"), boot_line() + &s).and_then(|()| std::fs::rename(d.join("layout.new"), d.join("layout")));
            if let Err(e) = ok {
                eprintln!("tilescape: could not save the layout: {e}");
            }
            self.saved = s;
        }
    }

    /// Bring parked windows back where they can be seen and wait for that to happen.
    fn unpark(&mut self) {
        self.fx.clear();
        let mut waiting = HashSet::new();
        for (wid, rect) in self.world.unparked(ffi::window_bounds) {
            self.seq += 1;
            waiting.insert(self.seq);
            self.send(wid, Req::SetFrame { wid, rect, seq: self.seq, quick: false });
        }
        let end = Instant::now() + Duration::from_millis(1500);
        while !waiting.is_empty() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
            INBOX.lock().expect("not poisoned").iter().for_each(|e| {
                if let Event::Placed { seq, .. } = e {
                    waiting.remove(seq);
                }
            });
        }
    }

    /// `code` 0 is for the user's own `tilescape quit`. After anything else launchd starts Tilescape again, unless it
    /// was launchd that ended it: macOS quits an app to give it Screen Recording, and does not always bring it back.
    fn stop(&mut self, code: i32) -> ! {
        if self.world.enabled {
            self.save();
            self.unpark();
        }
        ax::finish(self.workers.drain().map(|w| w.1), Duration::from_millis(300));
        let _ = std::fs::remove_file(ipc::dir().join("tilescape.sock"));
        if self.answering {
            aerospace::stop();
        }
        std::process::exit(code);
    }

    fn say(&self, s: impl FnOnce() -> String) {
        if self.trace {
            eprintln!("tilescape: {}", s());
        }
    }
}

/// A program for `exec`. Tilescape blocks two signals, which programs inherit: without this, neither `kill` nor
/// Ctrl-C would end them.
fn program(argv: &[String]) -> std::process::Command {
    let path = std::env::var("PATH").unwrap_or_default();
    let mut c = std::process::Command::new(&argv[0]);
    c.args(&argv[1..]).env("PATH", format!("/opt/homebrew/bin:/opt/homebrew/sbin:/usr/local/bin:{path}")).stdin(std::process::Stdio::null());
    unsafe {
        c.pre_exec(|| {
            pthread_sigmask(3, &0, std::ptr::null_mut());
            Ok(())
        })
    };
    c
}

fn s_rect(sent: &mut HashMap<Wid, Sent>, wid: Wid, rect: Rect) {
    if let Some(s) = sent.get_mut(&wid) {
        s.rect = rect;
    }
}

/// An invisible window that holds the keyboard while a workspace is empty.
fn desk() -> Id {
    let w = msg!(Id; ffi::quiet_window_class(), c"alloc");
    let w = msg!(Id; w, c"initWithContentRect:styleMask:backing:defer:", Rect = Rect::new(0.0, 0.0, 1.0, 1.0), u64 = 0, u64 = 2, bool = false);
    msg!((); w, c"setReleasedWhenClosed:", bool = false);
    msg!((); w, c"setAlphaValue:", f64 = 0.0);
    msg!((); w, c"setIgnoresMouseEvents:", bool = true);
    msg!((); w, c"setCollectionBehavior:", u64 = 1 | 1 << 3 | 1 << 6);
    w
}

/// Window numbers start over at every boot, so a saved layout is only good until then.
fn boot_line() -> String {
    unsafe extern "C" {
        fn sysctlbyname(name: *const std::ffi::c_char, old: *mut [i64; 2], len: *mut usize, new: Id, n: usize) -> i32;
    }
    let (mut id, mut len) = ([0u8; 40], 40usize);
    // A random ID made at boot; unlike the boot time, clock corrections do not change it.
    unsafe { sysctlbyname(c"kern.bootsessionuuid".as_ptr(), id.as_mut_ptr().cast(), &mut len, NIL, 0) };
    format!("boot {}\n", String::from_utf8_lossy(&id).trim_end_matches('\0'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_movement_does_not_strand_the_windows_of_the_last() {
        let (a, b) = (Rect::new(0.0, 0.0, 500.0, 800.0), Rect::new(500.0, 0.0, 500.0, 800.0));
        let l = Live { items: vec![(1, a, b), (2, b, a)], began: Instant::now(), motion: Motion::spring(600.0, 39.0) };
        assert_eq!(l.unfinished(&[(2, b, false), (3, a, false)]).collect::<Vec<_>>(), [(1, b)]);
    }

    #[test]
    fn programs_can_be_ended() {
        use std::os::unix::process::ExitStatusExt;
        // As in Tilescape itself.
        unsafe { pthread_sigmask(1, &(1 << 14 | 1 << 1), std::ptr::null_mut()) };
        for (name, number) in [("TERM", 15), ("INT", 2)] {
            let s = program(&["/bin/sh".into(), "-c".into(), format!("kill -{name} $$; echo still here")]).status().unwrap();
            assert_eq!(s.signal(), Some(number));
        }
    }
}
