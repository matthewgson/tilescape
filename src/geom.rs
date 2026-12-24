//! Points, rectangles and directions. All coordinates are global screen points with the origin at
//! the top left of the main display and y growing downward (the Accessibility convention).

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn right(&self) -> f64 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }
    pub fn center(&self) -> Point {
        Point { x: self.x + self.w / 2.0, y: self.y + self.h / 2.0 }
    }
    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.x < self.right() && p.y >= self.y && p.y < self.bottom()
    }
    /// Shared area of two rectangles.
    pub fn overlap(&self, o: &Rect) -> f64 {
        let w = self.right().min(o.right()) - self.x.max(o.x);
        let h = self.bottom().min(o.bottom()) - self.y.max(o.y);
        if w > 0.0 && h > 0.0 { w * h } else { 0.0 }
    }
    pub fn union(&self, o: &Rect) -> Rect {
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Rect::new(x, y, self.right().max(o.right()) - x, self.bottom().max(o.bottom()) - y)
    }
    /// The part shared with `o`, which it must overlap.
    pub fn common(&self, o: &Rect) -> Rect {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        Rect::new(x, y, self.right().min(o.right()) - x, self.bottom().min(o.bottom()) - y)
    }
    /// Equal within `tol` points on every side.
    pub fn near(&self, o: &Rect, tol: f64) -> bool {
        self.same_origin(o, tol) && self.same_size(o, tol)
    }
    pub fn same_origin(&self, o: &Rect, tol: f64) -> bool {
        (self.x - o.x).abs() <= tol && (self.y - o.y).abs() <= tol
    }
    pub fn same_size(&self, o: &Rect, tol: f64) -> bool {
        (self.w - o.w).abs() <= tol && (self.h - o.h).abs() <= tol
    }
    pub fn grow(&self, by: f64) -> Rect {
        Rect::new(self.x - by, self.y - by, self.w + 2.0 * by, self.h + 2.0 * by)
    }
    pub fn offset(&self, dx: f64, dy: f64) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.w, self.h)
    }
    /// Scaled around its center.
    pub fn scale(&self, k: f64) -> Rect {
        let (w, h) = (self.w * k, self.h * k);
        Rect::new(self.x + (self.w - w) / 2.0, self.y + (self.h - h) / 2.0, w, h)
    }
    /// Moved the least distance that puts it inside `area` (top left wins if it cannot fit).
    pub fn clamp_into(&self, area: &Rect) -> Rect {
        let x = self.x.min(area.right() - self.w).max(area.x);
        let y = self.y.min(area.bottom() - self.h).max(area.y);
        Rect::new(x, y, self.w, self.h)
    }
    pub fn lerp(&self, to: &Rect, t: f64) -> Rect {
        let f = |a: f64, b: f64| a + (b - a) * t;
        Rect::new(f(self.x, to.x), f(self.y, to.y), f(self.w, to.w), f(self.h, to.h))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    H,
    V,
}

impl Axis {
    pub fn flip(self) -> Axis {
        if self == Axis::H { Axis::V } else { Axis::H }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Left,
    Down,
    Up,
    Right,
}

impl Dir {
    pub fn axis(self) -> Axis {
        if matches!(self, Dir::Left | Dir::Right) { Axis::H } else { Axis::V }
    }
    /// Toward larger coordinates (right, down).
    pub fn forward(self) -> bool {
        matches!(self, Dir::Right | Dir::Down)
    }
    pub fn parse(s: &str) -> Option<Dir> {
        Some(match s {
            "left" => Dir::Left,
            "down" => Dir::Down,
            "up" => Dir::Up,
            "right" => Dir::Right,
            _ => return None,
        })
    }
    /// How far `to` lies from `from` in this direction; `None` if it is not that way.
    pub fn distance(self, from: Point, to: Point) -> Option<f64> {
        let (dx, dy) = (to.x - from.x, to.y - from.y);
        let (along, across) = match self {
            Dir::Left => (-dx, dy),
            Dir::Right => (dx, dy),
            Dir::Up => (-dy, dx),
            Dir::Down => (dy, dx),
        };
        (along > 1.0).then(|| along + across.abs() * 2.0)
    }
}
