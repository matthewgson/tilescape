//! Borders and animation.
//!
//! macOS does not let an app move another app's windows smoothly (with System Integrity Protection
//! on, the window server ignores such requests). So each monitor has a "stage": a transparent,
//! click-through window above the ordinary ones. To animate, the stage shows the wallpaper and
//! pictures of the windows, exactly covering the real ones; the real windows then jump to their
//! final frames unseen, each app redrawing only once; Core Animation moves the pictures on the GPU;
//! and the stage clears again. One picture holds a whole workspace, so the cost does not grow with
//! the number of windows.
//!
//! Every movement is "additive": a layer is at its goal at once, and an animation that fades to
//! nothing displaces it to where it came from. Movements that overlap add up, so one that starts in
//! the middle of another carries on at its speed (`motion.rs` has the proof as a test). Nothing here
//! runs per frame.

use crate::config::{Color, Config, Style};
use crate::ffi::{self, Cf, Id, NIL, msg, name};
use crate::geom::{Point, Rect};
use crate::motion::{Curve, Motion, Spot, Turn};
use crate::tree::Wid;
use crate::world::{Monitor, Shown};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// Above ordinary windows (0), below floating panels (3), status bars, the Dock and menus.
const LEVEL: i64 = 2;
/// Longest wait for a slow app before animating without it.
const PATIENCE: Duration = Duration::from_millis(60);
/// Longest time the stage may stay up waiting for apps to finish.
const LIMIT: Duration = Duration::from_millis(900);
/// Time an app gets to redraw at its new size before its picture is taken again.
const REDRAW: Duration = Duration::from_millis(35);
/// Frames per second of a border that never stops turning.
const LOOP_FPS: f64 = 12.0;
/// From the stretched picture of a resized window to the sharp one.
const BLEND: f64 = 0.12;
/// How long the picture of a window stands still after the window was told to close.
const HOLD: Duration = Duration::from_millis(250);
/// The stage giving way to the real windows.
const LIFT: Motion = Motion::bezier(0.07, [0.0, 0.0, 1.0, 1.0]);

// --- Core Animation -------------------------------------------------------------------------

/// A CALayer. Changes must happen inside `at_once`; to animate one, pass a motion.
struct Layer(Cf);

impl Layer {
    fn new() -> Layer {
        Layer(Cf::keep(msg!(Id; ffi::class(c"CALayer"), c"layer")).expect("a layer"))
    }
    fn gradient() -> Layer {
        Layer(Cf::keep(msg!(Id; ffi::class(c"CAGradientLayer"), c"layer")).expect("a layer"))
    }
    /// A layer that only holds others: its position is their offset.
    fn plane() -> Layer {
        let l = Layer::new();
        msg!((); l.id(), c"setAnchorPoint:", Point = Point::default());
        // Fading its windows one by one looks the same and needs no picture of them all.
        msg!((); l.id(), c"setAllowsGroupOpacity:", bool = false);
        l
    }
    fn id(&self) -> Id {
        self.0.id()
    }
    fn add(&self, l: &Layer) {
        msg!((); self.id(), c"addSublayer:", Id = l.id());
    }
    fn picture(&self, img: &Cf, part: Rect) {
        msg!((); self.id(), c"setContents:", Id = img.id());
        msg!((); self.id(), c"setContentsRect:", Rect = part);
        msg!((); self.id(), c"setContentsCenter:", Rect = Rect::new(0.0, 0.0, 1.0, 1.0));
    }
    /// Show the picture of a window of size `was` much as that window would look at size `to`: the
    /// top left and the edges keep their size, and the rest stretches. (Stretching a single line
    /// would do for solid windows, but leaves streaks in translucent ones.)
    fn extend(&self, scale: f64, was: Rect, to: Rect) {
        const KEEP: f64 = 0.4;
        const EDGE: f64 = 24.0;
        let middle = |was: f64, to: f64| if to > was && was > 4.0 * EDGE { (KEEP, 1.0 - KEEP - EDGE / was) } else { (0.0, 1.0) };
        let ((x, w), (y, h)) = (middle(was.w, to.w), middle(was.h, to.h));
        msg!((); self.id(), c"setContentsScale:", f64 = scale);
        msg!((); self.id(), c"setContentsCenter:", Rect = Rect::new(x, y, w, h));
    }
    /// Blend from what the layer shows now into what it is about to show.
    fn blend(&self, secs: f64) {
        let t = msg!(Id; ffi::class(c"CATransition"), c"animation");
        msg!((); t, c"setDuration:", f64 = secs);
        msg!((); self.id(), c"addAnimation:forKey:", Id = t, Id = name!("blend"));
    }
    fn hidden(&self, h: bool) {
        msg!((); self.id(), c"setHidden:", bool = h);
    }
    fn radius(&self, r: f64) {
        msg!((); self.id(), c"setCornerRadius:", f64 = r);
        msg!((); self.id(), c"setCornerCurve:", Id = name!("continuous"));
    }
    fn clip(&self) {
        msg!((); self.id(), c"setMasksToBounds:", bool = true);
    }
    /// Higher is nearer to the viewer.
    fn z(&self, z: usize) {
        msg!((); self.id(), c"setZPosition:", f64 = z as f64);
    }

    fn frame(&self, r: Rect) {
        msg!((); self.id(), c"setFrame:", Rect = r);
    }
    /// Move and resize, starting from wherever it is seen now, at the speed it has now.
    fn glide(&self, to: Rect, m: Option<Motion>) {
        let was = msg!(Rect; self.id(), c"frame");
        self.frame(to);
        let Some(m) = m else { return };
        let (a, b) = (was.center(), to.center());
        self.displaced(Point { x: a.x - b.x, y: a.y - b.y }, m);
        if !was.same_size(&to, 0.01) {
            let v = |w: f64, h: f64| msg!(Id; ffi::class(c"NSValue"), c"valueWithSize:", ffi::Size = ffi::Size { w, h });
            self.play(name!("bounds.size"), v(was.w - to.w, was.h - to.h), v(0.0, 0.0), m);
        }
    }

    fn place(&self, p: Point) {
        msg!((); self.id(), c"setPosition:", Point = p);
    }
    /// Come from `d` points away, on top of any movement already going on.
    fn displaced(&self, d: Point, m: Motion) {
        if d.x.abs() + d.y.abs() > 0.01 {
            let v = |p: Point| msg!(Id; ffi::class(c"NSValue"), c"valueWithPoint:", Point = p);
            self.play(name!("position"), v(d), v(Point::default()), m);
        }
    }

    fn opacity(&self, o: f64) {
        msg!((); self.id(), c"setOpacity:", f32 = o as f32);
    }
    /// What is on screen right now, in the middle of an animation or not.
    fn opacity_now(&self) -> f64 {
        let shown = msg!(Id; self.id(), c"presentationLayer");
        msg!(f32; if shown.is_null() { self.id() } else { shown }, c"opacity").clamp(0.0, 1.0).into()
    }
    fn fade(&self, to: f64, m: Option<Motion>) {
        let was = f64::from(msg!(f32; self.id(), c"opacity"));
        self.opacity(to);
        if let Some(m) = m.filter(|_| (was - to).abs() > 0.001) {
            let v = |o: f64| msg!(Id; ffi::class(c"NSNumber"), c"numberWithDouble:", f64 = o);
            self.play(name!("opacity"), v(was - to), v(0.0), m);
        }
    }

    /// Add an animation that starts at `from`, relative to the layer's own value, and ends at `none`.
    fn play(&self, key: Id, from: Id, none: Id, m: Motion) {
        if m.secs <= 0.0 {
            return;
        }
        let spring = matches!(m.curve, Curve::Spring { .. });
        let a = msg!(Id; ffi::class(if spring { c"CASpringAnimation" } else { c"CABasicAnimation" }), c"animationWithKeyPath:", Id = key);
        match m.curve {
            Curve::Spring { stiffness, damping } => {
                msg!((); a, c"setStiffness:", f64 = stiffness);
                msg!((); a, c"setDamping:", f64 = damping);
            }
            Curve::Bezier([x1, y1, x2, y2]) => {
                let t = msg!(Id; ffi::class(c"CAMediaTimingFunction"), c"functionWithControlPoints::::", f32 = x1, f32 = y1, f32 = x2, f32 = y2);
                msg!((); a, c"setTimingFunction:", Id = t);
            }
        }
        msg!((); a, c"setDuration:", f64 = m.secs);
        msg!((); a, c"setAdditive:", bool = true);
        msg!((); a, c"setFromValue:", Id = from);
        msg!((); a, c"setToValue:", Id = none);
        // Without a key: animations of the same thing pile up instead of replacing one another.
        msg!((); self.id(), c"addAnimation:forKey:", Id = a, Id = NIL);
    }
    /// Run through `values`, evenly spaced over `secs`; once, or over and over.
    fn run(&self, property: Id, values: &[Id], secs: f64, again: bool) {
        let a = msg!(Id; ffi::class(c"CAKeyframeAnimation"), c"animationWithKeyPath:", Id = property);
        msg!((); a, c"setValues:", Id = array(values));
        msg!((); a, c"setDuration:", f64 = secs);
        if again {
            msg!((); a, c"setRepeatCount:", f32 = f32::INFINITY);
            // In steps: between them the window server has nothing to draw.
            msg!((); a, c"setCalculationMode:", Id = name!("discrete"));
        }
        msg!((); self.id(), c"addAnimation:forKey:", Id = a, Id = if again { name!("loop") } else { name!("once") });
    }
    fn still(&self) {
        msg!((); self.id(), c"removeAllAnimations");
    }
    fn still_color(&self) {
        for key in [name!("once"), name!("loop")] {
            msg!((); self.id(), c"removeAnimationForKey:", Id = key);
        }
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        // Core Animation would fade it out.
        at_once(|| msg!((); self.id(), c"removeFromSuperlayer"));
    }
}

fn array(v: &[Id]) -> Id {
    msg!(Id; ffi::class(c"NSArray"), c"arrayWithObjects:count:", *const Id = v.as_ptr(), usize = v.len())
}

/// Change layers in one step, without Core Animation's automatic animations.
fn at_once<T>(f: impl FnOnce() -> T) -> T {
    let ca = ffi::class(c"CATransaction");
    msg!((); ca, c"begin");
    msg!((); ca, c"setDisableActions:", bool = true);
    let r = f();
    msg!((); ca, c"commit");
    r
}
/// Hand all changes to the window server now instead of at the end of the run loop's turn.
fn flush() {
    msg!((); ffi::class(c"CATransaction"), c"flush");
}

// --- Borders --------------------------------------------------------------------------------

/// Colors at the top left, top right, bottom left and bottom right.
type Corners = [Color; 4];

fn mix(a: Color, b: Color, t: f64) -> Color {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

/// A gradient over a rectangle, turned by `turns` from the diagonal. Along each edge the color
/// changes evenly, so the colors of the corners say everything.
fn gradient([a, b]: [Color; 2], turns: f64) -> Corners {
    let (sin, cos) = ((turns + 0.125) * std::f64::consts::TAU).sin_cos();
    let reach = sin.abs() + cos.abs();
    [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)].map(|(x, y)| mix(a, b, 0.5 + 0.5 * (x * cos + y * sin) / reach))
}

/// The color of a border over time.
#[derive(Clone, Copy)]
struct Paint {
    from: Option<Corners>,
    active: bool,
    began: Instant,
}

impl Paint {
    /// `t` seconds after it began.
    fn at(&self, t: f64, cfg: &Config) -> Corners {
        let turns = match cfg.angle {
            (m, Turn::Once) if self.active => m.at(t),
            (m, Turn::Loop) if self.active && m.secs > 0.0 => (t / m.secs).fract(),
            _ => 0.0,
        };
        let goal = gradient(if self.active { cfg.active } else { [cfg.inactive.unwrap_or([0.0; 4]); 2] }, turns);
        let k = cfg.border_fade.at(t).clamp(0.0, 1.0);
        self.from.map_or(goal, |from| std::array::from_fn(|i| mix(from[i], goal[i], k)))
    }
}

/// The border of one window: four thin edges and four corners. A gradient ring made with a mask
/// would be simpler, but the GPU would redraw all of it whenever the window's contents change.
struct Ring {
    base: Layer,
    /// Darkens the window while it does not have the focus.
    dim: Layer,
    edges: [Layer; 4],
    /// Clipping box and the circle inside it.
    corners: [(Layer, Layer); 4],
    rect: Rect,
    radius: f64,
    paint: Option<Paint>,
    /// Waiting for its new window to appear.
    held: bool,
    /// Drawn by the window's picture for now.
    tucked: bool,
}

/// The corners at the two ends of each edge.
const ENDS: [(usize, usize); 4] = [(0, 1), (2, 3), (0, 2), (1, 3)];

impl Ring {
    fn new(width: f64) -> Ring {
        let (base, dim) = (Layer::new(), Layer::new());
        msg!((); base.id(), c"setAllowsGroupOpacity:", bool = false);
        msg!((); dim.id(), c"setBackgroundColor:", Id = ffi::color([0.0, 0.0, 0.0, 1.0]).id());
        dim.opacity(0.0);
        base.add(&dim);
        let edges = std::array::from_fn(|i| {
            let e = Layer::gradient();
            // Top and bottom run left to right; left and right run top to bottom.
            let end = if i < 2 { Point { x: 1.0, y: 0.0 } } else { Point { x: 0.0, y: 1.0 } };
            msg!((); e.id(), c"setStartPoint:", Point = Point::default());
            msg!((); e.id(), c"setEndPoint:", Point = end);
            base.add(&e);
            e
        });
        let corners = std::array::from_fn(|_| {
            let (clip, arc) = (Layer::new(), Layer::new());
            clip.clip();
            msg!((); arc.id(), c"setBorderWidth:", f64 = width);
            clip.add(&arc);
            base.add(&clip);
            (clip, arc)
        });
        Ring { base, dim, edges, corners, rect: Rect::default(), radius: -1.0, paint: None, held: false, tucked: false }
    }

    fn tuck(&mut self, away: bool) {
        self.tucked = away;
        self.base.hidden(away);
    }

    fn shape(&mut self, r: Rect, radius: f64, bw: f64, m: Option<Motion>) {
        if self.rect == r && self.radius == radius {
            return;
        }
        (self.rect, self.radius) = (r, radius);
        let o = r.grow(bw);
        self.base.glide(o, m);
        self.dim.glide(Rect::new(bw, bw, r.w, r.h), m);
        self.dim.radius(radius);
        let round = if radius > 0.0 { radius + bw } else { 0.0 };
        // A continuous corner reaches about 1.6 radii along the edge.
        let c = (round * 1.6).max(bw).ceil().min(o.w.min(o.h) / 2.0);
        let (w, h) = (o.w, o.h);
        self.edges[0].glide(Rect::new(c, 0.0, w - 2.0 * c, bw), m);
        self.edges[1].glide(Rect::new(c, h - bw, w - 2.0 * c, bw), m);
        self.edges[2].glide(Rect::new(0.0, c, bw, h - 2.0 * c), m);
        self.edges[3].glide(Rect::new(w - bw, c, bw, h - 2.0 * c), m);
        for (i, (clip, arc)) in self.corners.iter().enumerate() {
            let (right, bottom) = (i % 2 == 1, i >= 2);
            clip.glide(Rect::new(if right { w - c } else { 0.0 }, if bottom { h - c } else { 0.0 }, c, c), m);
            arc.frame(Rect::new(if right { -c } else { 0.0 }, if bottom { -c } else { 0.0 }, 2.0 * c, 2.0 * c));
            arc.radius(round);
        }
    }

    fn paint(&mut self, active: bool, cfg: &Config, animate: bool) {
        let (now, was) = (Instant::now(), self.paint);
        let from = was.map(|p| p.at(now.duration_since(p.began).as_secs_f64(), cfg));
        let p = Paint { from, active, began: now };
        self.paint = Some(p);
        if active && self.tucked {
            self.tuck(false);
        }
        let color = |c: &Corners, i: usize| ffi::color(c[i]);
        // Edges take pairs of colors, corners single ones.
        let pair = |c: &Corners, (a, b): (usize, usize)| array(&[color(c, a).id(), color(c, b).id()]);
        let play = |frames: &[Corners], secs: f64, again: bool| {
            for (e, ends) in self.edges.iter().zip(ENDS) {
                e.run(name!("colors"), &frames.iter().map(|c| pair(c, ends)).collect::<Vec<_>>(), secs, again);
            }
            for (i, (_, arc)) in self.corners.iter().enumerate() {
                let all: Vec<Cf> = frames.iter().map(|c| color(c, i)).collect();
                arc.run(name!("borderColor"), &all.iter().map(Cf::id).collect::<Vec<_>>(), secs, again);
            }
        };
        for l in self.edges.iter().chain(self.corners.iter().map(|c| &c.1)) {
            l.still_color();
        }
        let rest = Paint { from: None, ..p }.at(if cfg.angle.1 == Turn::Loop { 0.0 } else { f64::MAX }, cfg);
        for (e, ends) in self.edges.iter().zip(ENDS) {
            msg!((); e.id(), c"setColors:", Id = pair(&rest, ends));
        }
        for (i, (_, arc)) in self.corners.iter().enumerate() {
            msg!((); arc.id(), c"setBorderColor:", Id = color(&rest, i).id());
        }
        if active && cfg.angle.1 == Turn::Loop && cfg.angle.0.secs > 0.0 {
            let n = (cfg.angle.0.secs * LOOP_FPS).ceil().clamp(12.0, 360.0);
            let full: Vec<Corners> = (0..n as usize).map(|i| gradient(cfg.active, i as f64 / n)).collect();
            play(&full, cfg.angle.0.secs, true);
        }
        let once = if active && cfg.angle.1 == Turn::Once { cfg.angle.0.secs } else { 0.0 };
        let secs = once.max(if from.is_some() { cfg.border_fade.secs } else { 0.0 });
        if animate && secs > 0.0 {
            let n = (secs * 40.0).ceil().clamp(2.0, 80.0);
            let frames: Vec<Corners> = (0..=n as usize).map(|i| p.at(secs * i as f64 / n, cfg)).collect();
            play(&frames, secs, false);
        }
        // The focused border is drawn over its neighbors'.
        self.base.z(usize::from(active));
        self.dim.fade(if active { 0.0 } else { cfg.dim }, (animate && was.is_some()).then_some(cfg.border_fade));
    }

    /// Leave the way windows do.
    fn leave(&mut self, cfg: &Config, mon: Rect) {
        self.tuck(false);
        self.shape(cfg.close.1.outside(self.rect, mon), self.radius, cfg.border, Some(cfg.close.0));
        self.base.fade(0.0, Some(cfg.fade));
    }
}

/// The borders of one workspace.
struct Rings {
    layer: Layer,
    of: HashMap<Wid, Ring>,
}

impl Rings {
    fn new(plane: &Layer) -> Rings {
        let layer = Layer::plane();
        plane.add(&layer);
        Rings { layer, of: HashMap::new() }
    }
}

// --- Window dressing ------------------------------------------------------------------------

/// Room for the shadow around a window, in points.
const MARGIN: f64 = 80.0;

/// What macOS draws around windows and Tilescape has to draw on the stage: rounded corners and
/// shadows, as measured on macOS 26.
#[derive(Default)]
struct Dress {
    radii: HashMap<Wid, f64>,
    /// By focus and corner radius.
    shadows: HashMap<(bool, u64), Option<Cf>>,
}

impl Dress {
    fn radius(&mut self, wid: Wid) -> f64 {
        *self.radii.entry(wid).or_insert_with(|| ffi::corner_radius(wid).unwrap_or(10.0))
    }

    /// The shadow of a window, to be stretched in the middle.
    fn shadow(&mut self, active: bool, radius: f64) -> Option<&Cf> {
        let draw = || {
            let t = Instant::now();
            let img = shadow(active, radius);
            trace(|| format!("drew a shadow in {:?}", t.elapsed()));
            img
        };
        self.shadows.entry((active, radius.to_bits())).or_insert_with(draw).as_ref()
    }
}

fn shadow(active: bool, radius: f64) -> Option<Cf> {
    let (blur, dark, drop) = if active { (20.0, 0.7, 18.0) } else { (12.0, 0.46, 8.0) };
    // Half size is plenty for something this soft. Everything below is in these pixels.
    let (margin, radius, blur, drop) = (MARGIN / 2.0, radius / 2.0, blur / 2.0, drop / 2.0);
    // From the edge of the picture to where only one side of the window matters.
    let half = (margin + radius + 3.0 * blur + drop).ceil() as usize;
    let n = 2 * half + 1;
    // How much of the pixel at (x, y) a rounded rectangle covers.
    let cover = |x: usize, y: usize, inset: f64, drop: f64| {
        let d = |v: usize, shift: f64| (v as f64 - half as f64 - shift).abs() - (half as f64 + 0.5 - margin - inset - radius);
        let (dx, dy) = (d(x, 0.0), d(y, drop));
        let out = if dx > 0.0 && dy > 0.0 { dx.hypot(dy) } else { dx.max(dy) };
        (radius - out + 0.5).clamp(0.0, 1.0)
    };
    let reach = (3.0 * blur).ceil() as usize;
    let bell: Vec<f64> = (0..=2 * reach).map(|i| (-((i as f64 - reach as f64) / blur).powi(2) / 2.0).exp()).collect();
    let total: f64 = bell.iter().sum();
    // Blur along the rows and swap rows with columns; twice is a blur both ways.
    let blur = |a: &[f64]| {
        let mut out = vec![0.0; n * n];
        for (i, o) in out.iter_mut().enumerate() {
            let (x, y) = (i / n, i % n);
            let near = bell.iter().enumerate().filter_map(|(k, b)| Some(b * a.get(y * n..(y + 1) * n)?.get((x + k).checked_sub(reach)?)?));
            *o = near.sum::<f64>() / total;
        }
        out
    };
    let shape: Vec<f64> = (0..n * n).map(|i| cover(i % n, i / n, 0.0, drop)).collect();
    let soft = blur(&blur(&shape));
    // Nothing under the window itself, which shows through while it fades.
    let alpha: Vec<u8> = soft.iter().enumerate().map(|(i, a)| (a * dark * (1.0 - cover(i % n, i / n, 2.0, 0.0)) * 255.0).round() as u8).collect();
    ffi::shade(&alpha, n)
}

// --- Stage ----------------------------------------------------------------------------------

/// The picture of one window.
struct Snap {
    wid: Wid,
    layer: Layer,
    shadow: Layer,
    /// The border of a window without the focus, so that windows on top pass over it.
    rim: Option<Layer>,
    lit: Option<bool>,
    rect: Rect,
    leaving: bool,
}

impl Snap {
    fn glide(&mut self, to: Rect, m: Option<Motion>) {
        self.rect = to;
        self.layer.glide(to, m);
        self.shadow.glide(to.grow(MARGIN), m);
        if let Some(r) = &self.rim {
            r.glide(to.grow(msg!(f64; r.id(), c"borderWidth")), m);
        }
    }
    fn fade(&self, to: f64, m: Option<Motion>) {
        [Some(&self.layer), Some(&self.shadow), self.rim.as_ref()].into_iter().flatten().for_each(|l| l.fade(to, m));
    }
    fn z(&self, z: usize) {
        [Some(&self.layer), Some(&self.shadow), self.rim.as_ref()].into_iter().flatten().for_each(|l| l.z(z));
    }
    /// Take over drawing the border.
    fn tuck(&mut self, ring: &mut Ring, on: &Layer, cfg: &Config) {
        ring.tuck(true);
        let l = Layer::new();
        l.frame(ring.rect.grow(cfg.border));
        l.radius(if ring.radius > 0.0 { ring.radius + cfg.border } else { 0.0 });
        msg!((); l.id(), c"setBorderWidth:", f64 = cfg.border);
        msg!((); l.id(), c"setBorderColor:", Id = ffi::color(cfg.inactive.unwrap_or([0.0; 4])).id());
        msg!((); l.id(), c"setBackgroundColor:", Id = ffi::color([0.0, 0.0, 0.0, cfg.dim]).id());
        on.add(&l);
        self.rim = Some(l);
    }
    /// Give it the shadow of a window with or without the focus.
    fn light(&mut self, active: bool, dress: &mut Dress, m: Option<Motion>) {
        if self.lit == Some(active) {
            return;
        }
        let radius = dress.radius(self.wid);
        if let Some(img) = dress.shadow(active, radius) {
            if let Some(m) = m.filter(|_| self.lit.is_some()) {
                let was = msg!(Id; self.shadow.id(), c"contents");
                self.shadow.run(name!("contents"), &[was, img.id()], m.secs, false);
            }
            msg!((); self.shadow.id(), c"setContents:", Id = img.id());
        }
        self.lit = Some(active);
    }
}

/// One workspace on the stage.
struct Group {
    ws: String,
    at: Spot,
    /// Position on the plane, in screens.
    slot: Point,
    layer: Layer,
    snaps: Vec<Snap>,
    /// Its borders, once it is on its way out.
    rings: Option<Rings>,
}

impl Group {
    fn swap_in(&self, shot: &Shot) {
        if let Some(s) = self.snaps.iter().find(|s| s.wid == shot.wid) {
            s.layer.picture(&shot.picture, shot.part);
        }
    }
}

struct Scene {
    groups: Vec<Group>,
    /// The slot that the camera is on or moving to.
    camera: Point,
    /// Real windows that have not reached their frames yet.
    waiting: HashSet<Wid>,
    began: Instant,
    ends: Instant,
    /// The workspace to bring in as soon as its windows are in place.
    incoming: Option<(String, Spot, Vec<Shown>)>,
    /// Final frames, for taking sharp pictures once the apps have redrawn.
    after: Vec<Shown>,
    /// Uncovered windows that still need pictures of their own, and what was shown before.
    later: Vec<Vec<Wid>>,
    before: Vec<Shown>,
    /// New windows that still have to grow in.
    fresh: HashSet<Wid>,
    /// Where new windows were when their pictures took over, until their borders start there too.
    entering: HashMap<Wid, Rect>,
    /// Borders of windows that left.
    leaving: Vec<Ring>,
    /// The pictures no longer show what the windows look like now.
    stale: bool,
    refresh: Option<Instant>,
    /// A window is about to close; wait for it until then.
    hold: Option<Instant>,
    lifting: bool,
}

/// The desktop: wallpaper, icons and widgets.
struct Backdrop {
    ids: Vec<u32>,
    picture: Cf,
    taken: Instant,
}

struct Stage {
    mon: Monitor,
    window: Id,
    scene_layer: Layer,
    backdrop_layer: Layer,
    /// Workspaces next to each other.
    plane: Layer,
    /// Their borders, in the same places above everything.
    ring_layer: Layer,
    ring_plane: Layer,
    backdrop: Option<Backdrop>,
    rings: Rings,
    /// The window with the keyboard.
    focus: Option<Wid>,
    scene: Option<Scene>,
}

/// What is about to change on one monitor.
pub struct Change {
    pub mon: u32,
    /// The workspace shown until now and the next one.
    pub from: (String, Spot),
    pub to: (String, Spot),
    pub before: Vec<Shown>,
    /// Bottom to top.
    pub after: Vec<Shown>,
    pub focus: Option<Wid>,
    /// Windows whose real frames are about to change.
    pub moving: HashSet<Wid>,
    pub resized: bool,
    pub fresh: HashSet<Wid>,
}

pub struct Fx {
    stages: HashMap<u32, Stage>,
    screens: Vec<Rect>,
    pub snapshots: bool,
    dress: Dress,
}

impl Fx {
    pub fn new() -> Fx {
        Fx { stages: HashMap::new(), screens: vec![], snapshots: false, dress: Dress::default() }
    }

    pub fn configure(&mut self, cfg: &Config, mons: &[Monitor], ask: bool) {
        self.snapshots = match cfg.style {
            Style::Auto | Style::Snapshot => ffi::may_capture(ask),
            Style::Live | Style::Off => false,
        };
        self.screens = mons.iter().map(|m| m.frame).collect();
        let primary_height = ffi::display_frame(ffi::main_display()).h;
        self.stages.retain(|id, s| {
            let keep = mons.iter().any(|m| m.id == *id);
            if !keep {
                msg!((); s.window, c"close");
            }
            keep
        });
        for m in mons {
            let s = self.stages.entry(m.id).or_insert_with(|| Stage::new(m.clone()));
            s.mon = m.clone();
            s.clear();
            at_once(|| s.rings.of.clear());
            s.fit(primary_height);
            s.backdrop = None;
            if self.snapshots {
                s.photograph_backdrop(); // Now, so that the first animation does not have to wait.
            }
        }
    }

    /// Cover the monitor with pictures of what is there now, and set them moving.
    pub fn cover(&mut self, c: Change, cfg: &Config) {
        let Some(s) = self.stages.get_mut(&c.mon) else { return };
        let new = if c.from == c.to { s.arrivals(&c, &self.screens) } else { vec![] };
        if !s.open(&c.from, &c.before, &mut self.dress, &self.screens) {
            self.snapshots &= ffi::captures();
            return; // No pictures: the change simply happens at once.
        }
        let (now, frame) = (Instant::now(), s.mon.frame);
        s.enter(&new, &c.after, &mut self.dress);
        flush();
        let sc = s.scene.as_mut().expect("just opened");
        sc.waiting = c.moving;
        sc.began = now;
        sc.fresh = c.fresh;
        sc.fresh.retain(|w| !new.iter().any(|n| n.wid == *w));
        sc.stale = c.resized;
        sc.refresh = None;
        sc.hold = None;
        sc.after.clone_from(&c.after);
        let group = sc.groups.last_mut().expect("a scene has a group");
        if c.from != c.to {
            if group.ws == c.to.0 {
                // Back before the slide began: this workspace never left.
                sc.incoming = None;
                at_once(|| s.rings = group.rings.take().expect("its borders were put away"));
                return;
            }
            sc.incoming = Some((c.to.0, c.to.1, c.after));
            at_once(|| {
                let next = Rings::new(&s.ring_plane);
                next.layer.hidden(true); // Until the new workspace comes in.
                let old = std::mem::replace(&mut s.rings, next);
                group.rings.get_or_insert(old);
            });
            return;
        }
        if sc.incoming.is_some() {
            sc.incoming = Some((c.to.0, c.to.1, c.after)); // Changed again before it came in.
            return;
        }
        // Windows that come out from under others need pictures without those. The first is for the
        // one on top; any more are slipped in once everything is moving.
        let clear: Vec<Wid> = c.after.iter().rev().map(|a| a.wid).filter(|w| uncovered(&c.before, &c.after, *w)).collect();
        let mut clear = apart(&c.before, &clear).into_iter();
        let first = clear.next().map(|set| s.shoot_clear(&set, &c.before, &self.screens));
        let sc = s.scene.as_mut().expect("just opened");
        let group = sc.groups.last_mut().expect("a scene has a group");
        let mut lands = 0f64;
        at_once(|| {
            first.iter().flatten().for_each(|shot| group.swap_in(shot));
            for snap in &mut group.snaps {
                let ring = s.rings.of.get_mut(&snap.wid);
                if let Some(r) = ring.filter(|r| c.focus != Some(snap.wid) && !r.tucked && !r.held && r.paint.is_some_and(|p| !p.active)) {
                    snap.tuck(r, &group.layer, cfg);
                }
                if let Some(i) = c.after.iter().position(|a| a.wid == snap.wid) {
                    let to = c.after[i].rect;
                    let (a, b) = (snap.rect, to);
                    let far = [a.x - b.x, a.y - b.y, a.right() - b.right(), a.bottom() - b.bottom()].into_iter().fold(0.0, |m: f64, d| m.max(d.abs()));
                    lands = lands.max(cfg.windows.lands(far));
                    // The real window may look different where it goes: another size, or glass over
                    // another part of the wallpaper.
                    sc.stale |= far > 1.0;
                    snap.glide(to, Some(cfg.windows));
                    snap.fade(1.0, Some(cfg.fade));
                    snap.light(c.focus == Some(snap.wid), &mut self.dress, Some(cfg.border_fade));
                    snap.z(i);
                    snap.leaving = false;
                } else if !snap.leaving {
                    snap.leaving = true;
                    snap.glide(cfg.close.1.outside(snap.rect, frame), Some(cfg.close.0));
                    snap.fade(0.0, Some(cfg.fade));
                    snap.z(c.after.len());
                    lands = lands.max(cfg.fade.secs);
                }
            }
        });
        sc.ends = sc.ends.max(now + Duration::from_secs_f64(lands));
        for a in &c.after {
            if !group.snaps.iter().any(|s| s.wid == a.wid) {
                sc.fresh.insert(a.wid);
            }
        }
        sc.later = clear.collect();
        sc.before = c.before;
    }

    /// Start what `cover` and `borders` have prepared, together. Call before moving real windows.
    pub fn start(&mut self) {
        flush();
        for s in self.stages.values_mut() {
            let Some(sc) = &mut s.scene else { continue };
            let (sets, before) = (std::mem::take(&mut sc.later), std::mem::take(&mut sc.before));
            for set in sets {
                let shots = s.shoot_clear(&set, &before, &self.screens);
                let group = s.scene.as_ref().and_then(|sc| sc.groups.last()).expect("a scene has a group");
                at_once(|| shots.iter().for_each(|shot| group.swap_in(shot)));
                flush();
            }
        }
    }

    /// A window is about to be asked to close. Show its picture until it has closed, so that it can
    /// leave gracefully: there is no picture of a window that is gone.
    pub fn hold(&mut self, mon: u32, ws: (String, Spot), shown: &[Shown]) {
        let Some(s) = self.stages.get_mut(&mon).filter(|_| self.snapshots) else { return };
        if s.open(&ws, shown, &mut self.dress, &self.screens) {
            flush();
            s.scene.as_mut().expect("just opened").hold = Some(Instant::now() + HOLD);
        }
    }

    /// A real window has settled, for a frame that may differ from what was asked.
    pub fn settled(&mut self, wid: Wid, got: Option<Rect>) {
        for sc in self.stages.values_mut().filter_map(|s| s.scene.as_mut()) {
            sc.waiting.remove(&wid);
            let next = sc.incoming.iter_mut().flat_map(|i| &mut i.2);
            if let (Some(got), Some(s)) = (got, sc.after.iter_mut().chain(next).find(|s| s.wid == wid)) {
                s.rect = got;
            }
        }
    }

    /// Move animations along. Returns when to call again.
    pub fn tick(&mut self, cfg: &Config) -> Option<Instant> {
        let now = Instant::now();
        self.stages.values_mut().filter_map(|s| s.tick(now, cfg, &mut self.dress, &self.screens)).min()
    }

    pub fn forget(&mut self, alive: impl Fn(Wid) -> bool) {
        self.dress.radii.retain(|w, _| alive(*w));
    }

    /// Draw the borders of the windows on one monitor.
    pub fn borders(&mut self, mon: u32, list: &[(Wid, Rect, bool)], cfg: &Config, motion: Option<Motion>) {
        let Some(s) = self.stages.get_mut(&mon) else { return };
        s.focus = list.iter().find(|l| l.2).map(|l| l.0);
        if cfg.border <= 0.0 && cfg.dim <= 0.0 {
            return at_once(|| s.rings.of.clear());
        }
        let gone: Vec<Wid> = s.rings.of.keys().copied().filter(|w| !list.iter().any(|l| l.0 == *w)).collect();
        let quick = motion.map(|_| cfg.border_fade);
        at_once(|| {
            for w in gone {
                let mut r = s.rings.of.remove(&w).expect("listed");
                if let (Some(sc), Some(_)) = (&mut s.scene, motion) {
                    if sc.after.iter().any(|a| a.wid == w) {
                        r.base.fade(0.0, quick); // Only covered by another window.
                    } else {
                        r.leave(cfg, s.mon.frame);
                    }
                    sc.leaving.push(r);
                }
            }
            for &(wid, rect, active) in list {
                let radius = self.dress.radius(wid);
                let new = !s.rings.of.contains_key(&wid);
                let from = s.scene.as_mut().and_then(|sc| sc.entering.remove(&wid));
                let r = s.rings.of.entry(wid).or_insert_with(|| Ring::new(cfg.border));
                if new {
                    s.rings.layer.add(&r.base);
                    if let Some(from) = from {
                        r.shape(from, radius, cfg.border, None);
                    }
                    if s.scene.as_ref().is_some_and(|sc| sc.incoming.is_none() && sc.fresh.contains(&wid)) {
                        r.held = true;
                        r.base.opacity(0.0);
                    } else if motion.is_some() {
                        r.base.opacity(0.0);
                        r.base.fade(1.0, quick);
                    }
                }
                r.shape(rect, radius, cfg.border, motion.filter(|_| !new || from.is_some()));
                if r.paint.is_none_or(|p| p.active != active) {
                    r.paint(active, cfg, motion.is_some());
                }
            }
        });
    }

    pub fn clear(&mut self) {
        self.stages.values_mut().for_each(Stage::clear);
    }
}

impl Stage {
    fn new(mon: Monitor) -> Stage {
        let w = msg!(Id; ffi::class(c"NSWindow"), c"alloc");
        let w = msg!(Id; w, c"initWithContentRect:styleMask:backing:defer:", Rect = Rect::new(0.0, 0.0, 1.0, 1.0), u64 = 0, u64 = 2, bool = false);
        msg!((); w, c"setReleasedWhenClosed:", bool = false);
        msg!((); w, c"setOpaque:", bool = false);
        msg!((); w, c"setBackgroundColor:", Id = msg!(Id; ffi::class(c"NSColor"), c"clearColor"));
        msg!((); w, c"setHasShadow:", bool = false);
        msg!((); w, c"setIgnoresMouseEvents:", bool = true);
        msg!((); w, c"setLevel:", i64 = LEVEL);
        msg!((); w, c"setAnimationBehavior:", i64 = 2);
        // On every Space, hidden in Mission Control, skipped by window cycling, never over a full-screen app.
        msg!((); w, c"setCollectionBehavior:", u64 = 1 | 1 << 3 | 1 << 6 | 1 << 9);
        let root = Layer::new();
        let view = msg!(Id; w, c"contentView");
        msg!((); view, c"setLayer:", Id = root.id());
        msg!((); view, c"setWantsLayer:", bool = true);
        let s = at_once(|| {
            let ring_plane = Layer::plane();
            let s = Stage {
                mon,
                window: w,
                scene_layer: Layer::new(),
                backdrop_layer: Layer::new(),
                plane: Layer::plane(),
                rings: Rings::new(&ring_plane),
                ring_layer: Layer::new(),
                ring_plane,
                backdrop: None,
                focus: None,
                scene: None,
            };
            // It fades as one picture, or the wallpaper would shine through the windows.
            msg!((); s.scene_layer.id(), c"setAllowsGroupOpacity:", bool = true);
            s.scene_layer.hidden(true);
            s.scene_layer.add(&s.backdrop_layer);
            s.scene_layer.add(&s.plane);
            root.add(&s.scene_layer);
            s.ring_layer.add(&s.ring_plane);
            root.add(&s.ring_layer);
            s
        });
        std::mem::forget(root); // Owned by the view; dropping would detach it.
        s
    }

    /// Match the monitor. Layers below use global coordinates, shifted here once.
    fn fit(&self, primary_height: f64) {
        let f = self.mon.frame;
        msg!((); self.window, c"setFrame:display:", Rect = Rect::new(f.x, primary_height - f.bottom(), f.w, f.h), bool = false);
        let scale = msg!(f64; self.window, c"backingScaleFactor");
        at_once(|| {
            for l in [&self.scene_layer, &self.ring_layer] {
                // y grows downward. (On the view's own layer AppKit undoes this.)
                msg!((); l.id(), c"setGeometryFlipped:", bool = true);
                // Bounds that start at the monitor's origin: children are placed in global points.
                msg!((); l.id(), c"setBounds:", Rect = f);
                msg!((); l.id(), c"setAnchorPoint:", Point = Point::default());
                msg!((); l.id(), c"setPosition:", Point = Point::default());
                msg!((); l.id(), c"setContentsScale:", f64 = scale);
            }
            self.scene_layer.clip();
            self.backdrop_layer.frame(f);
        });
        msg!((); self.window, c"orderFrontRegardless");
    }

    /// Set up the stage: wallpaper and pictures of the windows as they are. `flush` to show it.
    fn open(&mut self, ws: &(String, Spot), shown: &[Shown], dress: &mut Dress, screens: &[Rect]) -> bool {
        if self.scene.as_ref().is_some_and(|x| x.lifting) {
            self.clear();
        }
        if self.scene.is_some() {
            return true;
        }
        // After a pause, widgets may have changed.
        if self.backdrop.as_ref().is_none_or(|b| b.taken.elapsed() > Duration::from_secs(60)) {
            self.photograph_backdrop();
        }
        let Some(shots) = self.shoot(shown, screens) else { return false };
        let Some(b) = &self.backdrop else { return false };
        let now = Instant::now();
        let mut group = Group { ws: ws.0.clone(), at: ws.1, slot: Point::default(), layer: Layer::plane(), snaps: vec![], rings: None };
        at_once(|| {
            self.plane.add(&group.layer);
            fill(&mut group, shots, dress, self.focus);
            self.backdrop_layer.picture(&b.picture, Rect::new(0.0, 0.0, 1.0, 1.0));
            self.scene_layer.opacity(1.0);
            self.scene_layer.hidden(false);
        });
        self.scene = Some(Scene {
            groups: vec![group],
            camera: Point::default(),
            waiting: HashSet::new(),
            began: now,
            ends: now,
            incoming: None,
            after: vec![],
            later: vec![],
            before: vec![],
            fresh: HashSet::new(),
            entering: HashMap::new(),
            leaving: vec![],
            stale: false,
            refresh: None,
            hold: None,
            lifting: false,
        });
        true
    }

    /// New windows are already on screen, where their apps put them. Take them from there: under
    /// the stage they would vanish, only to come back a moment later. One that opened out of sight,
    /// behind others or in the corner, is not among these; it enters with the `open` animation.
    fn arrivals(&mut self, c: &Change, screens: &[Rect]) -> Vec<Shot> {
        // While a workspace is about to come in, the stage still shows the one before it.
        if c.fresh.is_empty() || self.scene.as_ref().is_some_and(|sc| sc.incoming.is_some()) {
            return vec![];
        }
        let all = ffi::on_screen_windows();
        let visible = |a: &Shown| {
            let i = all.iter().position(|w| w.id == a.wid)?;
            let (rect, half) = (all[i].frame, all[i].frame.w * all[i].frame.h / 2.0);
            let ahead = all[..i].iter().filter(|w| c.before.iter().any(|b| b.wid == w.id));
            let covered: f64 = ahead.map(|w| w.frame.overlap(&rect)).sum();
            (rect.overlap(&self.mon.frame) > half && covered < half).then_some(Shown { rect, ..*a })
        };
        let new: Vec<Shown> = c.after.iter().filter(|a| c.fresh.contains(&a.wid)).filter_map(visible).collect();
        if new.is_empty() {
            return vec![];
        }
        if self.backdrop.is_none() {
            self.photograph_backdrop();
        }
        self.shoot(&new, screens).unwrap_or_default()
    }

    /// Put new windows on the open stage, on top of the others.
    fn enter(&mut self, new: &[Shot], after: &[Shown], dress: &mut Dress) {
        let (focus, sc) = (self.focus, self.scene.as_mut().expect("open"));
        let group = sc.groups.last_mut().expect("a scene has a group");
        at_once(|| {
            for shot in new {
                if group.snaps.iter().any(|s| s.wid == shot.wid) {
                    continue;
                }
                let s = Snap::new(shot, dress, focus);
                let to = after.iter().find(|a| a.wid == shot.wid).map_or(shot.rect, |a| a.rect);
                s.layer.extend(ffi::image_width(&shot.picture) * shot.part.w / shot.rect.w, shot.rect, to);
                s.z(group.snaps.len());
                group.layer.add(&s.shadow);
                group.layer.add(&s.layer);
                group.snaps.push(s);
                sc.entering.insert(shot.wid, shot.rect);
            }
        });
    }

    fn photograph_backdrop(&mut self) {
        let f = self.mon.frame;
        // Everything on this monitor that is far below ordinary windows. The wallpaper fills it, so the
        // picture is as large as the monitor.
        let mut desk = ffi::on_screen_windows();
        desk.retain(|w| w.layer < -1000 && w.frame.union(&f).near(&f, 1.0));
        let ids: Vec<u32> = desk.iter().map(|w| w.id).collect();
        let picture = if desk.iter().any(|w| w.frame.near(&f, 1.0)) { ffi::capture(&ids) } else { None };
        self.backdrop = picture.map(|picture| Backdrop { ids, picture, taken: Instant::now() });
    }

    /// Photograph windows, given bottom to top, as they look on screen: all in one picture, because
    /// each takes over 10 ms. Where one covers another, both get the pixels of the upper one.
    fn shoot(&self, list: &[Shown], screens: &[Rect]) -> Option<Vec<Shot>> {
        let found: Vec<(Wid, Rect)> = list.iter().filter_map(|s| Some((s.wid, ffi::window_bounds(s.wid).filter(|r| r.overlap(&self.mon.frame) > 4.0)?))).collect();
        if found.is_empty() {
            return Some(vec![]);
        }
        // With the wallpaper below them, the window server blurs it behind translucent windows as it
        // does on screen. Alone, such a window comes out gray.
        let ids: Vec<u32> = found.iter().rev().map(|f| f.0).chain(self.backdrop.as_ref()?.ids.iter().copied()).collect();
        // Pictures end where the screens do.
        let parts = found.iter().flat_map(|(_, r)| screens.iter().filter(|s| s.overlap(r) > 0.0).map(|s| r.common(s)));
        let all = parts.fold(self.mon.frame, |a, r| a.union(&r));
        let picture = ffi::capture(&ids)?;
        let part = |r: Rect| Rect::new((r.x - all.x) / all.w, (r.y - all.y) / all.h, r.w / all.w, r.h / all.h);
        Some(found.into_iter().map(|(wid, rect)| Shot { wid, rect, picture: picture.clone(), part: part(rect) }).collect())
    }

    /// Photograph windows that do not cover each other, without the ones that cover them.
    fn shoot_clear(&self, set: &[Wid], list: &[Shown], screens: &[Rect]) -> Vec<Shot> {
        let on_top = |i: usize, o: &Shown| list[..i].iter().any(|s| set.contains(&s.wid) && s.rect.overlap(&o.rect) > 0.0);
        let rest: Vec<Shown> = list.iter().enumerate().filter(|(i, o)| !on_top(*i, o)).map(|(_, o)| *o).collect();
        let mut shots = self.shoot(&rest, screens).unwrap_or_default();
        shots.retain(|s| set.contains(&s.wid));
        shots
    }

    fn clear(&mut self) {
        at_once(|| {
            self.scene = None;
            self.scene_layer.hidden(true);
            self.plane.still();
            self.plane.place(Point::default());
            // The same place in other words, so the borders can finish what they are doing.
            self.ring_plane.place(Point::default());
            self.rings.layer.place(Point::default());
            self.rings.layer.hidden(false);
        });
    }

    /// Bring in the next workspace, which is in place under the stage.
    fn slide(&mut self, sc: &mut Scene, (ws, at, after): (String, Spot, Vec<Shown>), cfg: &Config, dress: &mut Dress, screens: &[Rect]) {
        let (motion, style) = cfg.workspaces;
        let shots = self.shoot(&after, screens).unwrap_or_default();
        trace(|| format!("slide starts {:?} after the command", sc.began.elapsed()));
        let step = style.step(sc.groups.last().expect("a scene has a group").at, at);
        sc.camera = Point { x: sc.camera.x + step.x, y: sc.camera.y + step.y };
        let slot = sc.camera;
        let f = self.mon.frame;
        let offset = |p: Point, k: f64| Point { x: p.x * k * style.travel * f.w, y: p.y * k * style.travel * f.h };
        // How much of a screen lies between two slots.
        let apart = |a: Point, b: Point| (a.x - b.x).abs().max((a.y - b.y).abs());
        at_once(|| {
            // Only now, with its new pictures ready, may the old ones of this workspace go.
            let known = sc.groups.iter().position(|g| g.ws == ws && apart(g.slot, slot) < 0.01).map(|i| sc.groups.remove(i));
            sc.groups.retain(|g| g.ws != ws);
            let mut g = known.unwrap_or_else(|| {
                let layer = Layer::plane();
                layer.place(offset(slot, 1.0));
                layer.opacity(if style.fade { 0.0 } else { 1.0 });
                self.plane.add(&layer);
                Group { ws, at, slot, layer, snaps: vec![], rings: None }
            });
            g.snaps.clear();
            g.rings = None;
            fill(&mut g, shots, dress, self.focus);
            self.rings.layer.place(offset(slot, 1.0));
            self.rings.layer.hidden(false);
            for plane in [&self.plane, &self.ring_plane] {
                plane.place(offset(slot, -1.0));
                plane.displaced(offset(step, 1.0), motion);
            }
            // After a few quick turns, one that was left earlier may be in the way of the next.
            for o in sc.groups.iter_mut().filter(|o| style.fade || apart(o.slot, slot) < 0.99) {
                o.layer.fade(0.0, Some(motion));
                if !style.fade {
                    o.rings = None; // It would show through: borders are above all pictures.
                }
                o.rings.iter().for_each(|r| r.layer.fade(0.0, Some(motion)));
            }
            self.rings.layer.opacity(g.layer.opacity_now());
            g.layer.fade(1.0, Some(motion));
            self.rings.layer.fade(1.0, Some(motion));
            sc.groups.push(g);
        });
        flush();
        let far = offset(step, 1.0);
        let lands = motion.lands(far.x.abs().max(far.y.abs())).max(if style.fade { motion.lands(100.0) } else { 0.0 });
        let now = Instant::now();
        sc.ends = now + Duration::from_secs_f64(lands);
        sc.fresh.clear();
        sc.refresh = sc.stale.then(|| now + REDRAW * 2);
    }

    /// The apps have redrawn: swap in new pictures, and let new windows enter.
    fn refresh(&mut self, sc: &mut Scene, cfg: &Config, dress: &mut Dress, screens: &[Rect]) {
        sc.stale = false;
        let fresh = std::mem::take(&mut sc.fresh);
        let mut shots = self.shoot(&sc.after, screens).unwrap_or_default();
        // A window that is mostly covered keeps its old picture; nobody will notice.
        let hidden = |s: &Shot| covers(&sc.after, s.wid).map(|c| c.w * c.h).fold(0.0, f64::max);
        let partly: Vec<Wid> = shots.iter().filter(|s| (0.001..0.5).contains(&hidden(s))).map(|s| s.wid).collect();
        shots.retain(|s| hidden(s) < 0.001 || fresh.contains(&s.wid) && !partly.contains(&s.wid));
        for set in apart(&sc.after, &partly) {
            shots.extend(self.shoot_clear(&set, &sc.after, screens));
        }
        let (now, frame) = (Instant::now(), self.mon.frame);
        let Some(g) = sc.groups.last_mut() else { return };
        at_once(|| {
            for shot in shots {
                if let Some(s) = g.snaps.iter_mut().find(|s| s.wid == shot.wid) {
                    s.layer.blend(BLEND);
                    s.layer.picture(&shot.picture, shot.part);
                    if !s.rect.near(&shot.rect, 1.0) {
                        s.glide(shot.rect, Some(cfg.windows));
                    }
                    continue;
                }
                let mut s = Snap::new(&shot, dress, self.focus);
                s.z(sc.after.iter().position(|a| a.wid == shot.wid).unwrap_or(0));
                g.layer.add(&s.shadow);
                g.layer.add(&s.layer);
                if fresh.contains(&shot.wid) {
                    let (motion, style) = cfg.open;
                    let from = style.outside(shot.rect, frame);
                    s.glide(from, None);
                    s.glide(shot.rect, Some(motion));
                    s.fade(0.0, None);
                    s.fade(1.0, Some(cfg.fade));
                    // Its border comes with it.
                    if let Some(r) = self.rings.of.get_mut(&shot.wid) {
                        let (to, radius) = (r.rect, r.radius);
                        r.held = false;
                        r.shape(style.outside(to, frame), radius, cfg.border, None);
                        r.shape(to, radius, cfg.border, Some(motion));
                        r.base.fade(1.0, Some(cfg.fade));
                    }
                    let (a, b) = (from.center(), shot.rect.center());
                    let far = (a.x - b.x).abs().max((a.y - b.y).abs()) + (from.w - shot.rect.w).abs().max((from.h - shot.rect.h).abs());
                    sc.ends = sc.ends.max(now + Duration::from_secs_f64(motion.lands(far).max(cfg.fade.secs)));
                }
                g.snaps.push(s);
            }
        });
    }

    fn tick(&mut self, now: Instant, cfg: &Config, dress: &mut Dress, screens: &[Rect]) -> Option<Instant> {
        let mut sc = self.scene.take()?;
        if sc.lifting {
            if now < sc.ends {
                let at = sc.ends;
                self.scene = Some(sc);
                return Some(at);
            }
            self.scene = Some(sc); // So that it goes in the same step as everything else.
            self.clear();
            // Off the critical path: keep the picture of the desktop reasonably current.
            if self.backdrop.as_ref().is_none_or(|b| b.taken.elapsed() > Duration::from_secs(30)) {
                self.photograph_backdrop();
            }
            return None;
        }
        let settled = sc.waiting.is_empty();
        // Apps answer before the window server has moved their windows, so ask the server.
        let ready = |i: &(String, Spot, Vec<Shown>)| settled && in_place(&i.2) || now >= sc.began + PATIENCE;
        if let Some(next) = sc.incoming.take_if(|i| ready(i)) {
            self.slide(&mut sc, next, cfg, dress, screens);
        }
        if sc.incoming.is_none() && sc.refresh.is_none() && settled && (sc.stale || !sc.fresh.is_empty()) {
            sc.refresh = Some(now + REDRAW);
        }
        if sc.refresh.take_if(|t| *t <= now).is_some() {
            self.refresh(&mut sc, cfg, dress, screens);
        }

        let idle = sc.incoming.is_none() && sc.refresh.is_none() && settled;
        let ends = sc.hold.map_or(sc.ends, |h| h.max(sc.ends));
        let next = if now >= sc.began + LIMIT || now >= ends && idle && in_place(&sc.after) {
            sc.lifting = true;
            sc.ends = now + Duration::from_secs_f64(LIFT.secs);
            at_once(|| {
                self.scene_layer.fade(0.0, Some(LIFT));
                for r in self.rings.of.values_mut() {
                    if std::mem::take(&mut r.held) {
                        r.base.fade(1.0, Some(LIFT));
                    }
                    if r.tucked {
                        r.tuck(false);
                    }
                }
                sc.groups.iter_mut().flat_map(|g| &mut g.snaps).for_each(|s| s.rim = None);
            });
            sc.ends
        } else if sc.incoming.is_some() {
            if settled { now + Duration::from_millis(2) } else { sc.began + PATIENCE }
        } else if let Some(r) = sc.refresh {
            r
        } else if now < ends {
            ends
        } else if settled {
            now + Duration::from_millis(4)
        } else {
            sc.began + LIMIT
        };
        self.scene = Some(sc);
        Some(next)
    }
}

/// A picture and the part of it that shows one window.
struct Shot {
    wid: Wid,
    rect: Rect,
    picture: Cf,
    part: Rect,
}

impl Snap {
    fn new(shot: &Shot, dress: &mut Dress, focus: Option<Wid>) -> Snap {
        let (layer, shadow) = (Layer::new(), Layer::new());
        layer.picture(&shot.picture, shot.part);
        // The picture has the wallpaper in its corners.
        layer.radius(dress.radius(shot.wid));
        layer.clip();
        msg!((); shadow.id(), c"setContentsScale:", f64 = 0.5);
        msg!((); shadow.id(), c"setContentsCenter:", Rect = Rect::new(0.5, 0.5, 0.0, 0.0));
        let mut s = Snap { wid: shot.wid, layer, shadow, rim: None, lit: None, rect: shot.rect, leaving: false };
        s.glide(shot.rect, None);
        s.light(focus == Some(shot.wid), dress, None);
        s
    }
}

/// Put the windows of a workspace on the stage, bottom to top.
fn fill(g: &mut Group, shots: Vec<Shot>, dress: &mut Dress, focus: Option<Wid>) {
    for (i, shot) in shots.iter().enumerate() {
        let s = Snap::new(shot, dress, focus);
        s.z(i);
        g.layer.add(&s.shadow);
        g.layer.add(&s.layer);
        g.snaps.push(s);
    }
}

/// The parts of a window that the ones above it cover, as fractions of its size.
fn covers(list: &[Shown], wid: Wid) -> impl Iterator<Item = Rect> {
    let i = list.iter().position(|s| s.wid == wid).unwrap_or(list.len());
    let r = list.get(i).map_or(Rect::default(), |s| s.rect);
    list.iter().skip(i + 1).filter(move |o| o.rect.overlap(&r) > 0.0).map(move |o| {
        let c = o.rect.common(&r);
        Rect::new((c.x - r.x) / r.w, (c.y - r.y) / r.h, c.w / r.w, c.h / r.h)
    })
}

/// Whether a change shows more of a window than could be seen of it before. A few points do not
/// count: every step through an accordion moves its windows a little.
fn uncovered(before: &[Shown], after: &[Shown], wid: Wid) -> bool {
    let still: Vec<Rect> = covers(after, wid).map(|c| c.grow(0.05)).collect();
    covers(before, wid).any(|b| !still.iter().any(|a| a.x <= b.x && a.y <= b.y && a.right() >= b.right() && a.bottom() >= b.bottom()))
}

/// Sort windows into as few sets as it takes for none to overlap another in its set.
fn apart(list: &[Shown], wids: &[Wid]) -> Vec<Vec<Wid>> {
    let at = |w: Wid| list.iter().find(|s| s.wid == w).map_or(Rect::default(), |s| s.rect);
    let mut sets: Vec<Vec<Wid>> = vec![];
    for &w in wids {
        match sets.iter_mut().find(|s| s.iter().all(|o| at(*o).overlap(&at(w)) == 0.0)) {
            Some(s) => s.push(w),
            None => sets.push(vec![w]),
        }
    }
    sets
}

/// Whether the real windows have arrived where they were sent.
fn in_place(list: &[Shown]) -> bool {
    list.iter().all(|s| ffi::window_bounds(s.wid).is_none_or(|r| r.near(&s.rect, 2.0)))
}

/// Timings, with TILESCAPE_TRACE set.
fn trace(s: impl FnOnce() -> String) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("TILESCAPE_TRACE").is_some()) {
        eprintln!("tilescape: {}", s());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gradient_turns() {
        let (a, b) = ([0.0; 4], [1.0; 4]);
        let first = |turns: f64| gradient([a, b], turns).map(|c| (c[0] * 100.0).round() / 100.0);
        assert_eq!(first(0.0), [0.0, 0.5, 0.5, 1.0]);
        assert_eq!(first(0.25), [0.5, 0.0, 1.0, 0.5]);
        assert_eq!(first(0.5), [1.0, 0.5, 0.5, 0.0]);
        assert_eq!(first(1.0), first(0.0));
        // Straight down: the top is one color and the bottom the other.
        assert_eq!(first(0.125), [0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn only_windows_that_come_out_need_their_own_picture() {
        let at = |wid: Wid, x: f64, w: f64| Shown { wid, rect: Rect::new(x, 0.0, w, 800.0), mon: 1, float: false };
        let out = |b: &[Shown], a: &[Shown]| a.iter().map(|s| s.wid).filter(|w| uncovered(b, a, *w)).collect::<Vec<_>>();
        // Side by side, and swapped.
        assert!(out(&[at(1, 0.0, 500.0), at(2, 500.0, 500.0)], &[at(2, 0.0, 500.0), at(1, 500.0, 500.0)]).is_empty());
        // One step through an accordion: 2 comes to the front, 1 stays covered.
        let (b, a) = ([at(1, 0.0, 940.0), at(2, 30.0, 940.0), at(3, 60.0, 940.0)], [at(1, 0.0, 970.0), at(3, 30.0, 970.0), at(2, 15.0, 970.0)]);
        assert_eq!(out(&b, &a), [2]);
        // A tile slides out from under a floating window.
        assert_eq!(out(&[at(1, 0.0, 500.0), at(9, 100.0, 200.0)], &[at(1, 500.0, 500.0), at(9, 100.0, 200.0)]), [1]);
        assert!(out(&[at(1, 0.0, 500.0), at(9, 100.0, 200.0)], &[at(1, 0.0, 500.0), at(9, 100.0, 200.0)]).is_empty());
        // Leaving full screen: one picture serves all the tiles below. An accordion needs one each.
        let below = [at(1, 0.0, 500.0), at(2, 500.0, 500.0), at(3, 0.0, 1000.0)];
        assert_eq!(out(&below, &[at(1, 0.0, 400.0), at(2, 400.0, 300.0), at(3, 700.0, 300.0)]), [1, 2]);
        assert_eq!(apart(&below, &[2, 1]), [[2, 1]]);
        assert_eq!(apart(&b, &[1, 2]), [[1], [2]]);
    }
}
