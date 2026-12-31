//! Commands, spelled the way AeroSpace spells them, from key bindings and from the `tilescape` CLI.

use crate::geom::{Axis, Dir};
use crate::tree::{Amount, Dimension, Layout, Wid};

#[derive(Clone, Debug, PartialEq)]
pub enum MonRef {
    Dir(Dir),
    Next,
    Prev,
    Name(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum WsRef {
    Name(String),
    /// Whether to go on at the other end.
    Next(bool),
    Prev(bool),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Word {
    Floating,
    Tiling,
    Set(Option<Layout>, Option<Axis>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Focus(Dir),
    FocusWindow(Wid),
    FocusCycle(bool),
    FocusBack,
    FocusMonitor(MonRef, bool),
    Move(Dir),
    Join(Dir),
    Resize(Dimension, Amount),
    Workspace { to: WsRef, back: bool },
    WorkspaceBack,
    ToWorkspace { to: WsRef, window: Option<Wid>, follow: bool },
    /// Where a process opens its windows; None: where the user is, like everyone else.
    OpenOn { pid: i32, ws: Option<String> },
    ToMonitor { to: MonRef, wrap: bool, follow: bool },
    WorkspaceToMonitor { to: MonRef, wrap: bool },
    Layout(Vec<Word>),
    Flatten,
    Balance,
    Fullscreen(Option<bool>),
    NativeFullscreen(Option<bool>),
    Minimize,
    /// The focused window or another one.
    Close(Option<Wid>),
    CloseOthers,
    Mode(String),
    Reload,
    Exec(String),
    /// Center the pointer on the focused monitor (or window); lazily = only if it is elsewhere.
    MoveMouse { window: bool, lazy: bool },
    Enable(Option<bool>),
    Quit,
}

impl Command {
    /// Worth repeating while the key is held.
    pub fn repeats(&self) -> bool {
        matches!(self, Command::Resize(..))
    }

    /// Whether the user expects the keyboard to be in a tiled window afterward.
    pub fn moves_focus(&self) -> bool {
        use Command::*;
        !matches!(self, Mode(_) | Reload | Exec(_) | MoveMouse { .. } | Enable(_) | Quit | OpenOn { .. } | ToWorkspace { window: Some(_), .. } | Close(Some(_)))
    }
}

/// Split like a shell: spaces separate, quotes group.
fn words(s: &str) -> Vec<String> {
    let (mut out, mut cur, mut quote, mut open) = (vec![], String::new(), None, false);
    for c in s.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => cur.push(c),
            None if c == '\'' || c == '"' => (quote, open) = (Some(c), true),
            None if c.is_whitespace() => {
                if open || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                open = false;
            }
            None => cur.push(c),
        }
    }
    if open || !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub fn parse(text: &str) -> Result<Command, String> {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix("exec-and-forget") {
        return Ok(Command::Exec(rest.trim().to_string()));
    }
    parse_args(&words(text))
}

pub fn parse_args(args: &[String]) -> Result<Command, String> {
    let (name, rest) = args.split_first().ok_or("empty command")?;
    let (mut flags, mut pos) = (vec![], vec![]);
    let (mut window, mut pid) = (None, None);
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--window-id" => {
                let id = it.next().and_then(|v| v.parse().ok()).ok_or("--window-id needs a number")?;
                window = Some(id);
            }
            "--pid" => pid = Some(it.next().and_then(|v| v.parse().ok()).ok_or("--pid needs a number")?),
            // Accepted for AeroSpace configs; Tilescape always behaves as their defaults do.
            "--boundaries" | "--boundaries-action" => drop(it.next()),
            f if f.starts_with("--") => flags.push(f),
            p => pos.push(p),
        }
    }
    let has = |f: &str| flags.contains(&f);
    let first = pos.first().copied();
    let dir = || first.and_then(Dir::parse).ok_or_else(|| format!("{name}: expected left, down, up or right"));
    let onoff = || match first {
        None | Some("toggle") => Ok(None),
        Some("on") => Ok(Some(true)),
        Some("off") => Ok(Some(false)),
        Some(x) => Err(format!("{name}: expected on, off or toggle, not '{x}'")),
    };
    let wrap = has("--wrap-around");
    let ws = || match first {
        None => Err(format!("{name}: which workspace?")),
        Some("next") => Ok(WsRef::Next(wrap)),
        Some("prev") => Ok(WsRef::Prev(wrap)),
        Some(n) => Ok(WsRef::Name(n.into())),
    };
    let mon = || match first {
        None => Err(format!("{name}: which monitor?")),
        Some("next") => Ok(MonRef::Next),
        Some("prev") => Ok(MonRef::Prev),
        Some(n) => Ok(Dir::parse(n).map_or_else(|| MonRef::Name(n.into()), MonRef::Dir)),
    };
    let follow = has("--focus-follows-window");
    if window.is_some() && !matches!(name.as_str(), "focus" | "move-node-to-workspace" | "close") {
        return Err(format!("{name}: only works on the focused window, without --window-id")); // Not on the wrong one.
    }
    Ok(match name.as_str() {
        "focus" => match (window, first) {
            (Some(id), _) => Command::FocusWindow(id),
            (_, Some("dfs-next")) => Command::FocusCycle(true),
            (_, Some("dfs-prev")) => Command::FocusCycle(false),
            _ => Command::Focus(dir()?),
        },
        "focus-back-and-forth" => Command::FocusBack,
        "focus-monitor" => Command::FocusMonitor(mon()?, wrap),
        "move" => Command::Move(dir()?),
        "join-with" => Command::Join(dir()?),
        "resize" => {
            let dim = match first {
                Some("smart") => Dimension::Smart,
                Some("smart-opposite") => Dimension::SmartOpposite,
                Some("width") => Dimension::Width,
                Some("height") => Dimension::Height,
                _ => return Err("resize: expected smart, smart-opposite, width or height".into()),
            };
            let by = pos.get(1).ok_or("resize: by how much?")?;
            let n: f64 = by.trim_start_matches('+').parse().map_err(|_| format!("resize: '{by}' is not a number"))?;
            Command::Resize(dim, if by.starts_with(['+', '-']) { Amount::By(n) } else { Amount::To(n) })
        }
        "workspace" => Command::Workspace { to: ws()?, back: has("--auto-back-and-forth") },
        "workspace-back-and-forth" => Command::WorkspaceBack,
        "move-node-to-workspace" => Command::ToWorkspace { to: ws()?, window, follow },
        "open-windows-on" => {
            let ws = first.ok_or("open-windows-on: which workspace? ('current' for the one in use)")?;
            Command::OpenOn { pid: pid.ok_or("open-windows-on: which process? (--pid)")?, ws: (ws != "current").then(|| ws.into()) }
        }
        "move-node-to-monitor" => Command::ToMonitor { to: mon()?, wrap, follow },
        "move-workspace-to-monitor" => Command::WorkspaceToMonitor { to: mon()?, wrap },
        "layout" => {
            if pos.is_empty() {
                return Err("layout: which one?".into());
            }
            let word = |w: &&str| {
                Ok(match *w {
                    "floating" => Word::Floating,
                    "tiling" => Word::Tiling,
                    "tiles" => Word::Set(Some(Layout::Tiles), None),
                    "accordion" => Word::Set(Some(Layout::Accordion), None),
                    "horizontal" => Word::Set(None, Some(Axis::H)),
                    "vertical" => Word::Set(None, Some(Axis::V)),
                    "h_tiles" => Word::Set(Some(Layout::Tiles), Some(Axis::H)),
                    "v_tiles" => Word::Set(Some(Layout::Tiles), Some(Axis::V)),
                    "h_accordion" => Word::Set(Some(Layout::Accordion), Some(Axis::H)),
                    "v_accordion" => Word::Set(Some(Layout::Accordion), Some(Axis::V)),
                    x => return Err(format!("layout: unknown layout '{x}'")),
                })
            };
            Command::Layout(pos.iter().map(word).collect::<Result<_, String>>()?)
        }
        "flatten-workspace-tree" => Command::Flatten,
        "balance-sizes" => Command::Balance,
        "fullscreen" => Command::Fullscreen(onoff()?),
        "macos-native-fullscreen" => Command::NativeFullscreen(onoff()?),
        "macos-native-minimize" => Command::Minimize,
        "close" => Command::Close(window),
        "close-all-windows-but-current" => Command::CloseOthers,
        "mode" => Command::Mode(first.ok_or("mode: which one?")?.into()),
        "reload-config" => Command::Reload,
        "exec-and-forget" => Command::Exec(rest.join(" ")),
        "move-mouse" => match first {
            Some(t) if ["monitor-lazy-center", "monitor-force-center", "window-lazy-center", "window-force-center"].contains(&t) => {
                Command::MoveMouse { window: t.starts_with("window"), lazy: t.contains("lazy") }
            }
            _ => return Err("move-mouse: expected monitor-lazy-center, window-lazy-center or their -force- forms".into()),
        },
        "enable" => Command::Enable(onoff()?),
        "quit" => Command::Quit,
        x => return Err(format!("unknown command '{x}'")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_commands_from_the_users_config() {
        use Command::*;
        assert_eq!(parse("focus left"), Ok(Focus(Dir::Left)));
        assert_eq!(parse("resize smart -50"), Ok(Resize(Dimension::Smart, Amount::By(-50.0))));
        assert_eq!(parse("resize width 400"), Ok(Resize(Dimension::Width, Amount::To(400.0))));
        assert_eq!(
            parse("move-node-to-monitor --focus-follows-window left"),
            Ok(ToMonitor { to: MonRef::Dir(Dir::Left), wrap: false, follow: true })
        );
        assert_eq!(parse("move-workspace-to-monitor --wrap-around next"), Ok(WorkspaceToMonitor { to: MonRef::Next, wrap: true }));
        assert_eq!(
            parse("move-node-to-workspace --window-id 45 Q"),
            Ok(ToWorkspace { to: WsRef::Name("Q".into()), window: Some(45), follow: false })
        );
        assert_eq!(parse("open-windows-on R --pid 7"), Ok(OpenOn { pid: 7, ws: Some("R".into()) }));
        assert_eq!(parse("open-windows-on --pid 7 current"), Ok(OpenOn { pid: 7, ws: None }));
        assert!(parse("open-windows-on R").is_err() && parse("open-windows-on --pid 7").is_err());
        assert_eq!(parse("exec-and-forget echo 'a  b' | cat"), Ok(Exec("echo 'a  b' | cat".into())));
        assert!(matches!(parse("layout tiles horizontal vertical"), Ok(Layout(w)) if w.len() == 3));
    }

    #[test]
    fn explains_mistakes() {
        assert_eq!(parse("fucus left"), Err("unknown command 'fucus'".into()));
        assert!(parse("focus sideways").unwrap_err().contains("left, down, up or right"));
        assert!(parse("resize smart lots").is_err());
        assert!(parse("move --window-id 7 left").unwrap_err().contains("focused window"));
    }
}
