//! Read-only questions (`tilescape list-...`), answered in AeroSpace's words and formats so scripts
//! written for it keep working.

use crate::geom::Axis;
use crate::tree::{Layout, Wid};
use crate::world::{Kind, World, Ws};

/// `None` if `args` is not a question.
pub fn answer(w: &World, args: &[String]) -> Option<Result<String, String>> {
    let (cmd, rest) = args.split_first().filter(|a| a.0.starts_with("list-"))?;
    let own: &[&str] = match cmd.as_str() {
        "list-workspaces" => &["--all", "--focused", "--monitor", "--visible", "--empty"],
        "list-windows" => &["--all", "--focused", "--monitor", "--workspace", "--pid", "--app-bundle-id", "--app-id"],
        "list-monitors" => &["--focused", "--mouse"],
        "list-apps" => &["--macos-native-hidden"],
        "list-modes" => &["--current"],
        "list-bindings" => &["--mode"],
        _ => return None,
    };
    let mut opt: Vec<(&str, Vec<&str>)> = vec![];
    for a in rest {
        let many = |o: &(&str, Vec<&str>)| o.1.is_empty() || matches!(o.0, "--monitor" | "--workspace");
        if a.starts_with("--") {
            // Left out silently, it would make the answer wrong.
            if !own.contains(&a.as_str()) && !["--format", "--count", "--json"].contains(&a.as_str()) {
                return Some(Err(format!("{cmd}: unknown option '{a}'")));
            }
            opt.push((a, vec![]));
        } else if let Some(o) = opt.last_mut().filter(|o| many(o)) {
            o.1.push(a);
        } else {
            return Some(Err(format!("{cmd}: unexpected '{a}'")));
        }
    }
    let has = |f: &str| opt.iter().any(|o| o.0 == f);
    let all = |f: &str| opt.iter().find(|o| o.0 == f).map(|o| &o.1[..]);
    let val = |f: &str| all(f).and_then(|v| v.first().copied());
    // `--visible`, `--visible no`: whether something is as asked, if anything was.
    let agrees = |f: &str, is: bool| !has(f) || (val(f) != Some("no")) == is;
    let pointed = || w.monitor_at(crate::ffi::pointer());
    let on_monitor = |mon: u32| {
        all("--monitor").is_none_or(|v| {
            v.iter().any(|p| match *p {
                "all" => true,
                "focused" => mon == w.focused_monitor(),
                "mouse" => mon == pointed(),
                p => w.mon(mon).matches(p),
            })
        })
    };
    let show = |lines: Vec<Vec<(&str, String)>>, default: &str| {
        if has("--count") {
            return lines.len().to_string();
        }
        let f = val("--format").unwrap_or(default);
        if has("--json") {
            return json(f, &lines);
        }
        lines.iter().map(|l| fill(f, l)).collect::<Vec<_>>().join("\n")
    };
    Some(Ok(match cmd.as_str() {
        "list-workspaces" => {
            let keep = |ws: &&Ws| {
                (!has("--focused") || ws.name == w.focused_ws())
                    && agrees("--visible", w.visible(&ws.name))
                    && agrees("--empty", !w.occupied(ws))
                    && on_monitor(ws.mon)
            };
            show(w.wss.iter().filter(keep).map(|ws| workspace(w, ws)).collect(), "%{workspace}")
        }
        "list-windows" => {
            let mut ids: Vec<Wid> = w.wins.keys().copied().collect();
            ids.sort_unstable();
            let keep = |id: &Wid| {
                let x = &w.wins[id];
                let in_ws = |v: &[&str]| {
                    v.iter().any(|n| match *n {
                        "focused" => x.ws == w.focused_ws(),
                        "visible" => w.visible(&x.ws),
                        n => x.ws == n,
                    })
                };
                let bundle = val("--app-bundle-id").or(val("--app-id"));
                let app = bundle.is_none_or(|b| w.apps.get(&x.pid).is_some_and(|a| a.bundle == b)) && val("--pid").is_none_or(|p| p == x.pid.to_string());
                (!has("--focused") || w.focused() == Some(*id)) && all("--workspace").is_none_or(in_ws) && app && w.ws(&x.ws).is_some_and(|s| on_monitor(s.mon))
            };
            let list: Vec<_> = ids.into_iter().filter(keep).map(|id| window(w, id)).collect();
            if has("--focused") && list.is_empty() {
                return Some(Err("No window is focused".into()));
            }
            show(list, "%{window-id} | %{app-name} | %{window-title}")
        }
        "list-monitors" => {
            let keep = |id: u32| agrees("--focused", id == w.focused_monitor()) && (!has("--mouse") || agrees("--mouse", id == pointed()));
            show(w.mons.iter().filter(|m| keep(m.id)).map(|m| monitor(w, m.id)).collect(), "%{monitor-id} | %{monitor-name}")
        }
        "list-modes" => {
            let list = if has("--current") { vec![&w.mode] } else { w.cfg.modes.iter().map(|m| &m.0).collect() };
            show(list.into_iter().map(|m| vec![("mode", m.clone())]).collect(), "%{mode}")
        }
        "list-apps" => {
            let mut a: Vec<_> = w.apps.iter().filter(|a| agrees("--macos-native-hidden", a.1.hidden)).collect();
            a.sort_by_key(|x| x.0);
            let of = |(pid, a): (&i32, &crate::world::App)| vec![("app-pid", pid.to_string()), ("app-bundle-id", a.bundle.clone()), ("app-name", a.name.clone())];
            show(a.into_iter().map(of).collect(), "%{app-pid} | %{app-bundle-id} | %{app-name}")
        }
        "list-bindings" => {
            let line = |b: &crate::config::Binding| format!("{:<22} {}", b.text, b.run.iter().map(|c| format!("{c:?}")).collect::<Vec<_>>().join("; "));
            w.cfg.bindings(val("--mode").unwrap_or(&w.mode)).iter().map(line).collect::<Vec<_>>().join("\n")
        }
        _ => unreachable!("told apart above"),
    }))
}

/// The pieces of a format: plain text, and the names in `%{...}`.
fn pieces(format: &str) -> Vec<(&str, Option<&str>)> {
    let mut out = vec![];
    for (i, part) in format.split("%{").enumerate() {
        match part.split_once('}').filter(|_| i > 0) {
            Some((name, text)) => out.push((text, Some(name))),
            None if i > 0 => out.extend([("%{", None), (part, None)]), // Never closed.
            None => out.push((part, None)),
        }
    }
    out
}

fn fill(format: &str, vars: &[(&str, String)]) -> String {
    let value = |name: &str| match name {
        "newline" => "\n".into(),
        "tab" => "\t".into(),
        "right-padding" => String::new(),
        n => vars.iter().find(|v| v.0 == n).map_or_else(|| format!("%{{{n}}}"), |v| v.1.clone()),
    };
    // One pass, because a window title can contain anything.
    pieces(format).into_iter().map(|(text, name)| name.map_or(String::new(), value) + text).collect()
}

/// The same answer as a list of objects with the fields that the format names.
fn json(format: &str, lines: &[Vec<(&str, String)>]) -> String {
    let value = |k: &str, v: &str| {
        let bare = k.contains("-is-") || ["window-id", "app-pid", "monitor-id", "monitor-appkit-nsscreen-screens-id"].contains(&k);
        if bare { v.to_string() } else { crate::aerospace::quote(v) }
    };
    let names: Vec<&str> = pieces(format).into_iter().filter_map(|p| p.1).collect();
    let one = |l: &Vec<(&str, String)>| {
        let fields = l.iter().filter(|v| names.contains(&v.0)).map(|(k, v)| format!("    \"{k}\" : {}", value(k, v)));
        format!("  {{\n{}\n  }}", fields.collect::<Vec<_>>().join(",\n"))
    };
    if lines.is_empty() { "[]".into() } else { format!("[\n{}\n]", lines.iter().map(one).collect::<Vec<_>>().join(",\n")) }
}

fn layout_name(l: (Layout, Axis)) -> String {
    let axis = if l.1 == Axis::H { "h" } else { "v" };
    format!("{axis}_{}", if l.0 == Layout::Tiles { "tiles" } else { "accordion" })
}

fn monitor(w: &World, id: u32) -> Vec<(&'static str, String)> {
    let i = w.mons.iter().position(|m| m.id == id).map_or(0, |i| i + 1);
    // macOS lists the main display first and then the others.
    let others = w.mons.iter().take(i).filter(|m| !m.main).count();
    let screen = if w.mon(id).main { 1 } else { others + 1 };
    vec![
        ("monitor-id", i.to_string()),
        ("monitor-name", w.mon(id).name.clone()),
        ("monitor-is-main", w.mon(id).main.to_string()),
        ("monitor-appkit-nsscreen-screens-id", screen.to_string()),
    ]
}

fn workspace(w: &World, ws: &Ws) -> Vec<(&'static str, String)> {
    let mut v = vec![
        ("workspace", ws.name.clone()),
        ("workspace-is-focused", (ws.name == w.focused_ws()).to_string()),
        ("workspace-is-visible", w.visible(&ws.name).to_string()),
        ("workspace-root-container-layout", layout_name(ws.tree.layout_at(None))),
    ];
    v.extend(monitor(w, ws.mon));
    v
}

fn window(w: &World, id: Wid) -> Vec<(&'static str, String)> {
    let x = &w.wins[&id];
    let app = w.apps.get(&x.pid).cloned().unwrap_or_default();
    let ws = w.ws(&x.ws).expect("windows have workspaces");
    let layout = if x.kind == Kind::Float { "floating".into() } else { layout_name(ws.tree.layout_at(Some(id))) };
    let mut v = vec![
        ("window-id", id.to_string()),
        ("window-title", x.title.clone()),
        ("window-is-fullscreen", x.full.to_string()),
        ("window-layout", layout.clone()),
        ("window-parent-container-layout", layout),
        ("app-name", app.name),
        ("app-bundle-id", app.bundle),
        ("app-pid", x.pid.to_string()),
    ];
    v.extend(workspace(w, ws));
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config;
    use crate::geom::Rect;
    use crate::world::{Kind, Monitor, Report};

    fn ask(w: &World, q: &str) -> String {
        let args: Vec<String> = q.split(' ').map(|s| s.replace('~', " ")).collect();
        answer(w, &args).expect("a question").unwrap_or_else(|e| format!("error: {e}"))
    }

    /// The questions that status bar scripts ask.
    #[test]
    fn answers_like_aerospace() {
        let f = Rect::new(0.0, 0.0, 1000.0, 800.0);
        let m = Monitor { id: 1, number: 1, key: "k".into(), name: "Screen".into(), builtin: true, main: true, frame: f, visible: f };
        let mut w = World::new(config::parse(config::DEFAULT).unwrap(), vec![m]);
        w.apps.insert(7, crate::world::App { name: "App".into(), bundle: "a.b".into(), hidden: false });
        let r = |id| Report { id, title: format!("t{id}"), kind: Kind::Tile, frame: f, minimized: false, native_full: false };
        w.sync_app(7, &[r(10), r(11)], std::time::Instant::now());
        w.run(&crate::command::parse("move-node-to-workspace 3").unwrap()).unwrap();
        assert_eq!(ask(&w, "list-workspaces --focused"), "1");
        assert_eq!(ask(&w, "list-workspaces --monitor all --visible"), "1");
        assert_eq!(ask(&w, "list-workspaces --monitor all --empty no"), "1\n3");
        assert_eq!(ask(&w, "list-workspaces --focused --format %{monitor-appkit-nsscreen-screens-id}"), "1");
        assert_eq!(ask(&w, "list-windows --workspace 3 --format %{window-id}"), "11");
        assert_eq!(ask(&w, "list-windows --all --count"), "2");
        assert_eq!(ask(&w, "list-windows --focused --format %{app-name}~|~%{window-title}"), "App | t10");
        assert_eq!(ask(&w, "list-modes --current"), "main");
        assert_eq!(ask(&w, "list-windows --monitor all --pid 8"), "");
        assert_eq!(ask(&w, "list-windows --monitor 1 --workspace 1 3 --pid 7 --count"), "2");
        assert_eq!(ask(&w, "list-monitors --focused no"), "");
        assert_eq!(ask(&w, "list-apps --macos-native-hidden"), "");
        assert!(ask(&w, "list-windows --all --nonsense").starts_with("error: list-windows: unknown option"));
        assert_eq!(ask(&w, "list-windows --workspace 9 --json"), "[]");
        let json = "[\n  {\n    \"window-id\" : 10,\n    \"window-is-fullscreen\" : false,\n    \"app-name\" : \"App\"\n  }\n]";
        assert_eq!(ask(&w, "list-windows --focused --json --format %{app-name}%{window-id}%{window-is-fullscreen}"), json);
        // What a window calls itself is not a format.
        w.wins.get_mut(&10).unwrap().title = "%{app-pid} 100%{".into();
        assert_eq!(ask(&w, "list-windows --focused --format %{window-title}%{tab}%{nope}~%{app-pid}%{"), "%{app-pid} 100%{\t%{nope} 7%{");
        assert!(answer(&w, &["focus".into(), "left".into()]).is_none(), "a command, not a question");
    }
}
