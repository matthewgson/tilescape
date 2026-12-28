//! Test windows: `cargo run --example windows -- COUNT [MIN_WIDTH] [glass|demo|widget]`. Colored, numbered,
//! on the built-in display if there is one. They never take the keyboard, and they carry no close
//! button, which makes AeroSpace treat them as popups and leave them alone. One line per window number.
//! With `glass`, every other window is translucent and blurs what is behind it. With `demo`, they
//! show made-up programs over a landscape, for recordings (scripts/demo.sh). With `busy`, the app
//! answers nobody for 150 ms after opening a window, as real ones do. With `behind`, every fourth
//! window opens behind the others. With `widget`, there is a small window on the desktop, like macOS's
//! widgets.
//! `SIGUSR1` opens one more, `SIGUSR2` closes the newest, and `SIGWINCH` puts the first on a
//! full-screen Space or takes it back. Drive Tilescape on them with scripts/sandbox.sh.
#![allow(dead_code)]

#[path = "../src/ffi.rs"]
mod ffi;
#[path = "../src/geom.rs"]
mod geom;
#[path = "demo/scene.rs"]
mod scene;

use ffi::{Id, NIL, class, msg, name};
use geom::Rect;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

static MORE: AtomicBool = AtomicBool::new(false);
static FEWER: AtomicBool = AtomicBool::new(false);
static FULL: AtomicBool = AtomicBool::new(false);
static OPENED: AtomicUsize = AtomicUsize::new(0);

fn has(word: &str) -> bool {
    std::env::args().any(|a| a == word)
}

/// The built-in display, or the main one.
fn screen() -> Rect {
    let screens = msg!(Id; class(c"NSScreen"), c"screens");
    let mut area = msg!(Rect; msg!(Id; screens, c"objectAtIndex:", usize = 0), c"frame");
    for s in 0..msg!(usize; screens, c"count") {
        let s = msg!(Id; screens, c"objectAtIndex:", usize = s);
        let id = msg!(u32; msg!(Id; msg!(Id; s, c"deviceDescription"), c"objectForKey:", Id = name!("NSScreenNumber")), c"unsignedIntValue");
        if ffi::is_builtin(id) {
            area = msg!(Rect; s, c"frame");
        }
    }
    area
}

fn open(min_width: f64) {
    let (i, area) = (OPENED.fetch_add(1, Ordering::Relaxed), screen());
    let k = i as f64;
    let r = Rect::new(area.x + 200.0 + 60.0 * k, area.y + 300.0 - 40.0 * k, 500.0, 350.0);
    let w = msg!(Id; class(c"NSWindow"), c"alloc");
    // Titled, resizable, content under the title bar.
    let w = msg!(Id; w, c"initWithContentRect:styleMask:backing:defer:", Rect = r, u64 = 1 | 8 | 1 << 15, u64 = 2, bool = false);
    msg!((); w, c"setReleasedWhenClosed:", bool = false);
    msg!((); w, c"setTitlebarAppearsTransparent:", bool = true);
    for b in 0..3u64 {
        let b = msg!(Id; w, c"standardWindowButton:", u64 = b);
        if !b.is_null() {
            msg!((); b, c"setHidden:", bool = true);
        }
    }
    msg!((); w, c"setAccessibilityCloseButton:", Id = NIL);
    msg!((); w, c"setContentMinSize:", ffi::Size = ffi::Size { w: min_width, h: 60.0 });
    msg!((); w, c"setCollectionBehavior:", u64 = 1 << 7); // Like real ones: may fill the screen, stays out of others' full screen.
    let hue = (k * 0.23 + 0.55) % 1.0;
    let color = msg!(Id; class(c"NSColor"), c"colorWithHue:saturation:brightness:alpha:", f64 = hue, f64 = 0.5, f64 = 0.35, f64 = 1.0);
    let (demo, glass) = (has("demo"), (has("glass") || has("demo")) && i.is_multiple_of(2));
    let night = || msg!(Id; class(c"NSColor"), c"colorWithSRGBRed:green:blue:alpha:", f64 = 0.11, f64 = 0.11, f64 = 0.18, f64 = 1.0);
    let color = if demo { night() } else { color };
    let color = if glass { msg!(Id; color, c"colorWithAlphaComponent:", f64 = if demo { 0.72 } else { 0.6 }) } else { color };
    msg!((); w, c"setBackgroundColor:", Id = color);
    let label = ffi::cfstr(&format!("{}\nThe quick brown fox jumps over the lazy dog", i + 1));
    let t = msg!(Id; class(c"NSTextField"), c"labelWithString:", Id = label.id());
    msg!((); t, c"setFont:", Id = msg!(Id; class(c"NSFont"), c"boldSystemFontOfSize:", f64 = 26.0));
    msg!((); t, c"setTextColor:", Id = msg!(Id; class(c"NSColor"), c"whiteColor"));
    msg!((); t, c"setFrame:", Rect = Rect::new(20.0, r.h - 130.0, 700.0, 80.0));
    if demo {
        msg!((); t, c"setAttributedStringValue:", Id = scene::page(i));
        msg!((); t, c"setFrame:", Rect = Rect::new(26.0, r.h - 590.0, 900.0, 560.0));
    }
    msg!((); t, c"setAutoresizingMask:", u64 = 8); // stay at the top
    msg!((); msg!(Id; w, c"contentView"), c"addSubview:", Id = t);
    msg!((); w, c"setFrame:display:", Rect = r, bool = false);
    if has("behind") && i % 4 == 3 {
        msg!((); w, c"orderBack:", Id = NIL);
    } else {
        msg!((); w, c"orderFrontRegardless");
    }
    if glass {
        msg!((); w, c"setOpaque:", bool = false);
        unsafe { blur(msg!(i64; w, c"windowNumber") as u32) };
    }
    unsafe { join_first(w) };
    println!("{}", msg!(i64; w, c"windowNumber"));
    let _ = std::io::stdout().flush();
}

/// A light square where macOS keeps its desktop widgets: above the icons, far below ordinary windows.
fn widget() {
    let area = screen();
    let w = msg!(Id; class(c"NSWindow"), c"alloc");
    let r = Rect::new(area.x + 100.0, area.y + area.h - 400.0, 260.0, 260.0);
    let w = msg!(Id; w, c"initWithContentRect:styleMask:backing:defer:", Rect = r, u64 = 0, u64 = 2, bool = false);
    msg!((); w, c"setReleasedWhenClosed:", bool = false);
    msg!((); w, c"setBackgroundColor:", Id = msg!(Id; class(c"NSColor"), c"whiteColor"));
    msg!((); w, c"setLevel:", i64 = -2_147_483_601);
    msg!((); w, c"orderFrontRegardless");
}

/// While another app fills the screen, macOS opens windows of ordinary apps on the desktop behind it,
/// but those of background apps, as this one, in front. So go where the first window is.
unsafe fn join_first(w: Id) {
    unsafe extern "C" {
        fn CGSMainConnectionID() -> i32;
        fn CGSCopySpacesForWindows(cid: i32, mask: i32, windows: Id) -> Id;
        fn CGSMoveWindowsToManagedSpace(cid: i32, windows: Id, space: u64);
    }
    let list = |w: Id| {
        let n = msg!(Id; class(c"NSNumber"), c"numberWithLongLong:", i64 = msg!(i64; w, c"windowNumber"));
        msg!(Id; class(c"NSArray"), c"arrayWithObject:", Id = n)
    };
    unsafe {
        let first = msg!(Id; msg!(Id; msg!(Id; class(c"NSApplication"), c"sharedApplication"), c"windows"), c"objectAtIndex:", usize = 0);
        let cid = CGSMainConnectionID();
        let space = |w: Id| msg!(u64; msg!(Id; CGSCopySpacesForWindows(cid, 7, list(w)), c"firstObject"), c"unsignedLongLongValue");
        if space(first) != 0 && space(first) != space(w) {
            CGSMoveWindowsToManagedSpace(cid, list(w), space(first));
        }
    }
}

/// Blur what is behind a window, the way terminals do it.
unsafe fn blur(wid: u32) {
    unsafe extern "C" {
        fn CGSDefaultConnectionForThread() -> i32;
        fn CGSSetWindowBackgroundBlurRadius(cid: i32, wid: u32, radius: i32) -> i32;
    }
    unsafe { CGSSetWindowBackgroundBlurRadius(CGSDefaultConnectionForThread(), wid, 20) };
}

fn main() {
    unsafe extern "C" {
        fn signal(s: i32, f: extern "C" fn(i32)) -> usize;
    }
    extern "C" fn more(_: i32) {
        MORE.store(true, Ordering::Relaxed);
    }
    extern "C" fn fewer(_: i32) {
        FEWER.store(true, Ordering::Relaxed);
    }
    extern "C" fn full(_: i32) {
        FULL.store(true, Ordering::Relaxed);
    }
    unsafe {
        signal(28, full);
        signal(30, more);
        signal(31, fewer);
    }
    let mut args = std::env::args().skip(1).map(|a| a.parse::<f64>().expect("a number"));
    let (count, min) = (args.next().unwrap_or(3.0), args.next().unwrap_or(100.0));
    let app = msg!(Id; class(c"NSApplication"), c"sharedApplication");
    msg!(bool; app, c"setActivationPolicy:", i64 = 2); // Prohibited: it can never become active.
    msg!((); app, c"finishLaunching");
    let mut caption = has("demo").then(|| {
        scene::landscape(screen());
        scene::Caption::new(screen())
    });
    (0..count as usize).for_each(|_| open(min));
    if has("widget") {
        widget();
    }
    loop {
        ffi::pooled(|| {
            let until = msg!(Id; class(c"NSDate"), c"dateWithTimeIntervalSinceNow:", f64 = 0.02);
            let mode = unsafe { ffi::kCFRunLoopDefaultMode };
            let e = msg!(Id; app, c"nextEventMatchingMask:untilDate:inMode:dequeue:", u64 = u64::MAX, Id = until, Id = mode, bool = true);
            if !e.is_null() {
                msg!((); app, c"sendEvent:", Id = e);
            }
            if let Some(c) = &mut caption {
                c.refresh();
            }
            if MORE.swap(false, Ordering::Relaxed) {
                open(min);
                if has("busy") {
                    msg!((); class(c"CATransaction"), c"flush");
                    std::thread::sleep(std::time::Duration::from_millis(150));
                }
            }
            if FULL.swap(false, Ordering::Relaxed) {
                let first = msg!(Id; msg!(Id; app, c"windows"), c"objectAtIndex:", usize = 0);
                msg!((); first, c"toggleFullScreen:", Id = NIL);
            }
            if FEWER.swap(false, Ordering::Relaxed) {
                let all = msg!(Id; app, c"windows");
                let at = |i: usize| msg!(Id; all, c"objectAtIndex:", usize = i);
                let ordinary = |i: &usize| msg!(u64; at(*i), c"styleMask") & 1 != 0 && msg!(bool; at(*i), c"isVisible");
                if let Some(i) = (0..msg!(usize; all, c"count")).filter(ordinary).max_by_key(|i| msg!(i64; at(*i), c"windowNumber")) {
                    msg!((); at(i), c"close");
                }
            }
        });
    }
}
