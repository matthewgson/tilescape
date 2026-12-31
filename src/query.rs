//! Read-only questions (`tilescape list-...`), answered in AeroSpace's words and formats so scripts
//! written for it keep working.

use crate::geom::Axis;
use crate::tree::{Layout, Wid};
use crate::world::{Kind, World, Ws};

/// `None` if `args` is not a question.
pub fn answer(w: &World, args: &[String]) -> Option<Result<String, String>> {
    let (cmd, rest) = args.split_first().filter(|a| a.0.starts_with("list-"))?;
    let mut opt: Vec<(&str, Option<&str>)> = vec![];
    for a in rest {
        if a.starts_with("--") {
            opt.push((a, None));
        } else if let Some(o) = opt.last_mut().filter(|o| o.1.is_none()) {
            o.1 = Some(a);
        } else {
            return Some(Err(format!("{cmd}: unexpected '{a}'")));
        }
    }
    let has = |f: &str| opt.iter().any(|o| o.0 == f);
    let val = |f: &str| opt.iter().find(|o| o.0 == f).and_then(|o| o.1);
    let on_monitor = |mon: u32| match val("--monitor") {
        None | Some("all") => true,
        Some("focused") => mon == w.focused_monitor(),
        Some("mouse") => mon == w.monitor_at(crate::ffi::pointer()),
        Some(p) => match p.parse::<usize>() {
            Ok(n) => w.mons.get(n.wrapping_sub(1)).is_some_and(|m| m.id == mon),
            Err(_) => w.mon(mon).matches(p),
        },
    };
    let show = |lines: Vec<Vec<(&str, String)>>, default: &str| {
        if has("--count") {
            return lines.len().to_string();
        }
        let f = val("--format").unwrap_or(default);
        lines.iter().map(|l| fill(f, l)).collect::<Vec<_>>().join("\n")
    };
    Some(Ok(match cmd.as_str() {
        "list-workspaces" => {
            let keep = |ws: &&Ws| {
                (!has("--focused") || ws.name == w.focused_ws())
                    && (!has("--visible") || (val("--visible") != Some("no")) == w.visible(&ws.name))
                    && (!has("--empty") || (val("--empty") != Some("no")) != w.occupied(ws))
                    && on_monitor(ws.mon)
            };
            show(w.wss.iter().filter(keep).map(|ws| workspace(w, ws)).collect(), "%{workspace}")
        }
        "list-windows" => {
            let mut ids: Vec<Wid> = w.wins.keys().copied().collect();
            ids.sort_unstable();
            let keep = |id: &Wid| {
                let x = &w.wins[id];
                let in_ws = match val("--workspace") {
                    None => true,
                    Some("focused") => x.ws == w.focused_ws(),
                    Some("visible") => w.visible(&x.ws),
                    Some(n) => x.ws == n,
                };
                let app = val("--app-bundle-id").is_none_or(|b| w.apps.get(&x.pid).is_some_and(|a| a.bundle == b));
                (!has("--focused") || w.focused() == Some(*id)) && in_ws && app && w.ws(&x.ws).is_some_and(|s| on_monitor(s.mon))
            };
            let list: Vec<_> = ids.into_iter().filter(keep).map(|id| window(w, id)).collect();
            if has("--focused") && list.is_empty() {
                return Some(Err("No window is focused".into()));
            }
            show(list, "%{window-id} | %{app-name} | %{window-title}")
        }
        "list-monitors" => {
            let keep = |id: u32| !has("--focused") || id == w.focused_monitor();
            show(w.mons.iter().filter(|m| keep(m.id)).map(|m| monitor(w, m.id)).collect(), "%{monitor-id} | %{monitor-name}")
        }
        "list-modes" => {
            if has("--current") { w.mode.clone() } else { w.cfg.modes.iter().map(|m| m.0.clone()).collect::<Vec<_>>().join("\n") }
        }
        "list-apps" => {
            let mut a: Vec<_> = w.apps.iter().collect();
            a.sort_by_key(|x| x.0);
            let of = |(pid, a): (&i32, &crate::world::App)| vec![("app-pid", pid.to_string()), ("app-bundle-id", a.bundle.clone()), ("app-name", a.name.clone())];
            show(a.into_iter().map(of).collect(), "%{app-pid} | %{app-bundle-id} | %{app-name}")
        }
        "list-bindings" => {
            let line = |b: &crate::config::Binding| format!("{:<22} {}", b.text, b.run.iter().map(|c| format!("{c:?}")).collect::<Vec<_>>().join("; "));
            w.cfg.bindings(val("--mode").unwrap_or(&w.mode)).iter().map(line).collect::<Vec<_>>().join("\n")
        }
        _ => return None,
    }))
}

fn fill(format: &str, vars: &[(&str, String)]) -> String {
    let mut s = format.replace("%{newline}", "\n").replace("%{tab}", "\t").replace("%{right-padding}", "");
    for (k, v) in vars {
        s = s.replace(&format!("%{{{k}}}"), v);
    }
    s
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
        assert!(answer(&w, &["focus".into(), "left".into()]).is_none(), "a command, not a question");
    }
}
