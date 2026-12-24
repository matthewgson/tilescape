//! Stand in for AeroSpace's server (`tilescape daemon --answer-aerospace`), so that its `aerospace`
//! command, and status bars and scripts built on it, talk to Tilescape without being changed.
//!
//! The protocol: each side sends a version number, then messages of a length and that much JSON.
//! All numbers are 4 bytes, little endian. After `subscribe` only events are sent, as they happen.

use crate::app::{Event, post};
use crate::events::{self, Subscriber};
use crate::ipc;
use std::io::{Error, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::time::Duration;

const VERSION: u32 = 1;
/// For the rest of a message that has begun, and for a client to take one. Between messages a
/// client may be silent for as long as it likes.
const PATIENCE: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 5000 });

/// Where AeroSpace's clients look; in the sandbox, next to Tilescape's own socket.
fn path() -> PathBuf {
    match std::env::var_os("TILESCAPE_DIR") {
        Some(d) => PathBuf::from(d).join("aerospace.sock"),
        None => format!("/tmp/bobko.aerospace-{}.sock", std::env::var("USER").unwrap_or_default()).into(),
    }
}

/// Start answering. Leaves a socket that a running AeroSpace listens on alone.
pub fn serve() -> std::io::Result<()> {
    let p = path();
    if UnixStream::connect(&p).is_ok() {
        return Err(Error::other("AeroSpace is answering it"));
    }
    let _ = std::fs::remove_file(&p); // Nobody listens on it any more.
    let l = UnixListener::bind(&p)?;
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600))?;
    let each = |s: UnixStream| {
        let _ = std::thread::Builder::new().stack_size(128 << 10).spawn(move || client(s, ipc::run, |s| post(Event::Subscribe(s))));
    };
    std::thread::Builder::new().name("aerospace".into()).stack_size(64 << 10).spawn(move || l.incoming().flatten().for_each(each))?;
    Ok(())
}

/// Remove the socket made by `serve`.
pub fn stop() {
    let _ = std::fs::remove_file(path());
}

fn number(s: &mut UnixStream) -> std::io::Result<u32> {
    let mut b = [0u8; 4];
    s.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

/// The length of the next message, however long it takes to come.
fn next(s: &mut UnixStream) -> std::io::Result<u32> {
    let mut b = [0u8; 4];
    s.set_read_timeout(None)?;
    s.read_exact(&mut b[..1])?; // Fails when the client has hung up.
    s.set_read_timeout(Some(PATIENCE))?;
    s.read_exact(&mut b[1..])?;
    Ok(u32::from_le_bytes(b))
}

fn send(s: &mut UnixStream, json: &str) -> std::io::Result<()> {
    let mut m = (json.len() as u32).to_le_bytes().to_vec();
    m.extend(json.bytes());
    s.write_all(&m)
}

fn client(mut s: UnixStream, run: impl Fn(Vec<String>) -> ipc::Reply, join: impl Fn(Subscriber)) -> std::io::Result<()> {
    s.set_read_timeout(Some(PATIENCE))?;
    s.set_write_timeout(Some(PATIENCE))?;
    let theirs = number(&mut s)?;
    s.write_all(&VERSION.to_le_bytes())?;
    if theirs != VERSION {
        return Ok(());
    }
    loop {
        let len = next(&mut s)?;
        if len > 1 << 20 {
            return Ok(());
        }
        let mut b = vec![0u8; len as usize];
        s.read_exact(&mut b)?;
        let reply = match arguments(&String::from_utf8_lossy(&b)) {
            Some(args) if args.first().is_some_and(|a| a == "subscribe") => match events::subscriber(&args[1..]) {
                Ok(sub) => return stream(s, sub, join),
                Err(e) => Err(e),
            },
            Some(args) => run(args),
            None => Err("cannot read the request".into()),
        };
        send(&mut s, &answer(&reply))?;
    }
}

/// Send events until the client hangs up or stops reading them.
fn stream(mut s: UnixStream, sub: Subscriber, join: impl Fn(Subscriber)) -> std::io::Result<()> {
    let (mut to, out) = (s.try_clone()?, sub.out.clone());
    let write = move || {
        while let Some(news) = out.take() {
            if news.iter().any(|m| send(&mut to, m).is_err()) {
                break;
            }
        }
        out.close();
        let _ = to.shutdown(std::net::Shutdown::Both); // Ends the wait below.
    };
    let out = sub.out.clone();
    std::thread::Builder::new().name("events".into()).stack_size(64 << 10).spawn(write)?;
    join(sub);
    // Nothing more is expected from the client; this only notices it leaving.
    s.set_read_timeout(None)?;
    let gone = std::io::copy(&mut s, &mut std::io::sink());
    out.close();
    gone.map(drop)
}

fn answer(r: &ipc::Reply) -> String {
    let (code, out, err) = match r {
        Ok(t) => (0, t.as_str(), ""),
        Err(t) => (1, "", t.as_str()),
    };
    format!(r#"{{"exitCode":{code},"stdout":{},"stderr":{},"serverVersionAndHash":"Tilescape"}}"#, quote(out), quote(err))
}

pub fn quote(s: &str) -> String {
    let mut o = String::from('"');
    for c in s.chars() {
        match c {
            '"' | '\\' => o.extend(['\\', c]),
            c if c < ' ' => o += &format!("\\u{:04x}", c as u32),
            c => o.push(c),
        }
    }
    o + "\""
}

/// The strings of the "args" list. Other strings are read as a whole and skipped, so text inside
/// them cannot be mistaken for structure.
fn arguments(json: &str) -> Option<Vec<String>> {
    let mut it = json.chars();
    let mut key = String::new();
    let mut list: Option<Vec<String>> = None;
    while let Some(c) = it.next() {
        match c {
            '"' => {
                let s = string(&mut it)?;
                match &mut list {
                    Some(l) => l.push(s),
                    None => key = s,
                }
            }
            '[' if key == "args" => list = Some(vec![]),
            ']' if list.is_some() => return list,
            _ => {}
        }
    }
    None
}

/// The rest of a string whose opening quote has been read.
fn string(it: &mut std::str::Chars) -> Option<String> {
    let mut units: Vec<u16> = vec![];
    loop {
        let c = match it.next()? {
            '"' => return Some(String::from_utf16_lossy(&units)),
            '\\' => match it.next()? {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                'b' => '\u{8}',
                'f' => '\u{c}',
                'u' => {
                    let hex: String = it.take(4).collect();
                    units.push(u16::from_str_radix(&hex, 16).ok()?);
                    continue;
                }
                c => c,
            },
            c => c,
        };
        units.extend_from_slice(c.encode_utf16(&mut [0; 2]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_requests() {
        let r = r#"{"stdin":"\"args\":[\"no\"]","args":["list-windows","--format","%{window-id} \/ \"\u00e9\ud83d\ude00"],"windowId":null}"#;
        assert_eq!(arguments(r).unwrap(), ["list-windows", "--format", "%{window-id} / \"é😀"]);
        assert_eq!(arguments(r#"{"args":[],"stdin":""}"#).unwrap(), Vec::<String>::new());
        assert!(arguments("{").is_none() && arguments(r#"{"args":["a"#).is_none());
    }

    #[test]
    fn a_conversation() {
        let (mut ours, theirs) = UnixStream::pair().unwrap();
        let t = std::thread::spawn(move || client(theirs, |args| Ok(args.join("+")), |_| panic!("did not subscribe")));
        greet(&mut ours);
        for words in ["focus left", "list-workspaces --all"] {
            ask(&mut ours, words);
            assert_eq!(hear(&mut ours), answer(&Ok(words.replace(' ', "+"))));
        }
        drop(ours);
        assert!(t.join().unwrap().is_err(), "ends when the client hangs up");
    }

    fn greet(s: &mut UnixStream) {
        s.write_all(&VERSION.to_le_bytes()).unwrap();
        assert_eq!(number(s).unwrap(), VERSION);
    }
    fn ask(s: &mut UnixStream, words: &str) {
        send(s, &format!(r#"{{"args":["{}"],"stdin":""}}"#, words.replace(' ', "\",\""))).unwrap();
    }
    fn hear(s: &mut UnixStream) -> String {
        let mut b = vec![0; number(s).unwrap() as usize];
        s.read_exact(&mut b).unwrap();
        String::from_utf8(b).unwrap()
    }

    #[test]
    fn a_silent_client_keeps_its_connection_but_half_a_message_does_not() {
        let (mut ours, theirs) = UnixStream::pair().unwrap();
        let t = std::thread::spawn(move || client(theirs, |_| Ok("yes".into()), |_| {}));
        greet(&mut ours);
        std::thread::sleep(PATIENCE * 2);
        ask(&mut ours, "focus left");
        assert_eq!(hear(&mut ours), answer(&Ok("yes".into())));
        ours.write_all(&[9, 0]).unwrap();
        let began = std::time::Instant::now();
        assert!(t.join().unwrap().is_err() && began.elapsed() >= PATIENCE);
    }

    #[test]
    fn a_subscription() {
        let (mut ours, theirs) = UnixStream::pair().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let t = std::thread::spawn(move || client(theirs, |_| unreachable!(), |s| tx.send(s).unwrap()));
        greet(&mut ours);
        ask(&mut ours, "subscribe nonsense");
        assert!(hear(&mut ours).starts_with(r#"{"exitCode":1,"#));
        ask(&mut ours, "subscribe workspaces-changed");
        let mut feed = events::Feed::default();
        let sub = rx.recv().unwrap();
        let out = sub.out.clone();
        feed.add(sub);
        let w = events::tests::world();
        assert!(feed.tell(&w));
        assert!(hear(&mut ours).starts_with(r#"{"_event":"workspaces-changed","#), "no reply before the first event");
        drop(ours);
        t.join().unwrap().unwrap();
        assert!(out.take().is_none() && !feed.tell(&w), "forgotten once it has hung up");
    }

    #[test]
    fn writes_answers() {
        assert_eq!(answer(&Ok("a\"b\n1".into())), r#"{"exitCode":0,"stdout":"a\"b\u000a1","stderr":"","serverVersionAndHash":"Tilescape"}"#);
        assert!(answer(&Err("no".into())).starts_with(r#"{"exitCode":1,"stdout":"","stderr":"no""#));
    }
}
