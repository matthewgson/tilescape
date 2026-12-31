//! The state of every monitor, workspace and window, and what each command does to it.
//!
//! This is the single source of truth. Commands change it at once, without asking any app; what
//! macOS reports later is reconciled against it. No macOS calls here, so all of it is testable.

use crate::command::{Command, MonRef, Word, WsRef};
use crate::config::Config;
use crate::geom::{Axis, Dir, Point, Rect};
use crate::motion::Spot;
use crate::tree::{Spacing, Tree, Wid};
use std::collections::HashMap;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    pub id: u32,
    /// From left to right, starting at 1. Set by `World::set_monitors`.
    pub number: usize,
    /// Stable across reconnects.
    pub key: String,
    pub name: String,
    pub builtin: bool,
    pub main: bool,
    pub frame: Rect,
    /// `frame` without the menu bar, notch and Dock.
    pub visible: Rect,
}

impl Monitor {
    /// AeroSpace's monitor patterns: `main`, `built-in`, a number from the left, or part of the name.
    pub fn matches(&self, pattern: &str) -> bool {
        match pattern {
            "main" => self.main,
            "secondary" => !self.main,
            "built-in" => self.builtin,
            p if p.parse::<usize>().is_ok() => p.parse() == Ok(self.number),
            p => {
                let p = p.trim_start_matches('^').trim_end_matches('$').to_lowercase();
                self.name.to_lowercase().contains(&p)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Tile,
    Float,
}

/// What an app's worker reports about one window.
#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    pub id: Wid,
    pub kind: Kind,
    pub title: String,
    pub frame: Rect,
    pub minimized: bool,
    pub native_full: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct App {
    pub name: String,
    pub bundle: String,
    pub hidden: bool,
}

#[derive(Clone, Debug)]
pub struct Win {
    pub pid: i32,
    pub ws: String,
    pub title: String,
    pub kind: Kind,
    /// Where a floating window belongs, in global points.
    pub float: Rect,
    /// Where it last was in sight. In full screen, or with sizes of its own, that is not its tile.
    pub real: Option<Rect>,
    pub minimized: bool,
    pub native_full: bool,
    pub full: bool,
    /// The saved layout had a place for it.
    pub restored: bool,
}

#[derive(Clone, Debug)]
pub struct Ws {
    pub name: String,
    pub tree: Tree,
    pub floats: Vec<Wid>,
    pub mon: u32,
    /// Key of the monitor it lives on, to go back to when that monitor returns. None: the main
    /// one, whichever that is.
    home: Option<String>,
    /// The last focused window, tiled or floating.
    recent: Option<Wid>,
}

/// A window on screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shown {
    pub wid: Wid,
    pub rect: Rect,
    pub mon: u32,
    pub float: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Placement {
    /// Bottom to top.
    pub shown: Vec<Shown>,
    /// Windows of hidden workspaces, tucked into a screen corner.
    pub parked: Vec<(Wid, Rect)>,
}

/// Things a command asks the outside world to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// Give the keyboard to the focused window even if the focus did not change.
    Refocus,
    Close(Wid),
    NativeFullscreen(Wid, Option<bool>),
    Minimize(Wid),
    Exec(String),
    Mouse { window: bool, lazy: bool },
    ModeChanged,
    Reload,
    EnabledChanged,
    Quit,
}

/// What to make of macOS saying a window has the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Nothing changed, or an echo of an earlier request.
    Ignore,
    Accepted,
    /// macOS picked it on its own; put the focus back.
    Reject,
}

/// How long echoes of our own focus requests, and of windows closing, can keep arriving.
const ECHO: Duration = Duration::from_millis(600);
/// How long a program may take to come to the front after it opened a window.
const SETTLE: Duration = Duration::from_millis(1500);

pub struct World {
    pub cfg: Config,
    pub mons: Vec<Monitor>,
    pub wss: Vec<Ws>,
    pub wins: HashMap<Wid, Win>,
    pub apps: HashMap<i32, App>,
    /// Smallest sizes that windows turned out to accept.
    pub mins: HashMap<Wid, (f64, f64)>,
    /// The workspace on each monitor.
    active: HashMap<u32, String>,
    /// Monitors, by key, and what they showed when displays changed, the latest last.
    showed: Vec<(String, String)>,
    focus_ws: String,
    prev_ws: String,
    prev_win: Option<Wid>,
    pub mode: String,
    pub enabled: bool,
    asked: Vec<(Wid, Instant)>,
    guard: Option<Instant>,
    /// Processes that open their windows on a certain workspace.
    opens_on: HashMap<i32, String>,
    /// Windows that opened that way, and when. One so new did not come to the front by the user's wish.
    sent_off: Vec<(Wid, Instant)>,
}

impl World {
    pub fn new(cfg: Config, mons: Vec<Monitor>) -> World {
        let mut w = World {
            cfg,
            mons: vec![],
            wss: vec![],
            wins: HashMap::new(),
            apps: HashMap::new(),
            mins: HashMap::new(),
            active: HashMap::new(),
            showed: vec![],
            focus_ws: String::new(),
            prev_ws: String::new(),
            prev_win: None,
            mode: "main".into(),
            enabled: true,
            asked: vec![],
            guard: None,
            opens_on: HashMap::new(),
            sent_off: vec![],
        };
        w.set_monitors(mons);
        w
    }

    // --- Lookups ----------------------------------------------------------------------------

    pub fn focused_ws(&self) -> &str {
        &self.focus_ws
    }
    pub fn previous_ws(&self) -> &str {
        &self.prev_ws
    }
    pub fn ws(&self, name: &str) -> Option<&Ws> {
        self.wss.iter().find(|w| w.name == name)
    }
    fn ws_mut(&mut self, name: &str) -> &mut Ws {
        if self.ws(name).is_none() {
            let here = if self.cfg.persistent.iter().any(|p| p == name) { self.main_monitor() } else { self.focused_monitor() };
            let (mon, home) = self.wanted_monitor(name, None).map_or_else(|| (here, self.home_on(here)), |m| (m, None));
            let ws = Ws { name: name.into(), tree: self.blank_tree(mon), floats: vec![], mon, home, recent: None };
            self.wss.push(ws);
            self.sort();
        }
        self.wss.iter_mut().find(|w| w.name == name).expect("just made")
    }
    pub fn mon(&self, id: u32) -> &Monitor {
        self.mons.iter().find(|m| m.id == id).unwrap_or(&self.mons[0])
    }
    pub fn active_on(&self, mon: u32) -> &str {
        self.active.get(&mon).map_or("", |s| s)
    }
    pub fn visible(&self, ws: &str) -> bool {
        self.active.values().any(|a| a == ws)
    }
    pub fn occupied(&self, ws: &Ws) -> bool {
        !ws.floats.is_empty() || !ws.tree.windows().is_empty()
    }
    pub fn focused_monitor(&self) -> u32 {
        self.ws(&self.focus_ws).map_or(self.mons[0].id, |w| w.mon)
    }
    /// The window that commands act on.
    pub fn focused(&self) -> Option<Wid> {
        self.recent_in(&self.focus_ws)
    }
    /// The window that should have the keyboard. Commands pass over a window in macOS's own full screen,
    /// which is on a Space of its own, but the user types in it until they go elsewhere.
    pub fn typing_in(&self) -> Option<Wid> {
        let full = |id: &Wid| self.wins.get(id).is_some_and(|w| w.native_full && w.ws == self.focus_ws && !self.apps.get(&w.pid).is_some_and(|a| a.hidden));
        let recent = self.ws(&self.focus_ws).and_then(|w| w.recent).filter(full);
        recent.or_else(|| self.focused()).or_else(|| self.wins.keys().copied().filter(full).min())
    }
    pub fn recent_in(&self, ws: &str) -> Option<Wid> {
        let ws = self.ws(ws)?;
        ws.recent.filter(|w| self.on_desk(*w)).or_else(|| ws.tree.recent()).or_else(|| ws.floats.iter().rev().copied().find(|w| self.on_desk(*w)))
    }
    /// Present on its workspace: not minimized, hidden or in native full screen.
    fn on_desk(&self, wid: Wid) -> bool {
        self.wins.get(&wid).is_some_and(|w| !w.minimized && !w.native_full && !self.apps.get(&w.pid).is_some_and(|a| a.hidden))
    }
    pub fn monitor_at(&self, p: Point) -> u32 {
        let far = |m: &Monitor| {
            let (dx, dy) = ((m.frame.x - p.x).max(p.x - m.frame.right()).max(0.0), (m.frame.y - p.y).max(p.y - m.frame.bottom()).max(0.0));
            dx * dx + dy * dy
        };
        self.mons.iter().min_by(|a, b| far(a).total_cmp(&far(b))).expect("at least one monitor").id
    }

    fn blank_tree(&self, mon: u32) -> Tree {
        let v = self.mon(mon).visible;
        let axis = self.cfg.root_axis.unwrap_or(if v.w >= v.h { Axis::H } else { Axis::V });
        Tree::new(axis, self.cfg.root_layout)
    }
    fn sort(&mut self) {
        let order = &self.cfg.persistent;
        let rank = |n: &str| order.iter().position(|p| p == n).unwrap_or(usize::MAX);
        self.wss.sort_by(|a, b| rank(&a.name).cmp(&rank(&b.name)).then_with(|| a.name.cmp(&b.name)));
    }

    // --- Monitors ---------------------------------------------------------------------------

    /// The monitor a workspace is pinned to, or the one it calls home.
    fn wanted_monitor(&self, ws: &str, home: Option<&str>) -> Option<u32> {
        let pinned = self.cfg.assign.iter().find(|a| a.0 == ws).and_then(|a| a.1.iter().find_map(|p| self.mons.iter().find(|m| m.matches(p))));
        pinned.or_else(|| self.mons.iter().find(|m| Some(m.key.as_str()) == home)).map(|m| m.id)
    }

    /// The one with the menu bar. While displays change, macOS may not name any.
    fn main_monitor(&self) -> u32 {
        self.mons.iter().find(|m| m.main).unwrap_or(&self.mons[0]).id
    }

    /// What `Ws::home` is for a workspace that lives on this monitor.
    fn home_on(&self, mon: u32) -> Option<String> {
        (mon != self.main_monitor()).then(|| self.mon(mon).key.clone())
    }

    fn settle(&mut self, name: &str, mon: u32) {
        let home = self.home_on(mon);
        let ws = self.ws_mut(name);
        (ws.mon, ws.home) = (mon, home);
    }

    /// Displays changed. A workspace that is not pinned lives on the main monitor, or on the other
    /// one that it was put on. It goes home when its monitor returns, and stays on the main one
    /// until then. The focused workspace stays in view, and the other monitors show what they
    /// showed before.
    pub fn set_monitors(&mut self, mut mons: Vec<Monitor>) {
        if mons.is_empty() {
            return; // Asleep: keep everything until a display is back.
        }
        mons.sort_by(|a, b| (a.frame.x, a.frame.y).partial_cmp(&(b.frame.x, b.frame.y)).expect("finite"));
        mons.iter_mut().zip(1..).for_each(|(m, n)| m.number = n);
        for m in &self.mons {
            let now = (m.key.clone(), self.active_on(m.id).to_string());
            self.showed.retain(|s| *s != now);
            self.showed.push(now);
        }
        let old = std::mem::replace(&mut self.mons, mons);
        for name in self.cfg.persistent.clone() {
            self.ws_mut(&name);
        }
        let main = self.main_monitor();
        for i in 0..self.wss.len() {
            let ws = &self.wss[i];
            let mon = self.wanted_monitor(&ws.name, ws.home.as_deref()).unwrap_or(main);
            // The same screen counts, too: it has other coordinates once the main one is gone.
            let to = self.mon(mon).clone();
            if let Some(from) = old.iter().find(|m| m.id == ws.mon).map(|m| m.frame).filter(|f| *f != to.frame) {
                for f in self.wss[i].floats.clone() {
                    self.wins.entry(f).and_modify(|w| w.float = w.float.offset(to.frame.x - from.x, to.frame.y - from.y).clamp_into(&to.visible));
                }
            }
            self.wss[i].mon = mon;
        }
        self.active.clear();
        let ids: Vec<(u32, String)> = self.mons.iter().map(|m| (m.id, m.key.clone())).collect();
        for (id, key) in ids {
            let here = |w: &&Ws| w.mon == id;
            let mine = |n: &&String| self.ws(n).is_some_and(|w| w.mon == id);
            let focused = Some(&self.focus_ws).filter(mine).cloned();
            let keep = self.showed.iter().rev().filter(|s| s.0 == key).map(|s| &s.1).find(mine).cloned();
            let any = || {
                let mine = || self.wss.iter().filter(here);
                mine().find(|w| self.occupied(w)).or_else(|| mine().next()).map(|w| w.name.clone())
            };
            let pick = focused.or(keep).or_else(any).unwrap_or_else(|| self.spare_ws());
            if self.ws(&pick).is_none_or(|w| w.mon != id) {
                self.settle(&pick, id);
            }
            self.active.insert(id, pick);
        }
        if !self.visible(&self.focus_ws) {
            self.focus_ws = self.active[&main].clone();
        }
        if self.prev_ws.is_empty() {
            self.prev_ws = self.focus_ws.clone();
        }
    }

    /// An empty workspace that no monitor shows. Named ones first, so it has a key binding.
    fn spare_ws(&self) -> String {
        let free = |w: &&Ws| !self.visible(&w.name) && !self.occupied(w) && !self.cfg.assign.iter().any(|a| a.0 == w.name);
        self.wss.iter().rev().find(free).map(|w| w.name.clone()).unwrap_or_else(|| {
            (1..).map(|n: u32| n.to_string()).find(|n| self.ws(n).is_none()).expect("numbers never run out")
        })
    }

    fn find_monitor(&self, to: &MonRef, wrap: bool) -> Option<u32> {
        let here = self.focused_monitor();
        let i = self.mons.iter().position(|m| m.id == here)?;
        let n = self.mons.len();
        let step = |forward: bool| match (forward, wrap) {
            (true, true) => Some((i + 1) % n),
            (false, true) => Some((i + n - 1) % n),
            (true, false) => Some(i + 1).filter(|j| *j < n),
            (false, false) => i.checked_sub(1),
        };
        let found = match to {
            MonRef::Next => step(true).map(|j| self.mons[j].id),
            MonRef::Prev => step(false).map(|j| self.mons[j].id),
            MonRef::Name(p) => self.mons.iter().find(|m| m.matches(p)).map(|m| m.id),
            MonRef::Dir(d) => {
                let c = self.mon(here).frame.center();
                let others = self.mons.iter().filter(|m| m.id != here);
                let near = others.filter_map(|m| Some((d.distance(c, m.frame.center())?, m.id))).min_by(|a, b| a.0.total_cmp(&b.0));
                near.map(|x| x.1).or_else(|| if wrap { step(d.forward()).map(|j| self.mons[j].id) } else { None })
            }
        };
        found.filter(|m| *m != here)
    }

    // --- Windows coming, going and changing -------------------------------------------------

    /// Take in the complete list of an app's windows. Returns those that are new.
    pub fn sync_app(&mut self, pid: i32, list: &[Report], now: Instant) -> Vec<Wid> {
        let mut gone: Vec<Wid> = self.wins.iter().filter(|(id, w)| w.pid == pid && !list.iter().any(|r| r.id == **id)).map(|(id, _)| *id).collect();
        let mut fresh = vec![];
        for r in list {
            if self.wins.contains_key(&r.id) {
                self.update(r);
                continue;
            }
            // Another native tab of the same window: it takes over the place of the one it hides.
            let there = |g: &Wid| [self.last_rect(*g), self.wins[g].real].into_iter().flatten().any(|o| o.near(&r.frame, 3.0));
            let tab = gone.iter().position(|g| self.wins[g].kind == r.kind && there(g));
            if let Some(i) = tab {
                self.replace(gone.swap_remove(i), r);
                continue;
            }
            self.adopt(pid, r);
            if self.opens_on.contains_key(&pid) {
                self.sent_off.retain(|s| now.duration_since(s.1) < SETTLE);
                self.sent_off.push((r.id, now));
            }
            fresh.push(r.id);
        }
        for g in gone {
            self.remove(g, now);
        }
        fresh
    }

    fn last_rect(&self, wid: Wid) -> Option<Rect> {
        let w = self.wins.get(&wid)?;
        if w.kind == Kind::Float { Some(w.float) } else { self.ws(&w.ws)?.tree.rect(wid) }
    }

    fn update(&mut self, r: &Report) {
        let w = self.wins.get_mut(&r.id).expect("known");
        w.title.clone_from(&r.title);
        w.minimized = r.minimized;
        w.native_full = r.native_full;
        self.refresh_presence(r.id);
    }

    fn refresh_presence(&mut self, wid: Wid) {
        let present = self.on_desk(wid);
        if let Some(ws) = self.wins.get(&wid).map(|w| w.ws.clone()) {
            self.ws_mut(&ws).tree.set_absent(wid, !present);
        }
    }

    fn adopt(&mut self, pid: i32, r: &Report) {
        // A saved layout may already have a place for it.
        let saved = self.wss.iter().find_map(|w| {
            let kind = if w.tree.contains(r.id) { Kind::Tile } else if w.floats.contains(&r.id) { Kind::Float } else { return None };
            Some((w.name.clone(), kind))
        });
        let using = self.focused().is_some_and(|w| self.wins[&w].pid == pid);
        let told = self.opens_on.get(&pid).filter(|_| !using).cloned();
        let (ws, kind) = saved.clone().unwrap_or_else(|| (told.unwrap_or(self.focus_ws.clone()), r.kind));
        let area = self.mon(self.ws(&ws).map_or(0, |w| w.mon)).visible;
        self.wins.insert(
            r.id,
            Win {
                pid,
                ws: ws.clone(),
                title: r.title.clone(),
                kind,
                float: r.frame.clamp_into(&area),
                real: None,
                minimized: r.minimized,
                native_full: r.native_full,
                full: false,
                restored: saved.is_some(),
            },
        );
        if saved.is_none() {
            let how = self.cfg.insert;
            let w = self.ws_mut(&ws);
            match kind {
                Kind::Tile => w.tree.insert(r.id, how),
                Kind::Float => w.floats.push(r.id),
            }
        }
        self.refresh_presence(r.id);
    }

    fn replace(&mut self, old: Wid, r: &Report) {
        let mut w = self.wins.remove(&old).expect("known");
        let ws = self.ws_mut(&w.ws);
        ws.tree.replace(old, r.id);
        ws.floats.iter_mut().filter(|f| **f == old).for_each(|f| *f = r.id);
        if ws.recent == Some(old) {
            ws.recent = Some(r.id);
        }
        w.title.clone_from(&r.title);
        self.wins.insert(r.id, w);
        if let Some(m) = self.mins.remove(&old) {
            self.mins.insert(r.id, m);
        }
        self.update(r);
    }

    pub fn remove(&mut self, wid: Wid, now: Instant) {
        if self.focused() == Some(wid) {
            // macOS now gives the keyboard to some other window of the app, maybe on another
            // workspace. Do not follow it there.
            self.guard = Some(now + ECHO);
        }
        let Some(w) = self.wins.remove(&wid) else { return };
        self.mins.remove(&wid);
        let ws = self.ws_mut(&w.ws);
        ws.tree.remove(wid);
        ws.floats.retain(|f| *f != wid);
        if ws.recent == Some(wid) {
            ws.recent = None;
        }
        self.tidy();
    }

    /// At startup, tile a window on the monitor it is on instead of the focused one.
    pub fn keep_on_monitor(&mut self, wid: Wid, frame: Rect) {
        let mon = self.monitor_at(frame.center());
        // After a crash it may be parked in the corner of another monitor than its own.
        if self.wins.get(&wid).is_some_and(|w| !w.restored && self.ws(&w.ws).is_some_and(|s| s.mon != mon)) {
            let here = self.active_on(mon).to_string();
            self.send_to_ws(wid, &here, false);
        }
    }

    /// Apply the window rules to a new window.
    pub fn detected(&mut self, wid: Wid, starting: bool) {
        let Some(w) = self.wins.get(&wid).filter(|w| !w.restored) else { return };
        let app = self.apps.get(&w.pid).cloned().unwrap_or_default();
        for c in self.cfg.rules_for(&app, &w.title, &w.ws, starting) {
            self.apply_to(wid, &c);
        }
    }

    /// Run a window rule's command on the window it matched.
    fn apply_to(&mut self, wid: Wid, cmd: &Command) {
        match cmd {
            Command::ToWorkspace { to: WsRef::Name(n), .. } => self.send_to_ws(wid, n, false),
            Command::Layout(w) if w[..] == [Word::Floating] => self.set_kind(wid, Kind::Float),
            Command::Layout(w) if w[..] == [Word::Tiling] => self.set_kind(wid, Kind::Tile),
            _ => {}
        }
    }

    pub fn app_gone(&mut self, pid: i32, now: Instant) {
        self.sync_app(pid, &[], now);
        self.apps.remove(&pid);
        self.opens_on.remove(&pid);
    }

    pub fn app_hidden(&mut self, pid: i32, hidden: bool, now: Instant) {
        if self.apps.get(&pid).is_none_or(|a| a.hidden == hidden) {
            return;
        }
        if hidden && self.focused().is_some_and(|f| self.wins[&f].pid == pid) {
            self.guard = Some(now + ECHO);
        }
        self.apps.entry(pid).and_modify(|a| a.hidden = hidden);
        let mine: Vec<Wid> = self.wins.iter().filter(|(_, w)| w.pid == pid).map(|(id, _)| *id).collect();
        mine.into_iter().for_each(|w| self.refresh_presence(w));
    }

    /// Forget empty workspaces that are neither persistent nor on screen.
    fn tidy(&mut self) {
        let keep: Vec<bool> = self
            .wss
            .iter()
            .map(|w| self.occupied(w) || self.visible(&w.name) || self.cfg.persistent.contains(&w.name))
            .collect();
        let mut k = keep.into_iter();
        self.wss.retain(|_| k.next().expect("same length"));
    }

    // --- Focus ------------------------------------------------------------------------------

    /// Make `wid` the focused window, showing its workspace if need be.
    fn focus_window(&mut self, wid: Wid) {
        let Some(name) = self.wins.get(&wid).map(|w| w.ws.clone()) else { return };
        let before = self.focused();
        if name != self.focus_ws {
            self.show(&name);
        }
        let ws = self.ws_mut(&name);
        ws.recent = Some(wid);
        ws.tree.touch(wid);
        if ws.floats.contains(&wid) {
            ws.floats.retain(|f| *f != wid);
            ws.floats.push(wid);
        }
        for (id, w) in &mut self.wins {
            w.full &= *id == wid || w.ws != name; // full screen ends when focus moves on
        }
        if before != Some(wid) {
            self.prev_win = before.or(self.prev_win);
        }
    }

    /// Bring a workspace on screen, on its own monitor, and focus it.
    fn show(&mut self, name: &str) {
        let mon = self.ws_mut(name).mon;
        self.active.insert(mon, name.to_string());
        if self.focus_ws != name {
            self.prev_ws = std::mem::replace(&mut self.focus_ws, name.to_string());
        }
        self.tidy();
    }

    /// Tilescape itself just asked macOS to focus `wid`.
    pub fn asked_focus(&mut self, wid: Wid, now: Instant) {
        self.asked.retain(|a| now.duration_since(a.1) < ECHO && a.0 != wid);
        self.asked.push((wid, now));
    }

    /// macOS says `wid` has the keyboard. `alive` tells whether the window we think is focused
    /// still exists: if it does not, macOS chose `wid` by itself and nobody asked for it.
    pub fn native_focus(&mut self, wid: Wid, alive: bool, now: Instant) -> Verdict {
        let Some(win) = self.wins.get(&wid) else { return Verdict::Ignore };
        let ws = win.ws.clone();
        let uninvited = self.sent_off.iter().any(|s| s.0 == wid && now.duration_since(s.1) < SETTLE);
        if self.typing_in() == Some(wid) && self.focus_ws == ws {
            self.asked.clear();
            return Verdict::Ignore;
        }
        // While several requests are in flight, their answers arrive one by one. Only the last
        // request counts.
        if self.asked.iter().any(|a| a.0 == wid && now.duration_since(a.1) < ECHO) {
            return Verdict::Ignore;
        }
        let forced = !alive || self.guard.is_some_and(|g| now < g);
        if forced && !self.visible(&ws) || uninvited && self.focus_ws != ws {
            return Verdict::Reject;
        }
        self.focus_window(wid);
        Verdict::Accepted
    }

    // --- Commands ---------------------------------------------------------------------------

    fn resolve_ws(&self, to: &WsRef) -> Option<String> {
        if let WsRef::Name(n) = to {
            return Some(n.clone());
        }
        let mon = self.focused_monitor();
        let here: Vec<&Ws> = self.wss.iter().filter(|w| w.mon == mon && (self.occupied(w) || w.name == self.focus_ws)).collect();
        let i = here.iter().position(|w| w.name == self.focus_ws)?;
        let j = match to {
            WsRef::Next(true) => (i + 1) % here.len(),
            WsRef::Prev(true) => (i + here.len() - 1) % here.len(),
            WsRef::Next(_) => i + 1,
            _ => i.wrapping_sub(1),
        };
        here.get(j).map(|w| w.name.clone())
    }

    fn send_to_ws(&mut self, wid: Wid, name: &str, follow: bool) {
        let Some(w) = self.wins.get(&wid) else { return };
        let (from, kind) = (w.ws.clone(), w.kind);
        if from == name {
            return;
        }
        let was = self.mon(self.ws(&from).map_or(0, |w| w.mon)).visible;
        let to_mon = self.ws_mut(name).mon;
        let to = self.mon(to_mon).visible;
        let how = self.cfg.insert;
        let old = self.ws_mut(&from);
        old.tree.remove(wid);
        old.floats.retain(|f| *f != wid);
        if old.recent == Some(wid) {
            old.recent = None;
        }
        let new = self.ws_mut(name);
        match kind {
            Kind::Tile => new.tree.insert(wid, how),
            Kind::Float => new.floats.push(wid),
        }
        new.recent = Some(wid);
        new.tree.touch(wid);
        let w = self.wins.get_mut(&wid).expect("known");
        w.ws = name.into();
        w.full = false;
        if kind == Kind::Float {
            w.float = w.float.offset(to.x - was.x, to.y - was.y).clamp_into(&to);
        }
        self.refresh_presence(wid);
        if follow {
            self.focus_window(wid);
        }
        self.tidy();
    }

    fn ws_to_monitor(&mut self, name: &str, mon: u32) {
        let from = self.ws_mut(name).mon;
        if from == mon {
            return;
        }
        let (a, b) = (self.mon(from).visible, self.mon(mon).visible);
        for f in self.ws_mut(name).floats.clone() {
            self.wins.entry(f).and_modify(|w| w.float = w.float.offset(b.x - a.x, b.y - a.y).clamp_into(&b));
        }
        self.settle(name, mon);
        if self.active_on(from) == name {
            // The monitor it left shows its next workspace, preferably one with windows.
            let mine = || self.wss.iter().filter(|w| w.mon == from && w.name != name);
            let prev = mine().find(|w| w.name == self.prev_ws);
            let next = prev.or_else(|| mine().find(|w| self.occupied(w))).or_else(|| mine().next()).map(|w| w.name.clone());
            let next = next.unwrap_or_else(|| self.spare_ws());
            if self.ws(&next).is_none_or(|w| w.mon != from) {
                self.settle(&next, from);
            }
            self.active.insert(from, next);
            self.active.insert(mon, name.into());
        }
    }

    /// The nearest window in `dir` by position, for when a floating window is involved.
    fn nearest(&self, from: Wid, dir: Dir) -> Option<Wid> {
        let ws = self.ws(&self.focus_ws)?;
        let at = self.last_rect(from)?.center();
        let all = ws.tree.present_windows().into_iter().chain(ws.floats.iter().copied().filter(|f| self.on_desk(*f)));
        let near = all.filter(|w| *w != from).filter_map(|w| Some((dir.distance(at, self.last_rect(w)?.center())?, w)));
        near.min_by(|a, b| a.0.total_cmp(&b.0)).map(|n| n.1)
    }

    pub fn run(&mut self, cmd: &Command) -> Result<Vec<Effect>, String> {
        let mut fx = vec![];
        let focused = self.focused();
        let here = self.focus_ws.clone();
        let need = || focused.ok_or_else(|| "no window is focused".to_string());
        match cmd {
            Command::Focus(d) => {
                let wid = need()?;
                let tiled = self.wins[&wid].kind == Kind::Tile;
                let next = tiled.then(|| self.ws(&here)?.tree.look(wid, *d)).flatten();
                if let Some(n) = next.or_else(|| self.nearest(wid, *d).filter(|n| !tiled || self.wins[n].kind == Kind::Float)) {
                    self.focus_window(n);
                }
            }
            Command::FocusWindow(id) => {
                if !self.wins.contains_key(id) {
                    return Err(format!("there is no window {id}"));
                }
                self.focus_window(*id);
                fx.push(Effect::Refocus);
            }
            Command::FocusCycle(forward) => {
                let all = self.ws(&here).map_or(vec![], |w| w.tree.present_windows());
                let i = all.iter().position(|w| Some(*w) == focused).unwrap_or(0) + all.len();
                if !all.is_empty() {
                    self.focus_window(all[if *forward { i + 1 } else { i - 1 } % all.len()]);
                }
            }
            Command::FocusBack => {
                if let Some(p) = self.prev_win.filter(|p| self.on_desk(*p)) {
                    self.focus_window(p);
                }
            }
            Command::FocusMonitor(to, wrap) => {
                if let Some(m) = self.find_monitor(to, *wrap) {
                    let there = self.active_on(m).to_string();
                    self.show(&there);
                }
            }
            Command::Move(d) => {
                let wid = need()?;
                if self.wins[&wid].kind == Kind::Float {
                    let area = self.cfg.area(self.mon(self.focused_monitor()));
                    let step = if d.forward() { 50.0 } else { -50.0 };
                    let (dx, dy) = if d.axis() == Axis::H { (step, 0.0) } else { (0.0, step) };
                    self.wins.entry(wid).and_modify(|w| w.float = w.float.offset(dx, dy).clamp_into(&area));
                } else {
                    self.ws_mut(&here).tree.shift(wid, *d);
                }
            }
            Command::Join(d) => {
                self.ws_mut(&here).tree.join(need()?, *d);
            }
            Command::Resize(dim, by) => {
                self.ws_mut(&here).tree.resize(need()?, *dim, *by);
            }
            Command::Workspace { to, back } => {
                if let Some(name) = self.resolve_ws(to) {
                    if name != here {
                        self.show(&name);
                    } else if *back {
                        return self.run(&Command::WorkspaceBack);
                    }
                }
            }
            Command::WorkspaceBack => self.show(&self.prev_ws.clone()),
            Command::ToWorkspace { to, window, follow } => {
                let wid = window.map_or_else(need, Ok)?;
                if !self.wins.contains_key(&wid) {
                    return Err(format!("there is no window {wid}"));
                }
                if let Some(name) = self.resolve_ws(to) {
                    self.send_to_ws(wid, &name, *follow);
                }
            }
            Command::OpenOn { pid, ws } => {
                match ws {
                    Some(ws) => self.opens_on.insert(*pid, ws.clone()),
                    None => self.opens_on.remove(pid),
                };
            }
            Command::ToMonitor { to, wrap, follow } => {
                let wid = need()?;
                if let Some(m) = self.find_monitor(to, *wrap) {
                    let there = self.active_on(m).to_string();
                    self.send_to_ws(wid, &there, *follow);
                }
            }
            Command::WorkspaceToMonitor { to, wrap } => {
                if self.cfg.assign.iter().any(|a| a.0 == here) && self.wanted_monitor(&here, None).is_some() {
                    return Err(format!("workspace {here} is pinned to its monitor"));
                }
                if let Some(m) = self.find_monitor(to, *wrap) {
                    self.ws_to_monitor(&here, m);
                }
            }
            Command::Layout(words) => self.layout(focused, words)?,
            Command::Flatten => self.ws_mut(&here).tree.flatten_all(),
            Command::Balance => self.ws_mut(&here).tree.balance(),
            Command::Fullscreen(on) => {
                let w = self.wins.get_mut(&need()?).expect("known");
                w.full = on.unwrap_or(!w.full);
            }
            Command::NativeFullscreen(on) => fx.push(Effect::NativeFullscreen(need()?, *on)),
            Command::Minimize => fx.push(Effect::Minimize(need()?)),
            Command::Close(window) => {
                let wid = window.map_or_else(need, Ok)?;
                if !self.wins.contains_key(&wid) {
                    return Err(format!("there is no window {wid}"));
                }
                fx.push(Effect::Close(wid));
            }
            Command::CloseOthers => {
                let keep = need()?;
                let ws = self.ws(&here).expect("focused");
                fx.extend(ws.tree.windows().into_iter().chain(ws.floats.clone()).filter(|w| *w != keep).map(Effect::Close));
            }
            Command::Mode(m) => {
                if !self.cfg.modes.iter().any(|x| x.0 == *m) {
                    return Err(format!("there is no mode '{m}'"));
                }
                if self.mode != *m {
                    self.mode.clone_from(m);
                    fx.push(Effect::ModeChanged);
                }
            }
            Command::Reload => fx.push(Effect::Reload),
            Command::Exec(s) => fx.push(Effect::Exec(s.clone())),
            Command::MoveMouse { window, lazy } => fx.push(Effect::Mouse { window: *window, lazy: *lazy }),
            Command::Enable(on) => {
                self.enabled = on.unwrap_or(!self.enabled);
                fx.push(Effect::EnabledChanged);
            }
            Command::Quit => fx.push(Effect::Quit),
        }
        Ok(fx)
    }

    /// `layout a b c`: the first one that is not already in effect.
    fn layout(&mut self, focused: Option<Wid>, words: &[Word]) -> Result<(), String> {
        let here = self.focus_ws.clone();
        let kind = focused.map(|w| self.wins[&w].kind);
        let (layout, axis) = self.ws_mut(&here).tree.layout_at(focused);
        let holds = |w: &Word| match w {
            Word::Floating => kind == Some(Kind::Float),
            Word::Tiling => kind != Some(Kind::Float),
            Word::Set(l, a) => kind != Some(Kind::Float) && l.is_none_or(|l| l == layout) && a.is_none_or(|a| a == axis),
        };
        let pick = *words.iter().find(|w| !holds(w)).unwrap_or(&words[0]);
        if holds(&pick) {
            return Ok(());
        }
        match pick {
            Word::Floating | Word::Tiling => {
                let wid = focused.ok_or("no window is focused")?;
                self.set_kind(wid, if pick == Word::Floating { Kind::Float } else { Kind::Tile });
            }
            Word::Set(l, a) => {
                if kind == Some(Kind::Float) {
                    return Err("the focused window is floating".into());
                }
                self.ws_mut(&here).tree.set_layout(focused, l, a);
            }
        }
        Ok(())
    }

    pub fn set_kind(&mut self, wid: Wid, kind: Kind) {
        let Some(w) = self.wins.get(&wid).filter(|w| w.kind != kind) else { return };
        let name = w.ws.clone();
        let area = self.cfg.area(self.mon(self.ws(&name).map_or(0, |w| w.mon)));
        let how = self.cfg.insert;
        let w = self.wins.get_mut(&wid).expect("known");
        w.kind = kind;
        w.full = false;
        // Its own size from before it was tiled, unless that would still fill the screen.
        if kind == Kind::Float && w.float.w * w.float.h > area.w * area.h * 0.7 {
            w.float = area.scale(0.6);
        }
        w.float = w.float.clamp_into(&area);
        let ws = self.ws_mut(&name);
        if kind == Kind::Float {
            ws.tree.remove(wid);
            ws.floats.push(wid);
        } else {
            ws.floats.retain(|f| *f != wid);
            ws.tree.insert(wid, how);
            ws.tree.touch(wid);
        }
        self.refresh_presence(wid);
    }

    // --- Mouse ------------------------------------------------------------------------------

    pub fn dragged_edges(&mut self, wid: Wid, now: Rect) {
        if let Some(ws) = self.wins.get(&wid).map(|w| w.ws.clone()) {
            self.ws_mut(&ws).tree.drag_edges(wid, now);
        }
    }

    /// A floating window was moved or resized by hand; it may have changed monitors.
    pub fn floated(&mut self, wid: Wid, now: Rect) {
        let mon = self.monitor_at(now.center());
        let to = self.active_on(mon).to_string();
        if let Some(w) = self.wins.get(&wid) {
            if w.ws != to && self.visible(&w.ws) {
                self.send_to_ws(wid, &to, self.focused() == Some(wid));
            }
            self.wins.entry(wid).and_modify(|w| w.float = now);
        }
    }

    /// A tiled window was dropped at `p`: trade places with what is there.
    pub fn dropped(&mut self, wid: Wid, p: Point) {
        let mon = self.monitor_at(p);
        let to = self.active_on(mon).to_string();
        let Some(from) = self.wins.get(&wid).map(|w| w.ws.clone()) else { return };
        if to != from {
            return self.send_to_ws(wid, &to, true);
        }
        let tree = &mut self.ws_mut(&to).tree;
        let hit = tree.present_windows().into_iter().find(|w| *w != wid && tree.rect(*w).is_some_and(|r| r.contains(p)));
        if let Some(other) = hit {
            tree.swap(wid, other);
            tree.touch(wid);
        }
    }

    // --- Where everything goes --------------------------------------------------------------

    pub fn place(&mut self) -> Placement {
        let mut out = Placement::default();
        let mons = self.mons.clone();
        for m in &mons {
            let name = self.active_on(m.id).to_string();
            let area = self.cfg.area(m);
            let sp = Spacing { inner_h: self.cfg.inner.0.on(m), inner_v: self.cfg.inner.1.on(m), accordion: self.cfg.accordion };
            let recent = self.recent_in(&name);
            let mins = std::mem::take(&mut self.mins);
            let mut tiles = self.ws_mut(&name).tree.arrange(area, &sp, &mins);
            self.mins = mins;
            // The focused tile is on top, which matters in accordions and full screen.
            tiles.sort_by_key(|t| Some(t.0) == recent);
            for (wid, rect) in tiles {
                let rect = if self.wins.get(&wid).is_some_and(|w| w.full) { area } else { rect };
                out.shown.push(Shown { wid, rect, mon: m.id, float: false });
            }
            for wid in self.ws(&name).expect("active").floats.clone() {
                if self.on_desk(wid) {
                    let w = &self.wins[&wid];
                    out.shown.push(Shown { wid, rect: if w.full { area } else { w.float }, mon: m.id, float: true });
                }
            }
        }
        for ws in self.wss.iter().filter(|w| !self.visible(&w.name)) {
            for wid in ws.tree.windows().into_iter().chain(ws.floats.iter().copied()) {
                if self.on_desk(wid) {
                    let size = ws.tree.rect(wid).filter(|r| r.w > 1.0).unwrap_or(self.wins[&wid].float);
                    out.parked.push((wid, self.parking(size, ws.mon)));
                }
            }
        }
        out.parked.sort_by_key(|p| p.0);
        out
    }

    /// A workspace's place among all of them and on the keyboard.
    pub fn spot(&self, name: &str) -> Spot {
        Spot { order: self.wss.iter().position(|w| w.name == name).unwrap_or(0), key: self.cfg.key_of(name) }
    }

    /// macOS will not move a window fully off screen, so hidden windows sit in a bottom corner
    /// with one point showing: whichever corner shows least on any monitor.
    pub fn parking(&self, size: Rect, mon: u32) -> Rect {
        let spots = self.mons.iter().flat_map(|m| {
            let f = m.frame;
            [(f.right() - 1.0, f.bottom() - 1.0), (f.x - size.w + 1.0, f.bottom() - 1.0)].map(|(x, y)| (m.id != mon, Rect::new(x, y, size.w, size.h)))
        });
        let seen = |r: &Rect| self.mons.iter().map(|m| m.frame.overlap(r)).sum::<f64>();
        spots.min_by(|a, b| seen(&a.1).total_cmp(&seen(&b.1)).then(a.0.cmp(&b.0))).expect("at least one monitor").1
    }

    /// Where parked windows go when Tilescape stops. `real` tells where a window is now: one whose app was hidden
    /// while it was parked is still in its corner, and would come back there.
    pub fn unparked(&mut self, real: impl Fn(Wid) -> Option<Rect>) -> Vec<(Wid, Rect)> {
        let mut all = self.place().parked;
        let sight = |r: &Rect| self.mons.iter().map(|m| m.frame.overlap(r)).sum::<f64>();
        let away = self.wins.keys().filter(|w| !self.on_desk(**w));
        all.extend(away.filter_map(|w| Some((*w, real(*w).filter(|r| sight(r) < r.w * r.h / 10.0)?))));
        for (wid, r) in &mut all {
            let w = &self.wins[wid];
            let area = self.cfg.area(self.mon(self.ws(&w.ws).map_or(0, |w| w.mon)));
            *r = if w.kind == Kind::Float { w.float } else { Rect { x: area.x, y: area.y, ..*r }.clamp_into(&area) };
        }
        all
    }

    // --- Keeping the layout across restarts -------------------------------------------------

    pub fn save(&self) -> String {
        let mut s = String::new();
        for w in self.wss.iter().filter(|w| self.occupied(w) || w.home.is_some()) {
            let floats: Vec<String> = w.floats.iter().map(u32::to_string).collect();
            s.push_str(&format!("ws\t{}\t{}\t{}\t{}\n", w.name, w.home.as_deref().unwrap_or(""), w.tree.save(), floats.join(" ")));
        }
        for m in &self.mons {
            s.push_str(&format!("on\t{}\t{}\n", m.key, self.active_on(m.id)));
        }
        s.push_str(&format!("focus\t{}\n", self.focus_ws));
        s
    }

    pub fn restore(&mut self, text: &str) {
        for line in text.lines() {
            match line.split('\t').collect::<Vec<_>>()[..] {
                ["ws", name, home, tree, floats] => {
                    let ws = self.ws_mut(name);
                    ws.home = Some(home.to_string()).filter(|h| !h.is_empty());
                    ws.floats = floats.split(' ').filter_map(|f| f.parse().ok()).collect();
                    if let Some(t) = Tree::load(tree) {
                        ws.tree = t;
                        for w in ws.tree.windows() {
                            ws.tree.set_absent(w, true);
                        }
                    }
                }
                ["on", key, name] => {
                    // Unless it only was there because its own monitor was missing.
                    let home = self.ws_mut(name).home.clone();
                    let lives = self.wanted_monitor(name, home.as_deref()).unwrap_or(self.main_monitor());
                    if self.mon(lives).key == key {
                        self.active.insert(lives, name.into());
                    }
                }
                ["focus", name] if self.ws(name).is_some() => self.focus_ws = name.into(),
                _ => {}
            }
        }
        self.set_monitors(self.mons.clone());
        self.prev_ws.clone_from(&self.focus_ws);
    }

    /// Drop saved windows that never showed up.
    pub fn forget_missing(&mut self) {
        for i in 0..self.wss.len() {
            let known = |w: &Wid| self.wins.contains_key(w);
            let missing: Vec<Wid> = self.wss[i].tree.windows().into_iter().filter(|w| !known(w)).collect();
            let floats: Vec<Wid> = self.wss[i].floats.iter().copied().filter(known).collect();
            self.wss[i].floats = floats;
            for w in missing {
                self.wss[i].tree.remove(w);
            }
        }
        self.tidy();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{command, config};

    fn mon(id: u32, name: &str, frame: Rect) -> Monitor {
        Monitor { id, number: 0, key: name.into(), name: name.into(), builtin: name.contains("Built"), main: id == 1, frame, visible: frame }
    }
    fn big() -> Monitor {
        mon(1, "DELL U2723QE", Rect::new(0.0, 0.0, 2560.0, 1440.0))
    }
    fn laptop() -> Monitor {
        mon(2, "Built-in Retina Display", Rect::new(2560.0, 323.0, 1728.0, 1117.0))
    }
    /// Two displays, workspace 9 pinned to the laptop, as in the user's setup.
    fn world() -> World {
        let c = config::parse("persistent-workspaces = ['1','2','3','4','5','6','7','8','9']\n[workspace-to-monitor-force-assignment]\n9 = 'built-in'").unwrap();
        World::new(c, vec![big(), laptop()])
    }
    fn rep(id: Wid, kind: Kind) -> Report {
        Report { id, kind, title: String::new(), frame: Rect::new(100.0 + f64::from(id), 100.0, 500.0, 400.0), minimized: false, native_full: false }
    }
    fn open(w: &mut World, pid: i32, ids: &[Wid]) {
        let mut all: Vec<Report> = w.wins.iter().filter(|x| x.1.pid == pid).map(|x| rep(*x.0, x.1.kind)).collect();
        for &id in ids {
            all.push(rep(id, Kind::Tile));
            w.sync_app(pid, &all, Instant::now());
            w.focus_window(id);
        }
    }
    fn run(w: &mut World, c: &str) -> Vec<Effect> {
        w.run(&command::parse(c).unwrap()).unwrap()
    }
    fn at(w: &mut World, id: Wid) -> Option<Shown> {
        w.place().shown.into_iter().find(|s| s.wid == id)
    }

    #[test]
    fn each_monitor_shows_a_workspace_with_a_key() {
        let w = world();
        assert_eq!((w.active_on(1), w.active_on(2)), ("1", "9"));
    }

    #[test]
    fn switching_workspaces_parks_and_restores() {
        let mut w = world();
        open(&mut w, 10, &[1, 2]);
        run(&mut w, "workspace 3");
        let p = w.place();
        assert_eq!((p.shown.len(), p.parked.len()), (0, 2));
        for (_, r) in &p.parked {
            let seen: f64 = w.mons.iter().map(|m| m.frame.overlap(r)).sum();
            assert!(seen <= 1.0, "a parked window shows {seen} points");
        }
        run(&mut w, "workspace-back-and-forth");
        assert_eq!(w.place().shown.len(), 2);
        assert_eq!(w.focused(), Some(2));
    }

    #[test]
    fn stale_focus_reports_do_not_move_the_focus_back() {
        let mut w = world();
        open(&mut w, 10, &[1, 2, 3]);
        let t = Instant::now();
        w.asked_focus(2, t);
        w.focus_window(2);
        w.asked_focus(1, t);
        w.focus_window(1);
        assert_eq!(w.native_focus(2, true, t), Verdict::Ignore, "the answer to the first request");
        assert_eq!(w.focused(), Some(1));
        assert_eq!(w.native_focus(2, true, t + Duration::from_secs(1)), Verdict::Accepted, "a real click later");
    }

    #[test]
    fn closing_a_window_does_not_teleport_to_another_workspace() {
        let mut w = world();
        open(&mut w, 10, &[1]);
        run(&mut w, "workspace 2");
        open(&mut w, 10, &[2]);
        let t = Instant::now();
        // macOS focuses the app's window on workspace 1 before we even hear of the closing.
        assert_eq!(w.native_focus(1, false, t), Verdict::Reject);
        w.sync_app(10, &[rep(1, Kind::Tile)], t);
        assert_eq!(w.native_focus(1, true, t), Verdict::Reject, "nor just after");
        assert_eq!(w.focused_ws(), "2");
        // Cmd-tab to it later on does switch.
        assert_eq!(w.native_focus(1, true, t + Duration::from_secs(1)), Verdict::Accepted);
        assert_eq!(w.focused_ws(), "1");
    }

    #[test]
    fn a_native_tab_takes_the_place_of_the_one_it_hides() {
        let mut w = world();
        open(&mut w, 10, &[1, 2, 3]);
        let spot = at(&mut w, 2).unwrap().rect;
        let tab = Report { frame: spot, ..rep(7, Kind::Tile) };
        let fresh = w.sync_app(10, &[rep(1, Kind::Tile), tab, rep(3, Kind::Tile)], Instant::now());
        assert!(fresh.is_empty());
        assert_eq!(at(&mut w, 7).unwrap().rect, spot);
        assert_eq!(w.place().shown.len(), 3);
    }

    #[test]
    fn a_native_tab_is_known_by_where_the_window_really_is() {
        let mut w = world();
        open(&mut w, 10, &[1, 2, 3]);
        run(&mut w, "focus left");
        run(&mut w, "fullscreen");
        // It fills the screen, but in whole lines of text.
        let shown = Rect { h: 1420.0, ..at(&mut w, 2).unwrap().rect };
        w.wins.entry(2).and_modify(|w| w.real = Some(shown));
        let list = [rep(1, Kind::Tile), Report { frame: shown, ..rep(7, Kind::Tile) }, rep(3, Kind::Tile)];
        assert!(w.sync_app(10, &list, Instant::now()).is_empty(), "no new window");
        assert_eq!((w.focused(), w.wins[&7].full), (Some(7), true));
        run(&mut w, "fullscreen off");
        assert_eq!(w.ws("1").unwrap().tree.windows(), [1, 7, 3]);
    }

    #[test]
    fn unplugging_a_monitor_and_plugging_it_back_changes_nothing() {
        let mut w = world();
        open(&mut w, 10, &[1]);
        run(&mut w, "workspace 9");
        open(&mut w, 11, &[5]);
        run(&mut w, "workspace 4");
        open(&mut w, 12, &[6]);
        run(&mut w, "move-workspace-to-monitor next");
        assert_eq!(w.active_on(2), "4");
        let before = w.place();
        w.set_monitors(vec![big()]);
        assert_eq!(w.mons.len(), 1);
        assert!(w.wss.iter().all(|x| x.mon == 1), "nothing left on the missing screen");
        w.set_monitors(vec![]); // asleep
        w.set_monitors(vec![big(), laptop()]);
        assert_eq!(w.ws("4").unwrap().mon, 2);
        assert_eq!(w.ws("9").unwrap().mon, 2);
        run(&mut w, "workspace 4");
        assert_eq!(w.place(), before);
        assert!(w.wss.iter().all(|x| x.name.parse::<u32>().unwrap() <= 9), "no invented workspaces");
    }

    #[test]
    fn hidden_and_minimized_windows_keep_their_place() {
        let mut w = world();
        open(&mut w, 10, &[1]);
        open(&mut w, 11, &[2]);
        open(&mut w, 12, &[3]);
        w.apps.insert(11, App::default());
        let before = w.place();
        w.app_hidden(11, true, Instant::now());
        assert_eq!(w.place().shown.len(), 2);
        w.app_hidden(11, false, Instant::now());
        assert_eq!(w.place(), before);
        w.sync_app(11, &[Report { minimized: true, ..rep(2, Kind::Tile) }], Instant::now());
        assert_eq!(w.place().shown.len(), 2);
    }

    #[test]
    fn stopping_brings_every_window_back_in_sight() {
        let mut w = world();
        for (pid, id) in [(10, 1), (11, 2), (12, 3)] {
            w.apps.insert(pid, App::default());
            open(&mut w, pid, &[id]);
        }
        run(&mut w, "workspace 3");
        let corner: HashMap<Wid, Rect> = w.place().parked.into_iter().collect();
        w.app_hidden(11, true, Instant::now()); // In its corner.
        run(&mut w, "workspace 1");
        w.app_hidden(12, true, Instant::now()); // In its place.
        run(&mut w, "workspace 3");
        let at = |id| Some(if id == 3 { Rect::new(1700.0, 6.0, 800.0, 1400.0) } else { corner[&id] });
        let mut back = w.unparked(at);
        back.sort_by_key(|b| b.0);
        assert_eq!(back.iter().map(|b| b.0).collect::<Vec<_>>(), [1, 2]);
        assert!(back.iter().all(|(_, r)| big().frame.overlap(r) == r.w * r.h), "{back:?}");
    }

    #[test]
    fn floating_toggle_and_directional_focus_between_layers() {
        let mut w = world();
        open(&mut w, 10, &[1, 2]);
        run(&mut w, "layout floating tiling");
        assert_eq!(w.wins[&2].kind, Kind::Float);
        assert_eq!(at(&mut w, 1).unwrap().rect.w, 2548.0);
        w.floated(2, Rect::new(10.0, 10.0, 300.0, 300.0));
        run(&mut w, "focus right");
        assert_eq!(w.focused(), Some(1));
        run(&mut w, "focus left");
        assert_eq!(w.focused(), Some(2));
        run(&mut w, "layout floating tiling");
        assert_eq!(w.wins[&2].kind, Kind::Tile);
    }

    #[test]
    fn full_screen_ends_when_focus_moves_on() {
        let mut w = world();
        open(&mut w, 10, &[1, 2]);
        run(&mut w, "fullscreen");
        assert_eq!(at(&mut w, 2).unwrap().rect.w, 2548.0);
        run(&mut w, "focus left");
        assert!(at(&mut w, 2).unwrap().rect.w < 1300.0);
    }

    #[test]
    fn sending_a_window_away_leaves_focus_unless_told_to_follow() {
        let mut w = world();
        open(&mut w, 10, &[1, 2]);
        run(&mut w, "move-node-to-workspace 5");
        assert_eq!((w.focused_ws(), w.focused()), ("1", Some(1)));
        run(&mut w, "move-node-to-monitor --focus-follows-window right");
        assert_eq!((w.focused_ws(), w.focused()), ("9", Some(1)));
    }

    #[test]
    fn a_screen_shows_the_letter_pinned_to_it() {
        let c = "persistent-workspaces = ['1','2','9','A','M','P','Q','R','0']\n[workspace-to-monitor-force-assignment]\nP = 'built-in'\n0 = 'built-in'";
        let mut w = World::new(config::parse(c).unwrap(), vec![big(), laptop()]);
        assert_eq!((w.active_on(1), w.active_on(2)), ("1", "P"));
        run(&mut w, "workspace Q");
        assert_eq!((w.active_on(1), w.active_on(2), w.focused_ws()), ("Q", "P", "Q"));
        // Its key goes there from the other screen, and the screens keep what they show.
        run(&mut w, "workspace P");
        assert_eq!((w.active_on(1), w.active_on(2), w.focused_ws()), ("Q", "P", "P"));
        run(&mut w, "workspace Q");
        // Lid closed, then open again.
        w.set_monitors(vec![big()]);
        assert_eq!(w.active_on(1), "Q");
        w.set_monitors(vec![big(), laptop()]);
        assert_eq!((w.active_on(1), w.active_on(2)), ("Q", "P"));
    }

    #[test]
    fn turning_the_main_monitor_off_and_on_changes_nothing() {
        let c = "persistent-workspaces = ['1','2','9','A','M','P','Q','R','0','Z']\n[workspace-to-monitor-force-assignment]\nP = 'built-in'\n0 = 'built-in'";
        let mut w = World::new(config::parse(c).unwrap(), vec![big(), laptop()]);
        let alone = || Monitor { main: true, ..mon(2, "Built-in Retina Display", Rect::new(0.0, 0.0, 1728.0, 1117.0)) };
        let on = |w: &World, id: u32| w.wss.iter().filter(|x| x.mon == id).map(|x| x.name.clone()).collect::<String>();
        run(&mut w, "workspace 0");
        run(&mut w, "workspace Q");
        open(&mut w, 10, &[1]);
        let before = w.place();
        w.set_monitors(vec![alone()]);
        assert_eq!((w.active_on(2), w.focused_ws()), ("Q", "Q"), "the work in hand stays in view");
        w.set_monitors(vec![]); // asleep
        // It returns under another number, and is the main one again only a moment later.
        let back = |main| Monitor { id: 7, main, ..big() };
        w.set_monitors(vec![back(false), alone()]);
        w.set_monitors(vec![back(true), laptop()]);
        assert_eq!((on(&w, 7).as_str(), on(&w, 2).as_str()), ("129AMQRZ", "P0"));
        assert_eq!((w.active_on(7), w.active_on(2), w.focused_ws()), ("Q", "0", "Q"));
        let same = |p: &Placement| p.shown.iter().map(|s| (s.wid, s.rect)).collect::<Vec<_>>();
        assert_eq!(same(&w.place()), same(&before));
        // Working on the laptop alone, the letters used there go to the big screen as well.
        w.set_monitors(vec![alone()]);
        run(&mut w, "workspace R");
        w.set_monitors(vec![back(true), laptop()]);
        assert_eq!((w.active_on(7), on(&w, 2).as_str(), w.focused_ws()), ("R", "P0", "R"));
    }

    #[test]
    fn monitors_go_by_number_from_the_left() {
        // "1" and "2" are also in the name of the first one.
        let c = "persistent-workspaces = ['A','B','C']\n[workspace-to-monitor-force-assignment]\nA = 1\nB = 2\nC = [3, '2']\n[gaps]\nouter.left = [{ monitor.2 = 50 }, 5]";
        let mut w = World::new(config::parse(c).unwrap(), vec![laptop(), big()]);
        let at = |w: &World| ["A", "B", "C"].map(|n| w.ws(n).unwrap().mon);
        assert_eq!(at(&w), [1, 2, 2]);
        assert_eq!([0, 1].map(|i| w.cfg.area(&w.mons[i]).x), [5.0, 2610.0]);
        run(&mut w, "workspace A");
        run(&mut w, "focus-monitor 2");
        assert_eq!(w.focused_monitor(), 2);
        // Another one to the left of both.
        w.set_monitors(vec![big(), laptop(), mon(3, "Side", Rect::new(-1000.0, 0.0, 1000.0, 1440.0))]);
        assert_eq!(at(&w), [3, 1, 2]);
        assert!(big().matches("U2723") && !big().matches("2723"), "a bare number is a place, never a model");
    }

    #[test]
    fn floating_windows_stay_on_their_screen() {
        let mut w = world();
        // Menu bars and the like.
        let seen = |m: Monitor| Monitor { visible: Rect::new(m.frame.x, m.frame.y + 30.0, m.frame.w, m.frame.h - 30.0), ..m };
        let alone = || seen(Monitor { main: true, ..mon(2, "Built-in Retina Display", Rect::new(0.0, 0.0, 1728.0, 1117.0)) });
        w.set_monitors(vec![seen(big()), seen(laptop())]);
        for (ws, id) in [("9", 1), ("1", 2)] {
            run(&mut w, &format!("workspace {ws}"));
            open(&mut w, 10, &[id]);
            run(&mut w, "layout floating");
        }
        let (side, main) = (Rect::new(3000.0, 700.0, 500.0, 400.0), Rect::new(200.0, 300.0, 500.0, 400.0));
        w.floated(1, side);
        w.floated(2, main);
        for _ in 0..3 {
            // The laptop's screen is now the main one, so it starts at zero.
            w.set_monitors(vec![alone()]);
            assert_eq!((w.wins[&1].float, w.wins[&2].float), (side.offset(-2560.0, -323.0), main));
            w.set_monitors(vec![seen(big()), seen(laptop())]);
            assert_eq!((w.wins[&1].float, w.wins[&2].float), (side, main));
        }
        // Fewer pixels on the same screen.
        w.set_monitors(vec![Monitor { main: true, ..mon(2, "Built-in Retina Display", Rect::new(0.0, 0.0, 800.0, 600.0)) }]);
        assert!(w.wins.values().all(|w| Rect::new(0.0, 0.0, 800.0, 600.0).overlap(&w.float) == 200_000.0));
    }

    #[test]
    fn the_first_big_monitor_takes_the_letters() {
        let c = "persistent-workspaces = ['1','P','Q','R']\n[workspace-to-monitor-force-assignment]\nP = 'built-in'";
        let alone = || Monitor { main: true, ..mon(2, "Built-in Retina Display", Rect::new(0.0, 0.0, 1728.0, 1117.0)) };
        let mut w = World::new(config::parse(c).unwrap(), vec![alone()]);
        run(&mut w, "workspace Q");
        open(&mut w, 10, &[1]);
        let saved = w.save();
        w.set_monitors(vec![big(), laptop()]);
        assert_eq!((w.active_on(1), w.active_on(2), w.focused_ws()), ("Q", "P", "Q"));
        // The same when Tilescape starts again after the monitor came.
        let mut n = World::new(config::parse(c).unwrap(), vec![big(), laptop()]);
        n.restore(&saved);
        assert_eq!((n.active_on(1), n.active_on(2), n.focused_ws()), ("Q", "P", "Q"));
    }

    #[test]
    fn a_workspace_of_a_side_monitor_returns_to_it() {
        // Nothing is pinned, so the laptop shows a spare workspace, and that one is its own.
        let c = "persistent-workspaces = ['1','2','3']";
        let mut w = World::new(config::parse(c).unwrap(), vec![big(), laptop()]);
        assert_eq!((w.active_on(1), w.active_on(2)), ("1", "3"));
        let mut n = World::new(config::parse(c).unwrap(), vec![big(), laptop()]);
        run(&mut w, "workspace 3");
        open(&mut w, 10, &[1]);
        n.restore(&w.save());
        assert_eq!((n.active_on(1), n.active_on(2), n.focused_ws()), ("1", "3", "3"));
        w.set_monitors(vec![Monitor { main: true, ..laptop() }]);
        w.set_monitors(vec![big(), laptop()]);
        assert_eq!((w.active_on(1), w.active_on(2), w.focused_ws()), ("1", "3", "3"));
        w.set_monitors(vec![big()]);
        w.set_monitors(vec![big(), laptop()]);
        assert_eq!((w.active_on(1), w.active_on(2), w.focused_ws()), ("1", "3", "3"));
    }

    #[test]
    fn a_window_in_native_full_screen_keeps_the_keyboard() {
        let mut w = world();
        let t = Instant::now();
        let full = |id| Report { native_full: true, ..rep(id, Kind::Tile) };
        // Alone on its workspace.
        open(&mut w, 10, &[1]);
        assert_eq!(w.native_focus(1, true, t), Verdict::Ignore);
        w.sync_app(10, &[full(1)], t);
        assert_eq!((w.focused(), w.typing_in()), (None, Some(1)));
        // Next to another, which must not get the keyboard: that would end the full screen.
        w.sync_app(10, &[rep(1, Kind::Tile)], t);
        open(&mut w, 11, &[2]);
        run(&mut w, "focus --window-id 1");
        w.sync_app(10, &[full(1)], t);
        assert_eq!((w.focused(), w.typing_in()), (Some(2), Some(1)));
        // A window that opens behind it changes nothing.
        w.sync_app(12, &[rep(3, Kind::Tile)], t);
        assert_eq!(w.typing_in(), Some(1));
        // The user goes to the other one, and back.
        assert_eq!(w.native_focus(2, true, t), Verdict::Accepted);
        assert_eq!(w.typing_in(), Some(2));
        assert_eq!(w.native_focus(1, true, t), Verdict::Accepted);
        assert_eq!(w.typing_in(), Some(1));
        // To another workspace, and back to the window that fills the screen.
        run(&mut w, "workspace 2");
        assert_eq!(w.typing_in(), None);
        run(&mut w, "workspace 1");
        assert_eq!(w.typing_in(), Some(1));
        // Out of full screen, it is an ordinary window again.
        w.sync_app(10, &[rep(1, Kind::Tile)], t);
        assert_eq!((w.focused(), w.typing_in()), (Some(1), Some(1)));
        w.sync_app(10, &[full(1)], t);
        w.apps.insert(10, App { name: String::new(), bundle: String::new(), hidden: true });
        assert_eq!(w.typing_in(), Some(2), "its app was hidden");
    }

    #[test]
    fn a_program_opens_its_windows_where_it_was_told() {
        let mut w = world();
        open(&mut w, 10, &[1]);
        run(&mut w, "open-windows-on 5 --pid 20");
        let (before, t) = (w.place().shown, Instant::now());
        w.sync_app(20, &[rep(7, Kind::Tile)], t);
        assert_eq!((w.wins[&7].ws.as_str(), w.focused_ws(), w.focused()), ("5", "1", Some(1)));
        assert_eq!(w.place().shown, before, "nothing moves in front of the user");
        // It may come to the front by itself, but only the user can go there. Telling it again, or
        // telling it another place, changes nothing for the window that is already open.
        run(&mut w, "open-windows-on 5 --pid 20");
        assert_eq!(w.native_focus(7, true, t + Duration::from_millis(300)), Verdict::Reject);
        run(&mut w, "open-windows-on 6 --pid 20");
        assert_eq!(w.wins[&7].ws, "5");
        assert_eq!(w.native_focus(7, true, t + Duration::from_millis(900)), Verdict::Reject);
        assert_eq!(w.focused_ws(), "1");
        assert_eq!(w.native_focus(7, true, t + Duration::from_secs(5)), Verdict::Accepted);
        assert_eq!(w.focused_ws(), "5");
        // Someone using the program gets its windows where they are.
        run(&mut w, "move-node-to-workspace --focus-follows-window 3");
        w.sync_app(20, &[rep(7, Kind::Tile), rep(8, Kind::Tile)], t);
        assert_eq!(w.wins[&8].ws, "3");
        run(&mut w, "workspace 1");
        run(&mut w, "open-windows-on current --pid 20");
        w.sync_app(20, &[rep(7, Kind::Tile), rep(8, Kind::Tile), rep(9, Kind::Tile)], t);
        assert_eq!(w.wins[&9].ws, "1");
        run(&mut w, "open-windows-on 5 --pid 20");
        w.app_gone(20, t);
        assert!(w.opens_on.is_empty());
    }

    #[test]
    fn dropping_swaps_or_changes_monitor() {
        let mut w = world();
        open(&mut w, 10, &[1, 2]);
        w.place();
        w.dropped(2, Point { x: 100.0, y: 100.0 });
        assert_eq!(w.ws("1").unwrap().tree.windows(), [2, 1]);
        w.dropped(2, Point { x: 3000.0, y: 800.0 });
        assert_eq!(w.wins[&2].ws, "9");
    }

    #[test]
    fn a_restart_restores_every_workspace() {
        let mut w = world();
        open(&mut w, 10, &[1, 2, 3]);
        run(&mut w, "join-with left");
        run(&mut w, "workspace 5");
        open(&mut w, 11, &[4]);
        let before = w.place();
        let mut n = world();
        n.restore(&w.save());
        let list = [1, 2, 3, 99].map(|i| rep(i, Kind::Tile));
        n.sync_app(11, &[rep(4, Kind::Tile)], Instant::now());
        n.sync_app(10, &list[..3], Instant::now());
        n.forget_missing();
        assert_eq!(n.focused_ws(), "5");
        run(&mut w, "workspace 1");
        run(&mut n, "workspace 1");
        assert_ne!(w.place(), before);
        let strip = |p: Placement| p.shown.iter().map(|s| (s.wid, s.rect)).collect::<std::collections::BTreeMap<_, _>>().into_iter().map(|(w, r)| (w, r.w, r.h)).collect::<Vec<_>>();
        assert_eq!(strip(n.place()), strip(w.place()));
    }

    #[test]
    fn a_crash_leaves_every_window_on_its_workspace() {
        // The laptop on top of a wider display, so windows of the one are parked in a corner of the other.
        let c = "[[on-window-detected]]\nrun = 'move-node-to-workspace 7'";
        let screens = || vec![big(), mon(2, "Built-in Retina Display", Rect::new(400.0, -1117.0, 1728.0, 1117.0))];
        let mut w = World::new(config::parse(c).unwrap(), screens());
        let up = w.active_on(2).to_string();
        run(&mut w, &format!("workspace {up}"));
        open(&mut w, 10, &[1]);
        run(&mut w, "move-workspace-to-monitor next");
        run(&mut w, "move-workspace-to-monitor prev");
        run(&mut w, "workspace 4");
        run(&mut w, "move-workspace-to-monitor prev");
        let corner = w.place().parked[0].1;
        assert_eq!(w.monitor_at(corner.center()), 1);
        let mut n = World::new(config::parse(c).unwrap(), screens());
        n.restore(&w.save());
        n.sync_app(10, &[Report { frame: corner, ..rep(1, Kind::Tile) }, rep(2, Kind::Tile)], Instant::now());
        for id in [1, 2] {
            n.keep_on_monitor(id, corner);
            n.detected(id, true);
        }
        assert_eq!((n.wins[&1].ws.as_str(), n.wins[&2].ws.as_str()), (up.as_str(), "7"));
    }

    #[test]
    fn closes_the_window_it_was_told() {
        let mut w = world();
        open(&mut w, 10, &[1, 2]);
        assert_eq!((run(&mut w, "close"), run(&mut w, "close --window-id 1")), (vec![Effect::Close(2)], vec![Effect::Close(1)]));
        assert!(w.run(&command::parse("close --window-id 9").unwrap()).is_err());
    }

    #[test]
    fn next_and_prev_can_go_around() {
        let mut w = world();
        for (ws, id) in [("4", 3), ("3", 2), ("1", 1)] {
            run(&mut w, &format!("workspace {ws}"));
            open(&mut w, 10, &[id]);
        }
        let mut go = |c: &str| {
            run(&mut w, c);
            w.focused_ws().to_string()
        };
        assert_eq!([go("workspace prev"), go("workspace --wrap-around prev"), go("workspace next")], ["1", "4", "4"]);
        assert_eq!([go("workspace --wrap-around next"), go("workspace --wrap-around next")], ["1", "3"]);
    }

    #[test]
    fn a_pinned_workspace_stays_put() {
        let mut w = world();
        run(&mut w, "workspace 9");
        assert!(w.run(&command::parse("move-workspace-to-monitor --wrap-around next").unwrap()).is_err());
    }

    /// Thousands of random events and commands: no window is lost or shown twice, and every tile is on its screen.
    #[test]
    fn random_events_never_lose_a_window() {
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut rnd = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        const DIRS: [&str; 4] = ["left", "down", "up", "right"];
        const PLAIN: [&str; 24] = [
            "layout tiles horizontal vertical", "layout accordion horizontal vertical", "layout floating tiling", "layout v_accordion", "fullscreen", "balance-sizes",
            "flatten-workspace-tree", "workspace-back-and-forth", "workspace next", "workspace prev", "focus-back-and-forth", "focus dfs-next", "focus dfs-prev",
            "focus-monitor next", "focus-monitor --wrap-around left", "move-node-to-monitor --wrap-around next", "move-node-to-monitor --focus-follows-window right",
            "move-workspace-to-monitor --wrap-around next", "resize smart +70", "resize smart -300", "resize width 200", "resize height +5000", "resize smart-opposite -40", "mode main",
        ];
        const NAMES: [&str; 6] = ["1", "2", "9", "web", "x", "0"];
        let c = "persistent-workspaces = ['1','2','9','A']\n[tilescape]\ninsert = 'dwindle'\n[workspace-to-monitor-force-assignment]\n9 = 'built-in'";
        let small = || mon(3, "Side", Rect::new(-1080.0, -200.0, 1080.0, 1920.0));
        let alone = || Monitor { main: true, ..mon(2, "Built-in Retina Display", Rect::new(0.0, 0.0, 1728.0, 1117.0)) };
        for round in 0..150 {
            let mut cfg = config::parse(c).unwrap();
            if round % 2 == 0 {
                cfg.insert = crate::tree::Insert::Even;
            }
            let (mut w, mut t, mut next) = (World::new(cfg, vec![big(), laptop()]), Instant::now(), 1);
            let mut open: HashMap<i32, Vec<Report>> = HashMap::new();
            for pid in 1..=3 {
                w.apps.insert(pid, App::default());
            }
            for _ in 0..150 {
                t += Duration::from_millis(rnd(900) as u64);
                let pid = 1 + rnd(3) as i32;
                let list = open.entry(pid).or_default();
                let mut ids: Vec<Wid> = w.wins.keys().copied().collect();
                ids.sort_unstable(); // The same every time.
                let any = (!ids.is_empty()).then(|| ids[rnd(ids.len())]);
                match rnd(16) {
                    0..=3 if list.len() < 5 => {
                        let kind = if rnd(4) == 0 { Kind::Float } else { Kind::Tile };
                        list.push(Report { frame: Rect::new(rnd(3000) as f64, rnd(1200) as f64, 100.0 + rnd(900) as f64, 100.0 + rnd(700) as f64), ..rep(next, kind) });
                        next += 1;
                    }
                    4 if !list.is_empty() => drop(list.remove(rnd(list.len()))),
                    5 if !list.is_empty() => {
                        let i = rnd(list.len());
                        (list[i].minimized, list[i].native_full) = [(true, false), (false, true), (false, false), (false, false)][rnd(4)];
                    }
                    6 => w.app_hidden(pid, rnd(2) == 0, t),
                    7 => w.set_monitors(match rnd(5) {
                        0 => vec![],
                        1 => vec![alone()],
                        2 => vec![big()],
                        3 => vec![big(), laptop(), small()],
                        _ => vec![laptop(), big()],
                    }),
                    8 => {
                        if let Some(a) = any {
                            w.native_focus(a, rnd(4) > 0, t);
                        }
                    }
                    9 => {
                        if let Some(a) = any {
                            let p = Point { x: rnd(5000) as f64 - 1000.0, y: rnd(2000) as f64 - 300.0 };
                            if w.wins[&a].kind == Kind::Float { w.floated(a, Rect::new(p.x, p.y, 300.0, 200.0)) } else { w.dropped(a, p) }
                        }
                    }
                    10 => {
                        if let Some(a) = any {
                            w.mins.insert(a, (rnd(900) as f64, rnd(900) as f64));
                        }
                    }
                    11 => {
                        let mut n = World::new(w.cfg.clone(), w.mons.clone());
                        n.restore(&w.save());
                        n.apps.clone_from(&w.apps);
                        for (pid, list) in &open {
                            n.sync_app(*pid, list, t);
                        }
                        n.forget_missing();
                        w = n;
                    }
                    k => {
                        let c = match k {
                            12 => format!("workspace {}", NAMES[rnd(6)]),
                            13 => format!("move-node-to-workspace {}", NAMES[rnd(6)]),
                            14 => format!("{} {}", ["focus", "move", "join-with"][rnd(3)], DIRS[rnd(4)]),
                            _ => PLAIN[rnd(PLAIN.len())].into(),
                        };
                        let _ = w.run(&command::parse(&c).unwrap());
                    }
                }
                w.sync_app(pid, &open[&pid], t);

                let p = w.place();
                let mut placed: Vec<Wid> = p.shown.iter().map(|s| s.wid).chain(p.parked.iter().map(|p| p.0)).collect();
                let mut want: Vec<Wid> = w.wins.keys().copied().filter(|x| w.on_desk(*x)).collect();
                placed.sort_unstable();
                want.sort_unstable();
                assert_eq!(placed, want, "each window is somewhere, once");
                assert_eq!(w.wins.len(), open.values().map(Vec::len).sum::<usize>());
                for (id, x) in &w.wins {
                    let homes: Vec<(&str, Kind)> = w.wss.iter().flat_map(|s| {
                        let tiles = s.tree.windows().into_iter().filter(|x| x == id).map(|_| (s.name.as_str(), Kind::Tile));
                        tiles.chain(s.floats.iter().filter(|x| *x == id).map(|_| (s.name.as_str(), Kind::Float))).collect::<Vec<_>>()
                    }).collect();
                    assert_eq!(homes, [(x.ws.as_str(), x.kind)]);
                }
                w.wss.iter().for_each(|s| s.tree.check());
                for s in p.shown.iter().filter(|s| !s.float) {
                    let area = w.cfg.area(w.mon(s.mon));
                    assert!(s.rect.w >= 1.0 && s.rect.h >= 1.0 && area.union(&s.rect).near(&area, 0.51), "{s:?} outside {area:?}");
                }
                for (id, r) in &p.parked {
                    let seen: f64 = w.mons.iter().map(|m| m.frame.overlap(r)).sum();
                    assert!(seen <= 1.0, "{id} parked in sight: {r:?}");
                }
                assert!(w.mons.iter().all(|m| w.ws(w.active_on(m.id)).is_some_and(|s| s.mon == m.id)));
                assert!(w.visible(w.focused_ws()));
                assert!(w.focused().is_none_or(|f| w.on_desk(f) && w.wins[&f].ws == w.focus_ws));
            }
        }
    }
}
