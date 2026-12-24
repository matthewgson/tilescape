//! What the demo windows show: made-up programs over a drawn landscape, so that a recording has
//! nothing personal in it. Used by `windows.rs` when it is started with `demo`.

use crate::ffi::{self, Cf, Id, NIL, class, msg, name};
use crate::geom::Rect;

/// Text with colors: `{x` switches to color x, `{.` back to the plain one.
const PAGES: [&str; 5] = [
    "{gmain.rs{.\n\n{mfn {bmain{.() {\n    {mlet{. world = {yWorld{.::{bnew{.(monitors);\n    {mlet{. stage = {yStage{.::{bopen{.();\n\n    {mfor{. key {min{. keys {\n        {c// Decide first, then animate.{.\n        {mlet{. next = world.{brun{.(key);\n        stage.{bglide{.(next, {ySpring{. {\n            stiffness: {o600.0{.,\n            damping: {o39.0{.,\n        });\n    }\n}",
    "{g~/tilescape{. {mmain{.\n{b❯{. cargo build --release\n   {gCompiling{. tilescape\n    {gFinished{. in {o10.4s{.\n\n{b❯{. ls -h target/release\n{y856K{.  tilescape\n\n{b❯{. grep -A1 dependencies \\\n    Cargo.toml\n{c# none, on purpose{.\n\n{b❯{. {c▏{.",
    "{yToday{.\n\n{g✓{. Tile the windows\n{g✓{. Keep the AeroSpace keys\n{g✓{. Springs, not timers\n{b○{. Watch the sunset\n\n\n{yThis week{.\n\n{b○{. Learn one new shortcut\n{b○{. Close forty browser tabs\n{b○{. Go outside",
    "{bactivity{.\n\ncpu    {g▁▁▂▁▁▁▃▁▁▂▁▁{.   {g0%{.\nmem    {b▂▂▂▂▂▂▂▂▂▂▂▂{.  {b12M{.\ngpu    {m▁▁▅▇▅▂▁▁▁▁▁▁{.\n\n{ctilescape sleeps until{.\n{cyou press a key{.",
    "{onow playing{.\n\nRolling Hills\n{cThe Tiling Quartet{.\n\n{o━━━━━━━━━{c━━━━━━━━━━{.\n{c1:48           3:52{.\n\n  {b◀◀{.    {b▮▮{.    {b▶▶{.",
];

fn color(c: char) -> Id {
    let rgb: u32 = match c {
        'g' => 0xa6e3a1,
        'b' => 0x89b4fa,
        'm' => 0xcba6f7,
        'y' => 0xf9e2af,
        'o' => 0xfab387,
        'c' => 0x8f95b2,
        _ => 0xe4e8fb,
    };
    let part = |s: u32| f64::from(rgb >> s & 255) / 255.0;
    msg!(Id; class(c"NSColor"), c"colorWithSRGBRed:green:blue:alpha:", f64 = part(16), f64 = part(8), f64 = part(0), f64 = 1.0)
}

/// Colored text in the system's monospaced font.
pub fn text(marked: &str, size: f64) -> Id {
    let out = msg!(Id; msg!(Id; class(c"NSMutableAttributedString"), c"alloc"), c"init");
    let font = msg!(Id; class(c"NSFont"), c"monospacedSystemFontOfSize:weight:", f64 = size, f64 = 0.23);
    let mut tint = '.';
    for (i, part) in marked.split('{').enumerate() {
        // A brace that is not followed by a color is a real one.
        let known = part.chars().next().filter(|c| i > 0 && "gbmyoc.".contains(*c));
        let run = match known {
            Some(c) => {
                tint = c;
                part[1..].to_string()
            }
            None if i > 0 => format!("{{{part}"),
            None => part.to_string(),
        };
        let s = ffi::cfstr(&run);
        let keys = [name!("NSFont"), name!("NSColor")];
        let vals = [font, color(tint)];
        let look = msg!(Id; class(c"NSDictionary"), c"dictionaryWithObjects:forKeys:count:", *const Id = vals.as_ptr(), *const Id = keys.as_ptr(), usize = 2);
        let piece = msg!(Id; msg!(Id; class(c"NSAttributedString"), c"alloc"), c"initWithString:attributes:", Id = s.id(), Id = look);
        msg!((); out, c"appendAttributedString:", Id = piece);
    }
    out
}

pub fn page(i: usize) -> Id {
    text(PAGES[i % PAGES.len()], 21.0)
}

fn plain_window(r: Rect, level: i64) -> Id {
    let w = msg!(Id; msg!(Id; class(c"NSWindow"), c"alloc"), c"initWithContentRect:styleMask:backing:defer:", Rect = r, u64 = 0, u64 = 2, bool = false);
    msg!((); w, c"setReleasedWhenClosed:", bool = false);
    msg!((); w, c"setLevel:", i64 = level);
    msg!((); w, c"setIgnoresMouseEvents:", bool = true);
    w
}

/// Hides the wallpaper and the desktop icons. Tilescape takes it for the wallpaper.
pub fn landscape(screen: Rect) {
    let w = plain_window(screen, -2_147_483_600);
    let path = ffi::cfstr(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/demo/landscape.svg"));
    let img = msg!(Id; msg!(Id; class(c"NSImage"), c"alloc"), c"initWithContentsOfFile:", Id = path.id());
    let v = msg!(Id; class(c"NSImageView"), c"imageViewWithImage:", Id = img);
    msg!((); v, c"setImageScaling:", u64 = 1); // Fill, whatever the shape.
    msg!((); w, c"setContentView:", Id = v);
    msg!((); w, c"orderFrontRegardless");
}

/// A line at the bottom that says which key was pressed: whatever is in the file `caption`.
pub struct Caption {
    window: Id,
    label: Id,
    screen: Rect,
    file: std::path::PathBuf,
    last: String,
}

impl Caption {
    pub fn new(screen: Rect) -> Caption {
        let window = plain_window(Rect::new(screen.x, screen.y, 10.0, 10.0), 25);
        msg!((); window, c"setOpaque:", bool = false);
        msg!((); window, c"setBackgroundColor:", Id = msg!(Id; class(c"NSColor"), c"clearColor"));
        let v = msg!(Id; window, c"contentView");
        msg!((); v, c"setWantsLayer:", bool = true);
        let l = msg!(Id; v, c"layer");
        let dark = msg!(Id; class(c"NSColor"), c"colorWithSRGBRed:green:blue:alpha:", f64 = 0.09, f64 = 0.09, f64 = 0.16, f64 = 0.92);
        msg!((); l, c"setBackgroundColor:", Id = msg!(Id; dark, c"CGColor"));
        msg!((); l, c"setCornerRadius:", f64 = 16.0);
        let empty = Cf::own(text("", 24.0)).expect("text");
        let label = msg!(Id; class(c"NSTextField"), c"labelWithAttributedString:", Id = empty.id());
        msg!((); v, c"addSubview:", Id = label);
        let file = std::path::PathBuf::from(std::env::var_os("TILESCAPE_DEMO_CAPTION").unwrap_or_default());
        Caption { window, label, screen, file, last: String::new() }
    }
    pub fn refresh(&mut self) {
        let now = std::fs::read_to_string(&self.file).unwrap_or_default();
        if now == self.last {
            return;
        }
        if now.trim().is_empty() {
            msg!((); self.window, c"orderOut:", Id = NIL);
        } else {
            let t = Cf::own(text(now.trim_end(), 24.0)).expect("text");
            msg!((); self.label, c"setAttributedStringValue:", Id = t.id());
            msg!((); self.label, c"sizeToFit");
            let f = msg!(Rect; self.label, c"frame");
            let r = Rect::new(self.screen.x + (self.screen.w - f.w) / 2.0 - 26.0, self.screen.y + 22.0, f.w + 52.0, 52.0);
            msg!((); self.window, c"setFrame:display:", Rect = r, bool = true);
            msg!((); self.label, c"setFrame:", Rect = Rect::new(26.0, (52.0 - f.h) / 2.0, f.w, f.h));
            msg!((); self.window, c"orderFrontRegardless");
        }
        self.last = now;
    }
}
