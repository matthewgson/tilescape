//! The connected displays.

use crate::ffi::{self, Id, msg, name};
use crate::geom::Rect;
use crate::world::Monitor;

pub fn monitors() -> Vec<Monitor> {
    ffi::pooled(|| {
        let list = msg!(Id; ffi::class(c"NSScreen"), c"screens");
        let main = ffi::main_display();
        let height = ffi::display_frame(main).h;
        let one = |i: usize| {
            let s = msg!(Id; list, c"objectAtIndex:", usize = i);
            let info = msg!(Id; s, c"deviceDescription");
            let id = msg!(u32; msg!(Id; info, c"objectForKey:", Id = name!("NSScreenNumber")), c"unsignedIntValue");
            // AppKit measures from the bottom left of the main display.
            let v = msg!(Rect; s, c"visibleFrame");
            Monitor {
                id,
                number: 0,
                key: ffi::display_key(id),
                name: ffi::nsstring(msg!(Id; s, c"localizedName")),
                builtin: ffi::is_builtin(id),
                main: id == main,
                frame: ffi::display_frame(id),
                visible: Rect::new(v.x, height - v.y - v.h, v.w, v.h),
            }
        };
        let all: Vec<Monitor> = (0..msg!(usize; list, c"count")).map(one).collect();
        // For testing on one display while another window manager runs the rest.
        match std::env::var("TILESCAPE_ONLY_MONITOR") {
            Ok(p) => all.into_iter().filter(|m| m.matches(&p)).collect(),
            Err(_) => all,
        }
    })
}
