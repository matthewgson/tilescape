//! `film DIR FRAMES COMMAND...`: photograph the built-in display as fast as possible while Tilescape
//! carries out a command, to look at an animation frame by frame. Prints the time of each frame.
#![allow(dead_code, unused_imports)]

#[path = "../src/ffi.rs"]
mod ffi;
#[path = "../src/geom.rs"]
mod geom;

use std::time::Instant;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let (dir, frames, cmd) = (&a[0], a[1].parse::<usize>().expect("a number"), &a[2..]);
    let tilescape = std::env::current_exe().expect("a path").parent().expect("a folder").with_file_name("tilescape");
    let screen = (1..20).find(|d| ffi::is_builtin(*d)).expect("a built-in display");
    let start = Instant::now();
    let mut child = std::process::Command::new(tilescape).args(cmd).spawn().expect("tilescape");
    let shots: Vec<_> = (0..frames)
        .map(|_| {
            let t = start.elapsed();
            (t, unsafe { CGDisplayCreateImage(screen) })
        })
        .collect();
    let _ = child.wait();
    let times: Vec<String> = shots.iter().map(|(t, _)| format!("{:.0}", t.as_secs_f64() * 1e3)).collect();
    println!("frames at ms: {}", times.join(" "));
    // Compressing is slow, so spread it over a few threads.
    let jobs: Vec<(usize, usize)> = shots.iter().enumerate().map(|(i, s)| (i, s.1 as usize)).collect();
    std::thread::scope(|s| {
        for part in jobs.chunks(jobs.len().div_ceil(6)) {
            s.spawn(|| part.iter().for_each(|(i, img)| save(&format!("{dir}/f{i:02}.png"), *img as ffi::Id)));
        }
    });
}

fn save(path: &str, img: ffi::Id) {
    let (path, kind) = (ffi::cfstr(path), ffi::cfstr("public.png"));
    unsafe {
        let url = ffi::msg!(ffi::Id; ffi::class(c"NSURL"), c"fileURLWithPath:", ffi::Id = path.id());
        let d = CGImageDestinationCreateWithURL(url, kind.id(), 1, ffi::NIL);
        CGImageDestinationAddImage(d, img, ffi::NIL);
        CGImageDestinationFinalize(d);
    }
}

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    fn CGDisplayCreateImage(d: u32) -> ffi::Id;
    fn CGImageDestinationCreateWithURL(url: ffi::Id, kind: ffi::Id, n: usize, o: ffi::Id) -> ffi::Id;
    fn CGImageDestinationAddImage(d: ffi::Id, i: ffi::Id, o: ffi::Id);
    fn CGImageDestinationFinalize(d: ffi::Id) -> u8;
}
