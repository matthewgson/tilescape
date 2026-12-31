//! `brew services stop`, a logout and Ctrl-C end Tilescape with a signal. It must notice, or the windows of hidden
//! workspaces stay in a screen corner.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn a_signal_is_an_orderly_stop() {
    // It has its own folder, no keys and no windows, whether or not it may move any.
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("signals");
    let _ = std::fs::remove_dir_all(&dir);
    let mut c = Command::new(env!("CARGO_BIN_EXE_tilescape"));
    c.arg("daemon").env("TILESCAPE_DIR", &dir).env("TILESCAPE_HANDS_OFF", "1").env("TILESCAPE_ONLY_PIDS", "none").env("TILESCAPE_ASKED", "1");
    let mut c = c.stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    while !dir.join("tilescape.sock").exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(200));
    assert!(Command::new("/bin/kill").arg(c.id().to_string()).status().unwrap().success());
    let status = loop {
        if let Some(s) = c.try_wait().unwrap() {
            break s;
        }
        if Instant::now() > end {
            c.kill().unwrap();
            panic!("it did not stop");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(status.code(), Some(1), "{status}");
}
