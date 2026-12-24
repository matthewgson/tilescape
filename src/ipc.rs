//! The `tilescape` command line talks to the running app over a Unix socket that only the user can open.
//! Request: arguments separated by NUL, then the write side closes. Reply: exit code, then text.

use crate::app::{Event, post};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

pub type Reply = Result<String, String>;

/// Where the socket and the saved layout live.
pub fn dir() -> PathBuf {
    if let Some(d) = std::env::var_os("TILESCAPE_DIR") {
        return d.into();
    }
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Library/Application Support/Tilescape")
}

/// Start listening. Fails if another Tilescape is already running.
pub fn serve() -> Result<(), String> {
    let d = dir();
    let fail = |e: std::io::Error| format!("{}: {e}", d.display());
    std::fs::create_dir_all(&d).map_err(fail)?;
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).map_err(fail)?;
    let path = d.join("tilescape.sock");
    if UnixStream::connect(&path).is_ok() {
        return Err("Tilescape is already running".into());
    }
    let _ = std::fs::remove_file(&path); // Left over from a crash.
    let l = UnixListener::bind(&path).map_err(fail)?;
    std::thread::Builder::new()
        .name("cli".into())
        .stack_size(128 << 10)
        .spawn(move || l.incoming().flatten().for_each(|s| drop(client(s))))
        .map_err(fail)?;
    Ok(())
}

fn client(mut s: UnixStream) -> std::io::Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(1)))?;
    s.set_write_timeout(Some(Duration::from_secs(1)))?;
    let mut buf = String::new();
    (&mut s).take(64 << 10).read_to_string(&mut buf)?;
    let (code, text) = match run(buf.split('\0').map(String::from).collect()) {
        Ok(t) => (0u8, t),
        Err(t) => (1, t),
    };
    s.write_all(&[code])?;
    s.write_all(text.as_bytes())
}

/// Have the main thread carry out a command, from another thread.
pub fn run(args: Vec<String>) -> Reply {
    let (tx, rx) = mpsc::channel();
    post(Event::Cli { args, reply: tx });
    rx.recv_timeout(Duration::from_secs(5)).unwrap_or_else(|_| Err("Tilescape did not answer".into()))
}

/// Send a command to the running Tilescape and print its answer. Returns the exit code.
pub fn ask(args: &[String]) -> i32 {
    let go = || -> std::io::Result<(u8, String)> {
        let mut s = UnixStream::connect(dir().join("tilescape.sock"))?;
        s.set_read_timeout(Some(Duration::from_secs(6)))?;
        s.write_all(args.join("\0").as_bytes())?;
        s.shutdown(std::net::Shutdown::Write)?;
        let mut code = [1u8];
        s.read_exact(&mut code)?;
        let mut text = String::new();
        s.read_to_string(&mut text)?;
        Ok((code[0], text))
    };
    match go() {
        Ok((code, text)) => {
            // Not println!, which panics when the reader (`| head`) has gone.
            let line = if text.is_empty() { text } else { text + "\n" };
            let _ = if code == 0 { std::io::stdout().write_all(line.as_bytes()) } else { std::io::stderr().write_all(line.as_bytes()) };
            i32::from(code)
        }
        Err(_) => {
            eprintln!("Tilescape is not running");
            2
        }
    }
}
