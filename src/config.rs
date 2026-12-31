//! Settings: AeroSpace's config format plus `[tilescape]`, `[animations]` and `[border]`.

use crate::command::{self, Command, WsRef};
use crate::geom::{Axis, Dir, Point, Rect};
use crate::motion::{Curve, Entry, Motion, Switch, Turn, Way};
use crate::toml::{self, Table, Value};
use crate::tree::{Insert, Layout};
use crate::world::{App, Monitor};
use std::path::PathBuf;

pub const DEFAULT: &str = include_str!("../config/tilescape.toml");

#[derive(Clone, Debug, PartialEq)]
pub struct Binding {
    pub mods: u32,
    pub key: u32,
    pub text: String,
    pub run: Vec<Command>,
}

impl Binding {
    /// The modifiers and the key as one number.
    pub fn keys(&self) -> u32 {
        self.mods | self.key
    }
}

/// A number that may differ per monitor: the first matching pattern wins.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PerMonitor {
    rules: Vec<(String, f64)>,
    default: f64,
}

impl PerMonitor {
    pub fn on(&self, m: &Monitor) -> f64 {
        self.rules.iter().find(|(p, _)| m.matches(p)).map_or(self.default, |r| r.1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Style {
    Auto,
    Snapshot,
    Live,
    Off,
}

/// Red, green, blue, alpha from 0 to 1.
pub type Color = [f64; 4];

#[derive(Clone, Debug)]
pub struct Rule {
    pub app_id: Option<String>,
    pub app_name: Option<String>,
    pub title: Option<String>,
    pub workspace: Option<String>,
    /// Only for windows that Tilescape finds when it starts, or only for later ones.
    pub startup: Option<bool>,
    /// Look at the rules below, too.
    pub further: bool,
    pub run: Vec<Command>,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub after_startup: Vec<Command>,
    pub on_workspace_change: Vec<String>,
    pub on_mode_changed: Vec<Command>,
    pub on_focus_changed: Vec<Command>,
    pub on_monitor_changed: Vec<Command>,
    pub persistent: Vec<String>,
    pub assign: Vec<(String, Vec<String>)>,
    pub accordion: f64,
    pub root_layout: Layout,
    /// `None` = by monitor shape.
    pub root_axis: Option<Axis>,
    pub inner: (PerMonitor, PerMonitor),
    /// Left, top, right, bottom.
    pub outer: [PerMonitor; 4],
    pub modes: Vec<(String, Vec<Binding>)>,
    /// Keys that `[key-mapping]` gives another name than on a US keyboard.
    names: Vec<(String, u32)>,
    pub rules: Vec<Rule>,
    pub insert: Insert,
    pub style: Style,
    pub windows: Motion,
    pub open: (Motion, Entry),
    pub close: (Motion, Entry),
    /// Opacity of windows that open or close.
    pub fade: Motion,
    pub workspaces: (Motion, Switch),
    pub border_fade: Motion,
    pub angle: (Motion, Turn),
    pub border: f64,
    pub active: [Color; 2],
    pub inactive: Option<Color>,
    /// How dark windows without the focus get, from 0 to 1.
    pub dim: f64,
    /// Settings that were not understood.
    pub warnings: Vec<String>,
}

impl Config {
    /// The part of a monitor where windows go.
    pub fn area(&self, m: &Monitor) -> Rect {
        let [l, t, r, b] = [0, 1, 2, 3].map(|i| self.outer[i].on(m));
        let v = m.visible;
        Rect::new(v.x + l, v.y + t, (v.w - l - r).max(1.0), (v.h - t - b).max(1.0))
    }
    /// What to do with a new window. The first rule that fits decides, unless it says to go on.
    pub fn rules_for(&self, app: &App, title: &str, ws: &str, starting: bool) -> Vec<Command> {
        let has = |s: &str, part: &Option<String>| part.as_ref().is_none_or(|p| s.to_lowercase().contains(&p.to_lowercase()));
        let mut run = vec![];
        for r in &self.rules {
            let fits = r.app_id.as_ref().is_none_or(|i| *i == app.bundle) && has(&app.name, &r.app_name) && has(title, &r.title);
            if fits && r.workspace.as_ref().is_none_or(|w| w == ws) && r.startup.is_none_or(|s| s == starting) {
                run.extend(r.run.iter().cloned());
                if !r.further {
                    break;
                }
            }
        }
        run
    }
    pub fn bindings(&self, mode: &str) -> &[Binding] {
        self.modes.iter().find(|m| m.0 == mode).map_or(&[], |m| &m.1)
    }

    /// What these keys do. A press can wait while the mode changes, so it must not mean a place in some list.
    pub fn bound(&self, mode: &str, keys: u32) -> Option<&Binding> {
        self.bindings(mode).iter().find(|b| b.keys() == keys)
    }

    /// Where the key of a workspace is: the one that switches to it, else the one it is named after.
    pub fn key_of(&self, ws: &str) -> Option<Point> {
        let goes = |c: &Command| matches!(c, Command::Workspace { to: WsRef::Name(n), .. } if n == ws);
        let bound = self.bindings("main").iter().chain(self.modes.iter().flat_map(|m| &m.1)).find(|b| b.run.iter().any(goes)).map(|b| b.key);
        key_place(bound.or_else(|| Some(hotkey(&ws.to_lowercase(), &self.names).ok()?.1))?)
    }
}

/// The settings file: `$TILESCAPE_CONFIG`, else Tilescape's own, else AeroSpace's.
pub fn path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("TILESCAPE_CONFIG") {
        return Some(p.into());
    }
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let all = [".config/tilescape/tilescape.toml", ".aerospace.toml", ".config/aerospace/aerospace.toml"];
    all.iter().map(|p| home.join(p)).find(|p| p.is_file())
}

pub fn load() -> Result<Config, String> {
    let Some(p) = path() else { return parse(DEFAULT) };
    let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    parse(&text).map_err(|e| format!("{}: {e}", p.display()))
}

pub fn parse(text: &str) -> Result<Config, String> {
    let user = toml::parse(text)?;
    let base = toml::parse(DEFAULT).expect("the built-in config is valid");
    let mut r = Reader { user: &user, base: &base, warnings: vec![] };
    r.read()
}

struct Reader<'a> {
    user: &'a Table,
    base: &'a Table,
    warnings: Vec<String>,
}

fn dig<'a>(t: &'a Table, path: &[&str]) -> Option<&'a Value> {
    let (last, parents) = path.split_last()?;
    parents.iter().try_fold(t, |t, k| t.get(k)?.table())?.get(last)
}

impl<'a> Reader<'a> {
    /// The user's value if it reads well, otherwise the default's (with a warning if it was set).
    fn get<T>(&mut self, path: &[&str], read: impl Fn(&Value) -> Option<T>) -> Option<T> {
        if let Some(v) = dig(self.user, path) {
            if let Some(x) = read(v) {
                return Some(x);
            }
            self.warnings.push(format!("{}: value not understood", path.join(".")));
        }
        dig(self.base, path).and_then(read)
    }

    fn commands(&mut self, what: &str, v: Option<&Value>) -> Vec<Command> {
        let list: Vec<&str> = match v {
            Some(Value::Str(s)) => vec![s],
            Some(Value::Arr(a)) => a.iter().filter_map(Value::str).collect(),
            _ => vec![],
        };
        let mut out = vec![];
        for s in list {
            match command::parse(s) {
                Ok(c) => out.push(c),
                Err(e) => self.warnings.push(format!("{what}: {e}")),
            }
        }
        out
    }

    fn hook(&mut self, key: &str) -> Vec<Command> {
        let v = self.user.get(key).or(self.base.get(key));
        self.commands(key, v)
    }

    /// AeroSpace's `[key-mapping]`: a preset, and names of one's own, which come first.
    fn key_names(&mut self) -> Vec<(String, u32)> {
        // The names of the same keys, row by row, on a US keyboard and on the others.
        const US: &str = "minus equal q w e r t y u i o p leftSquareBracket rightSquareBracket a s d f g h j k l semicolon quote z x c v b n m comma period slash";
        const DVORAK: &str = "leftSquareBracket rightSquareBracket quote comma period p y f g c r l slash equal a o e u i d h t n s minus semicolon q j k x b m w v z";
        const COLEMAK: &str = "minus equal q w f p g j l u y semicolon leftSquareBracket rightSquareBracket a r s t d h n e i o quote z x c v b k m comma period slash";
        let code = |us: &str| hotkey(us, &[]).ok().filter(|k| k.0 == 0).map(|k| k.1);
        let mut out = vec![];
        for (name, v) in dig(self.user, &["key-mapping", "key-notation-to-key-code"]).and_then(Value::table).map_or(&[][..], |t| &t.0) {
            match v.str().and_then(code) {
                Some(k) => out.push((name.clone(), k)),
                None => self.warnings.push(format!("key-mapping.key-notation-to-key-code.{name}: value not understood")),
            }
        }
        match dig(self.user, &["key-mapping", "preset"]).map(|v| v.str().unwrap_or_default()) {
            None | Some("qwerty") => {}
            Some(p @ ("dvorak" | "colemak")) => {
                let theirs = if p == "dvorak" { DVORAK } else { COLEMAK };
                out.extend(theirs.split(' ').zip(US.split(' ')).filter_map(|(name, us)| Some((name.to_string(), code(us)?))));
            }
            Some(_) => self.warnings.push("key-mapping.preset: value not understood".into()),
        }
        out
    }

    fn motion(&mut self, key: &str) -> Motion {
        let ms = self.get(&["animations", key, "ms"], |v| v.num().filter(|n| *n >= 0.0)).unwrap_or(200.0);
        match self.get(&["animations", key, "curve"], curve).expect("default") {
            Curve::Spring { stiffness, damping } => {
                if dig(self.user, &["animations", key, "ms"]).is_some() {
                    self.warnings.push(format!("animations.{key}.ms: a spring has no fixed length; change its stiffness"));
                }
                Motion::spring(stiffness, damping)
            }
            curve => Motion { secs: ms / 1000.0, curve },
        }
    }

    fn styled<T>(&mut self, key: &str, read: impl Fn(&str) -> Option<T>) -> (Motion, T) {
        (self.motion(key), self.get(&["animations", key, "style"], |v| read(v.str()?)).expect("default"))
    }

    fn read(&mut self) -> Result<Config, String> {
        let names = |v: &Value| Some(v.arr()?.iter().filter_map(|s| s.str().map(String::from)).collect::<Vec<_>>());
        let gap = |r: &mut Self, side: [&str; 2]| r.get(&["gaps", side[0], side[1]], per_monitor).unwrap_or_default();
        let names_of_keys = self.key_names();
        let mut modes = vec![];
        let table = |t: &'a Table| t.get("mode").and_then(Value::table);
        for (mode, v) in &table(self.user).or(table(self.base)).expect("the built-in config has modes").0 {
            let mut list: Vec<Binding> = vec![];
            for (keys, run) in dig(v.table().unwrap_or(&Table::default()), &["binding"]).and_then(Value::table).map_or(&[][..], |t| &t.0) {
                let run = self.commands(keys, Some(run));
                match hotkey(keys, &names_of_keys) {
                    Ok((mods, key)) => list.push(Binding { mods, key, text: keys.clone(), run }),
                    Err(e) => self.warnings.push(format!("{keys}: {e}")),
                }
            }
            modes.push((mode.clone(), list));
        }
        if !modes.iter().any(|m| m.0 == "main") {
            return Err("there is no [mode.main.binding]".into());
        }

        let mut rules = vec![];
        for v in self.user.get("on-window-detected").and_then(Value::arr).unwrap_or(&[]) {
            let Some(t) = v.table() else { continue };
            const KNOWN: [&str; 5] = ["app-id", "app-name-regex-substring", "window-title-regex-substring", "workspace", "during-aerospace-startup"];
            let clear = match t.get("if") {
                None => true,
                Some(Value::Table(c)) => c.0.iter().all(|(k, v)| KNOWN.contains(&k.as_str()) && if k == KNOWN[4] { v.bool().is_some() } else { v.str().is_some() }),
                Some(_) => false, // A command, in newer versions of AeroSpace.
            };
            if !clear {
                self.warnings.push("on-window-detected: 'if' not understood; the rule is left out".into()); // Not applied to every window.
                continue;
            }
            let cond = |k: &str| dig(t, &["if", k]).and_then(Value::str).map(String::from);
            rules.push(Rule {
                app_id: cond("app-id"),
                app_name: cond("app-name-regex-substring"),
                title: cond("window-title-regex-substring"),
                workspace: cond("workspace"),
                startup: dig(t, &["if", "during-aerospace-startup"]).and_then(Value::bool),
                further: t.get("check-further-callbacks").and_then(Value::bool) == Some(true),
                run: self.commands("on-window-detected", t.get("run")),
            });
        }

        let assign = self.user.get("workspace-to-monitor-force-assignment").and_then(Value::table).map_or(vec![], |t| {
            let pats = |v: &Value| match v {
                Value::Arr(a) => a.iter().filter_map(pattern).collect(),
                v => pattern(v).into_iter().collect(),
            };
            t.0.iter().map(|(ws, v)| (ws.clone(), pats(v))).collect()
        });

        let active = self
            .get(&["border", "active"], |v| match v {
                Value::Arr(a) => match a.iter().map(|c| c.str().and_then(color)).collect::<Option<Vec<_>>>()?[..] {
                    [a] => Some([a, a]),
                    [a, b] => Some([a, b]),
                    _ => None,
                },
                v => v.str().and_then(color).map(|c| [c, c]),
            })
            .expect("default");
        let style = |v: &Value| {
            Some(match v.str()? {
                "auto" => Style::Auto,
                "snapshot" => Style::Snapshot,
                "live" => Style::Live,
                "off" => Style::Off,
                _ => return None,
            })
        };
        Ok(Config {
            after_startup: self.hook("after-startup-command"),
            on_workspace_change: self.get(&["exec-on-workspace-change"], names).unwrap_or_default(),
            on_mode_changed: self.hook("on-mode-changed"),
            on_focus_changed: self.hook("on-focus-changed"),
            on_monitor_changed: self.hook("on-focused-monitor-changed"),
            persistent: self.get(&["persistent-workspaces"], names).unwrap_or_default(),
            assign,
            accordion: self.get(&["accordion-padding"], |v| v.num().filter(|n| *n >= 0.0)).unwrap_or(30.0),
            root_layout: self
                .get(&["default-root-container-layout"], |v| match v.str()? {
                    "tiles" => Some(Layout::Tiles),
                    "accordion" => Some(Layout::Accordion),
                    _ => None,
                })
                .expect("default"),
            root_axis: self
                .get(&["default-root-container-orientation"], |v| match v.str()? {
                    "horizontal" => Some(Some(Axis::H)),
                    "vertical" => Some(Some(Axis::V)),
                    "auto" => Some(None),
                    _ => None,
                })
                .expect("default"),
            inner: (gap(self, ["inner", "horizontal"]), gap(self, ["inner", "vertical"])),
            outer: ["left", "top", "right", "bottom"].map(|s| gap(self, ["outer", s])),
            modes,
            names: names_of_keys,
            rules,
            insert: self
                .get(&["tilescape", "insert"], |v| match v.str()? {
                    "even" => Some(Insert::Even),
                    "dwindle" => Some(Insert::Dwindle),
                    _ => None,
                })
                .expect("default"),
            style: self.get(&["animations", "style"], style).expect("default"),
            windows: self.motion("windows"),
            open: self.styled("open", entry),
            close: self.styled("close", entry),
            fade: self.motion("fade"),
            workspaces: self.styled("workspaces", switch),
            border_fade: self.motion("border"),
            angle: self.styled("borderangle", |s| match s {
                "off" => Some(Turn::Off),
                "once" => Some(Turn::Once),
                "loop" => Some(Turn::Loop),
                _ => None,
            }),
            border: self.get(&["border", "width"], |v| v.num().filter(|n| (0.0..=20.0).contains(n))).expect("default"),
            active,
            inactive: self.get(&["border", "inactive"], |v| if v.str()?.is_empty() { Some(None) } else { color(v.str()?).map(Some) }).expect("default"),
            dim: self.get(&["border", "dim"], |v| v.num().filter(|n| (0.0..=1.0).contains(n))).expect("default"),
            warnings: std::mem::take(&mut self.warnings),
        })
    }
}

fn pattern(v: &Value) -> Option<String> {
    v.str().map(String::from).or(v.num().map(|n| n.to_string()))
}

/// `6`, or `[{ monitor."name" = 2 }, 34]`.
fn per_monitor(v: &Value) -> Option<PerMonitor> {
    let Value::Arr(items) = v else { return v.num().map(|default| PerMonitor { rules: vec![], default }) };
    let mut out = PerMonitor::default();
    for i in items {
        match i {
            Value::Num(n) => out.default = *n,
            v => {
                for (name, n) in &v.table()?.get("monitor")?.table()?.0 {
                    out.rules.push((name.clone(), n.num()?));
                }
            }
        }
    }
    Some(out)
}

fn color(s: &str) -> Option<Color> {
    let h = s.strip_prefix('#')?;
    let v = u32::from_str_radix(h, 16).ok()?;
    let v = match h.len() {
        6 => v << 8 | 0xff,
        8 => v,
        _ => return None,
    };
    Some([24, 16, 8, 0].map(|s| f64::from(v >> s & 0xff) / 255.0))
}

fn curve(v: &Value) -> Option<Curve> {
    if let Some(t) = v.table() {
        let n = |k: &str, max: f64| t.get(k)?.num().filter(|n| (1.0..=max).contains(n));
        return Some(Curve::Spring { stiffness: n("stiffness", 10_000.0)?, damping: n("damping", 1000.0)? });
    }
    if let Some(a) = v.arr() {
        let n: Vec<f32> = a.iter().filter_map(|x| x.num().map(|n| n as f32)).collect();
        // Core Animation needs the time coordinates inside 0..1; the others may overshoot.
        return <[f32; 4]>::try_from(n).ok().filter(|c| (0.0..=1.0).contains(&c[0]) && (0.0..=1.0).contains(&c[2])).map(Curve::Bezier);
    }
    Some(Curve::Bezier(match v.str()? {
        "spring" => return Some(Curve::Spring { stiffness: 600.0, damping: 39.0 }),
        // Hyprland's names and values.
        "easy" => return Some(Curve::Spring { stiffness: 238.1191, damping: 24.21279333 }),
        "easeOutQuint" => [0.23, 1.0, 0.32, 1.0],
        "easeInOutCubic" => [0.65, 0.05, 0.36, 1.0],
        "almostLinear" => [0.5, 0.5, 0.75, 1.0],
        "quick" => [0.15, 0.0, 0.1, 1.0],
        "linear" => [0.0, 0.0, 1.0, 1.0],
        "easeOutExpo" => [0.16, 1.0, 0.3, 1.0],
        "overshot" => [0.05, 0.9, 0.1, 1.05],
        _ => return None,
    }))
}

/// `popin 87%` to `popin` and 0.87. Without a number, all of it.
fn percent(s: &str) -> Option<(&str, f64)> {
    let Some((name, n)) = s.split_once(' ') else { return Some((s, 1.0)) };
    let n: f64 = n.trim().strip_suffix('%')?.parse().ok()?;
    (1.0..=100.0).contains(&n).then_some((name, n / 100.0))
}

fn entry(s: &str) -> Option<Entry> {
    Some(match s.split_once(' ') {
        Some(("slide", side)) => Entry::Slide(Some(match side {
            "top" => Dir::Up,
            "bottom" => Dir::Down,
            side => Dir::parse(side).filter(|d| d.axis() == Axis::H)?,
        })),
        None if s == "slide" => Entry::Slide(None),
        None if s == "gnomed" => Entry::Gnome,
        _ => match percent(s)? {
            ("popin", k) => Entry::Pop(k),
            _ => return None,
        },
    })
}

fn switch(s: &str) -> Option<Switch> {
    let (name, travel) = percent(s)?;
    let (way, fade, travel) = match name {
        "slide" if travel == 1.0 => (Way::Across, false, 1.0),
        "slidevert" if travel == 1.0 => (Way::Down, false, 1.0),
        "slidekeys" if travel == 1.0 => (Way::Keys, false, 1.0),
        "slidefade" => (Way::Across, true, travel),
        "slidefadevert" => (Way::Down, true, travel),
        "slidefadekeys" => (Way::Keys, true, travel),
        "fade" => (Way::Across, true, 0.0),
        _ => return None,
    };
    Some(Switch { way, fade, travel })
}

/// Column and row of a key in the main block of the keyboard, by its code. The rows are taken to be
/// straight, not shifted as on a real keyboard: Q is right below 1, A below Q and Z below A.
fn key_place(code: u32) -> Option<Point> {
    const ROWS: [&[u32]; 4] = [
        &[50, 18, 19, 20, 21, 23, 22, 26, 28, 25, 29, 27, 24],     // backtick 1 2 3 4 5 6 7 8 9 0 - =
        &[48, 12, 13, 14, 15, 17, 16, 32, 34, 31, 35, 33, 30, 42], // tab q w e r t y u i o p [ ] \
        &[57, 0, 1, 2, 3, 5, 4, 38, 40, 37, 41, 39, 36],           // caps lock a s d f g h j k l ; ' enter
        &[56, 6, 7, 8, 9, 11, 45, 46, 43, 47, 44],                 // shift z x c v b n m , . /
    ];
    ROWS.iter().enumerate().find_map(|(y, row)| Some(Point { x: row.iter().position(|k| *k == code)? as f64, y: y as f64 }))
}

/// `alt-shift-h` to Carbon modifier flags and a virtual key code. `names` are keys that go by other names.
pub fn hotkey(text: &str, names: &[(String, u32)]) -> Result<(u32, u32), String> {
    let mut parts: Vec<&str> = text.split('-').collect();
    let key = parts.pop().unwrap_or_default();
    let mut mods = 0;
    for m in parts {
        mods |= match m {
            "cmd" => 0x100,
            "shift" => 0x200,
            "alt" => 0x800,
            "ctrl" => 0x1000,
            _ => return Err(format!("unknown modifier '{m}'")),
        };
    }
    // US (qwerty) key positions, from Carbon's Events.h.
    const KEYS: &[(&str, u32)] = &[
        ("a", 0), ("s", 1), ("d", 2), ("f", 3), ("h", 4), ("g", 5), ("z", 6), ("x", 7), ("c", 8), ("v", 9),
        ("sectionSign", 10), ("b", 11), ("q", 12), ("w", 13), ("e", 14), ("r", 15), ("y", 16), ("t", 17),
        ("1", 18), ("2", 19), ("3", 20), ("4", 21), ("6", 22), ("5", 23), ("equal", 24), ("9", 25), ("7", 26),
        ("minus", 27), ("8", 28), ("0", 29), ("rightSquareBracket", 30), ("o", 31), ("u", 32),
        ("leftSquareBracket", 33), ("i", 34), ("p", 35), ("enter", 36), ("l", 37), ("j", 38), ("quote", 39),
        ("k", 40), ("semicolon", 41), ("backslash", 42), ("comma", 43), ("slash", 44), ("n", 45), ("m", 46),
        ("period", 47), ("tab", 48), ("space", 49), ("backtick", 50), ("backspace", 51), ("esc", 53),
        ("keypadDecimalMark", 65), ("keypadMultiply", 67), ("keypadPlus", 69), ("keypadClear", 71),
        ("keypadDivide", 75), ("keypadEnter", 76), ("keypadMinus", 78), ("keypadEqual", 81),
        ("keypad0", 82), ("keypad1", 83), ("keypad2", 84), ("keypad3", 85), ("keypad4", 86), ("keypad5", 87),
        ("keypad6", 88), ("keypad7", 89), ("keypad8", 91), ("keypad9", 92),
        ("f1", 122), ("f2", 120), ("f3", 99), ("f4", 118), ("f5", 96), ("f6", 97), ("f7", 98), ("f8", 100),
        ("f9", 101), ("f10", 109), ("f11", 103), ("f12", 111), ("f13", 105), ("f14", 107), ("f15", 113),
        ("f16", 106), ("f17", 64), ("f18", 79), ("f19", 80), ("f20", 90), ("home", 115), ("pageUp", 116),
        ("forwardDelete", 117), ("end", 119), ("pageDown", 121),
        ("left", 123), ("right", 124), ("down", 125), ("up", 126),
    ];
    let own = names.iter().find(|n| n.0 == key).map(|n| n.1);
    own.or_else(|| KEYS.iter().find(|k| k.0 == key).map(|k| k.1)).map(|k| (mods, k)).ok_or_else(|| format!("unknown key '{key}'"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_config_is_clean() {
        let c = parse(DEFAULT).unwrap();
        assert_eq!(c.warnings, Vec::<String>::new());
        assert_eq!(c.bindings("main").len(), 33);
        assert_eq!(c.style, Style::Auto);
    }

    #[test]
    fn an_aerospace_config_keeps_its_keys_and_gains_the_defaults() {
        let c = parse("[gaps]\nouter.top = [{ monitor.'Built-in' = 2 }, 34]\n[mode.main.binding]\nalt-shift-h = 'move left'\n'alt-é' = 'close'").unwrap();
        assert_eq!(c.bindings("main").len(), 1);
        assert_eq!((c.bindings("main")[0].mods, c.bindings("main")[0].key), (0xa00, 4));
        assert_eq!(c.border, 2.0);
        assert_eq!(c.outer[1], PerMonitor { rules: vec![("Built-in".into(), 2.0)], default: 34.0 });
        assert!(parse("a = 1").unwrap().bindings("main").len() > 20);
    }

    #[test]
    fn a_press_keeps_its_meaning_when_the_mode_changes() {
        let c = parse(DEFAULT).unwrap();
        let run = |mode: &str, k: &str| hotkey(k, &[]).ok().and_then(|(m, k)| c.bound(mode, m | k)).map(|b| b.run.clone());
        // Both are the fourth of their list. Pressed right after alt-shift-;, the first one closed all other windows.
        assert_eq!((c.bindings("main")[3].text.as_str(), c.bindings("service")[3].text.as_str()), ("alt-j", "backspace"));
        assert_eq!(run("main", "alt-j"), Some(vec![Command::Focus(Dir::Down)]));
        assert_eq!(run("service", "alt-j"), None);
        assert_eq!(run("service", "alt-shift-j"), Some(vec![Command::Join(Dir::Down), Command::Mode("main".into())]));
    }

    #[test]
    fn keys_go_by_the_names_of_the_keyboard_layout() {
        let keys = |map: &str| {
            let c = parse(&format!("[key-mapping]\n{map}\n[mode.main.binding]\nalt-h = 'workspace S'\nalt-semicolon = 'close'\nalt-tab = 'close'\nalt-z = 'close'")).unwrap();
            (c.warnings.clone(), c.bindings("main").iter().map(|b| b.key).collect::<Vec<_>>(), c.key_of("O").map(|p| (p.x, p.y)))
        };
        // The keys that a US keyboard calls h ; tab z, then those that say so with the preset: j z tab /, and h p tab z.
        assert_eq!(keys("preset = 'qwerty'"), (vec![], vec![4, 41, 48, 6], Some((9.0, 1.0))));
        assert_eq!(keys("preset = 'dvorak'"), (vec![], vec![38, 6, 48, 44], Some((2.0, 2.0))));
        assert_eq!(keys("preset = 'colemak'"), (vec![], vec![4, 35, 48, 6], Some((10.0, 2.0))));
        assert_eq!(keys("preset = 'dvorak'\n[key-mapping.key-notation-to-key-code]\nh = 'u'").1, [32, 6, 48, 44]);
        assert_eq!(keys("preset = 'azerty'\nkey-notation-to-key-code.h = 'ü'").0.len(), 2);
        // Every key has one name.
        for p in ["dvorak", "colemak"] {
            let c = parse(&format!("key-mapping.preset = '{p}'")).unwrap();
            let (mut a, mut b): (Vec<_>, Vec<_>) = c.names.iter().cloned().unzip();
            a.sort();
            b.sort();
            a.dedup();
            b.dedup();
            assert_eq!((a.len(), b.len()), (35, 35));
        }
    }

    #[test]
    fn mistakes_become_warnings_not_failures() {
        let c = parse("accordion-padding = 'x'\n[border]\nactive = 'red'\n[mode.main.binding]\nalt-foo = 'close'\nalt-a = 'clothes'").unwrap();
        assert_eq!(c.accordion, 30.0);
        assert_eq!(c.warnings.len(), 4, "{:?}", c.warnings);
    }

    #[test]
    fn the_first_rule_that_fits_decides() {
        let rule = |cond: &str, run: &str| format!("[[on-window-detected]]\n{cond}\nrun = 'move-node-to-workspace {run}'\n");
        let text = [
            rule("if.app-id = 'a.b'\nif.during-aerospace-startup = true", "S"),
            rule("if.app-id = 'a.b'\nif.workspace = '3'\ncheck-further-callbacks = true", "T"),
            rule("if.app-name-regex-substring = 'mail'", "M"),
            rule("if = 'test %{app-bundle-id} = x'", "X"),
            rule("if.app-od = 'x'", "Y"),
            rule("", "Z"),
        ];
        let c = parse(&text.concat()).unwrap();
        assert_eq!(c.warnings.len(), 2, "{:?}", c.warnings);
        let to = |bundle: &str, name: &str, ws: &str, starting: bool| {
            let app = App { bundle: bundle.into(), name: name.into(), hidden: false };
            let go = |c: Command| if let Command::ToWorkspace { to: WsRef::Name(n), .. } = c { n } else { unreachable!() };
            c.rules_for(&app, "", ws, starting).into_iter().map(go).collect::<String>()
        };
        assert_eq!((to("a.b", "", "1", true), to("a.b", "", "1", false), to("a.b", "", "3", false)), ("S".into(), "Z".into(), "TZ".into()));
        assert_eq!((to("c", "The Mail", "1", false), to("x", "", "1", false)), ("M".into(), "Z".into()));
    }

    #[test]
    fn animations_take_hyprlands_names() {
        let c = parse("[animations]\nwindows = { curve = 'easy' }\nopen = { curve = { stiffness = 100, damping = 9 }, style = 'slide left' }\nclose = { style = 'gnomed' }\nworkspaces = { ms = 194, curve = 'almostLinear', style = 'slidefade 20%' }\nborderangle = { ms = 4000, curve = 'linear', style = 'loop' }").unwrap();
        assert_eq!(c.warnings, Vec::<String>::new());
        assert_eq!(c.windows.curve, Curve::Spring { stiffness: 238.1191, damping: 24.21279333 });
        assert_eq!((c.open.0.curve, c.open.1), (Curve::Spring { stiffness: 100.0, damping: 9.0 }, Entry::Slide(Some(Dir::Left))));
        assert_eq!((c.close.0.secs, c.close.1), (0.15, Entry::Gnome));
        assert_eq!(c.workspaces, (Motion::bezier(0.194, [0.5, 0.5, 0.75, 1.0]), Switch { way: Way::Across, fade: true, travel: 0.2 }));
        assert_eq!(c.angle.1, Turn::Loop);
        // Each of these is a mistake: no `ms` on a spring, no such style, no such side, no half a slide.
        let c = parse("[animations]\nwindows = { ms = 100 }\nopen = { style = 'popin 0%' }\nclose = { style = 'slide up' }\nworkspaces = { style = 'slide 50%' }").unwrap();
        assert_eq!(c.warnings.len(), 4, "{:?}", c.warnings);
    }

    #[test]
    fn workspaces_know_their_keys() {
        let c = parse("[mode.main.binding]\nalt-shift-w = 'move-node-to-workspace web'\nalt-c = 'workspace web'\nalt-1 = ['workspace 1', 'close']").unwrap();
        let at = |ws: &str| c.key_of(ws).map(|p| (p.x, p.y));
        assert_eq!((at("1"), at("web")), (Some((1.0, 0.0)), Some((3.0, 3.0))), "where their keys are");
        assert_eq!((at("Q"), at("0"), at("P"), at("m")), (Some((1.0, 1.0)), Some((10.0, 0.0)), Some((10.0, 1.0)), Some((7.0, 3.0))), "named after a key");
        assert_eq!((at("mail"), at("left"), at("")), (None, None, None));
        // Every row in order, against the names.
        for (y, row) in ["1234567890", "qwertyuiop", "asdfghjkl", "zxcvbnm"].iter().enumerate() {
            for (x, k) in row.chars().enumerate() {
                assert_eq!(at(&k.to_string()), Some((x as f64 + 1.0, y as f64)), "{k}");
            }
        }
        assert_eq!(c.workspaces.1, Switch { way: Way::Keys, fade: false, travel: 1.0 }, "unless the file says otherwise");
    }

    /// Run by hand against the real file: `TILESCAPE_CHECK=~/.config/tilescape/tilescape.toml cargo test real_config`.
    #[test]
    fn real_config() {
        let Some(p) = std::env::var_os("TILESCAPE_CHECK") else { return };
        let c = parse(&std::fs::read_to_string(p).unwrap()).unwrap();
        println!("{} main keys, {} service keys, warnings {:?}", c.bindings("main").len(), c.bindings("service").len(), c.warnings);
        assert!(c.warnings.is_empty());
    }
}
