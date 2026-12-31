//! `subscribe`: tells status bars what changed the moment it does, so that they never have to ask.

use crate::aerospace::quote;
use crate::world::World;
use std::sync::{Arc, Condvar, Mutex};

const KINDS: usize = 5;
/// AeroSpace's names, then one of Tilescape's own that carries everything a bar shows.
const NAMES: [&str; KINDS] = ["focused-workspace-changed", "focus-changed", "focused-monitor-changed", "mode-changed", "workspaces-changed"];

/// What a subscriber has not been sent yet: only the newest of each kind. One that reads slowly
/// misses steps in between, never the outcome, and nobody waits for it.
#[derive(Default)]
struct Waiting {
    news: [Option<String>; KINDS],
    closed: bool,
}

#[derive(Clone, Default)]
pub struct Outbox(Arc<(Mutex<Waiting>, Condvar)>);

impl Outbox {
    fn change(&self, f: impl FnOnce(&mut Waiting)) {
        f(&mut self.0.0.lock().expect("not poisoned"));
        self.0.1.notify_one();
    }
    pub fn close(&self) {
        self.change(|w| w.closed = true);
    }
    fn closed(&self) -> bool {
        self.0.0.lock().expect("not poisoned").closed
    }
    /// Wait for news. `None` once closed.
    pub fn take(&self) -> Option<Vec<String>> {
        let guard = self.0.0.lock().expect("not poisoned");
        let mut w = self.0.1.wait_while(guard, |w| !w.closed && w.news.iter().all(Option::is_none)).expect("not poisoned");
        (!w.closed).then(|| w.news.iter_mut().filter_map(Option::take).collect())
    }
}

pub struct Subscriber {
    wants: [bool; KINDS],
    /// Whether it wants to hear how things are now.
    initial: bool,
    fresh: bool,
    pub out: Outbox,
}

/// Read the arguments of `subscribe`.
pub fn subscriber(args: &[String]) -> Result<Subscriber, String> {
    let mut s = Subscriber { wants: [false; KINDS], initial: true, fresh: true, out: Outbox::default() };
    for a in args {
        match a.as_str() {
            "--all" => s.wants = [true; KINDS],
            "--no-send-initial" => s.initial = false,
            a => match NAMES.iter().position(|n| *n == a) {
                Some(i) => s.wants[i] = true,
                None => return Err(format!("subscribe: unknown event '{a}' (there are {})", NAMES.join(", "))),
            },
        }
    }
    if s.wants == [false; KINDS] {
        return Err("subscribe: name an event, or use --all".into());
    }
    Ok(s)
}

#[derive(Default)]
pub struct Feed {
    list: Vec<Subscriber>,
    last: [String; KINDS],
}

impl Feed {
    pub fn add(&mut self, s: Subscriber) {
        self.list.push(s);
    }

    /// Pass on what is different from the last time. Returns whether anybody was told anything.
    pub fn tell(&mut self, w: &World) -> bool {
        self.list.retain(|s| !s.out.closed());
        if self.list.is_empty() {
            return false;
        }
        let now = messages(w);
        let mut told = false;
        for s in &mut self.list {
            let fresh = std::mem::take(&mut s.fresh);
            for (i, m) in now.iter().enumerate() {
                if s.wants[i] && if fresh { s.initial } else { *m != self.last[i] } {
                    s.out.change(|w| w.news[i] = Some(m.clone()));
                    told = true;
                }
            }
        }
        self.last = now;
        told
    }
}

/// How things are, in the words of each kind of event.
fn messages(w: &World) -> [String; KINDS] {
    let (ws, mode) = (quote(w.focused_ws()), quote(&w.mode));
    let before = if w.previous_ws().is_empty() { ws.clone() } else { quote(w.previous_ws()) };
    let window = w.focused().map_or("null".into(), |f| f.to_string());
    let monitor = w.mons.iter().position(|m| m.id == w.focused_monitor()).map_or(0, |i| i + 1);
    let each = |x: &crate::world::Ws| {
        format!(r#"{{"workspace":{},"monitor":{},"visible":{},"occupied":{}}}"#, quote(&x.name), x.mon, w.visible(&x.name), w.occupied(x))
    };
    let all = w.wss.iter().map(each).collect::<Vec<_>>().join(",");
    [
        format!(r#"{{"_event":"focused-workspace-changed","prevWorkspace":{before},"workspace":{ws}}}"#),
        format!(r#"{{"_event":"focus-changed","windowId":{window},"workspace":{ws}}}"#),
        format!(r#"{{"_event":"focused-monitor-changed","monitorId":{monitor},"workspace":{ws}}}"#),
        format!(r#"{{"_event":"mode-changed","mode":{mode}}}"#),
        format!(r#"{{"_event":"workspaces-changed","mode":{mode},"focused":{ws},"workspaces":[{all}]}}"#),
    ]
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::geom::Rect;
    use crate::world::{Kind, Monitor, Report};

    pub fn world() -> World {
        let f = Rect::new(0.0, 0.0, 1000.0, 800.0);
        let m = Monitor { id: 3, number: 1, key: "k".into(), name: "Screen".into(), builtin: true, main: true, frame: f, visible: f };
        let mut w = World::new(crate::config::parse("persistent-workspaces = ['1', '2']\n[mode.main.binding]\n[mode.service.binding]").unwrap(), vec![m]);
        w.apps.insert(7, crate::world::App { name: "App".into(), bundle: "a.b".into(), hidden: false });
        let r = Report { id: 10, title: "t".into(), kind: Kind::Tile, frame: f, minimized: false, native_full: false };
        w.sync_app(7, &[r], std::time::Instant::now());
        w
    }
    fn run(w: &mut World, c: &str) {
        w.run(&crate::command::parse(c).unwrap()).unwrap();
    }
    fn join(f: &mut Feed, args: &str) -> Outbox {
        let s = subscriber(&args.split(' ').map(String::from).collect::<Vec<_>>()).unwrap();
        let out = s.out.clone();
        f.add(s);
        out
    }
    fn pending(o: &Outbox) -> Vec<String> {
        o.0.0.lock().unwrap().news.iter_mut().filter_map(Option::take).collect()
    }

    #[test]
    fn tells_what_changed_and_only_that() {
        let (mut w, mut f) = (world(), Feed::default());
        assert!(!f.tell(&w), "nobody listens");
        let (bar, script) = (join(&mut f, "workspaces-changed"), join(&mut f, "--no-send-initial focused-workspace-changed focus-changed mode-changed"));
        assert!(f.tell(&w));
        let one = r#"{"_event":"workspaces-changed","mode":"main","focused":"1","workspaces":[{"workspace":"1","monitor":3,"visible":true,"occupied":true},{"workspace":"2","monitor":3,"visible":false,"occupied":false}]}"#;
        assert_eq!(pending(&bar), [one]);
        assert!(pending(&script).is_empty());
        assert!(!f.tell(&w), "nothing changed");

        run(&mut w, "workspace 2");
        assert!(f.tell(&w));
        assert_eq!(pending(&script), [r#"{"_event":"focused-workspace-changed","prevWorkspace":"1","workspace":"2"}"#, r#"{"_event":"focus-changed","windowId":null,"workspace":"2"}"#]);
        // Slow: the bar has not read that when the next change comes, and gets the newest only.
        run(&mut w, "mode service");
        f.tell(&w);
        let got = pending(&bar);
        assert!(got.len() == 1 && got[0].contains(r#""mode":"service","focused":"2""#), "{got:?}");
        assert_eq!(pending(&script), [r#"{"_event":"mode-changed","mode":"service"}"#]);

        // A window closes on a workspace out of sight.
        w.sync_app(7, &[], std::time::Instant::now());
        f.tell(&w);
        assert!(!pending(&bar)[0].contains(r#""occupied":true"#));
        bar.close();
        script.close();
        assert!(bar.take().is_none() && !f.tell(&w) && f.list.is_empty());
    }

    #[test]
    fn refuses_what_it_does_not_know() {
        let bad = |a: &[&str]| subscriber(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>()).err().unwrap();
        assert!(bad(&["focus-changed", "nonsense"]).contains("'nonsense'"));
        assert!(bad(&["--no-send-initial"]).contains("name an event"));
    }
}
