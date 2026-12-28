//! Curves and styles of animations. Pure math; Core Animation plays the same curves on the GPU.

use crate::geom::{Dir, Point, Rect};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Curve {
    /// Two control points of a cubic curve from (0, 0) to (1, 1): x1, y1, x2, y2.
    Bezier([f32; 4]),
    /// A mass of 1 on a spring. More stiffness is faster; less damping bounces more.
    Spring { stiffness: f64, damping: f64 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Motion {
    pub secs: f64,
    pub curve: Curve,
}

impl Motion {
    pub const fn bezier(secs: f64, points: [f32; 4]) -> Motion {
        Motion { secs, curve: Curve::Bezier(points) }
    }

    /// A spring takes as long as it needs: here, until it is within 1/2000 of the way.
    pub fn spring(stiffness: f64, damping: f64) -> Motion {
        let mut m = Motion { secs: 5.0, curve: Curve::Spring { stiffness, damping } };
        m.secs = m.lands(2000.0);
        m
    }

    /// How much of the way is done after `t` seconds. Springs go a little past 1 and come back.
    pub fn at(&self, t: f64) -> f64 {
        match self.curve {
            _ if t >= self.secs => 1.0,
            _ if t <= 0.0 => 0.0,
            Curve::Bezier(points) => bezier(points, t / self.secs),
            Curve::Spring { stiffness, damping } => {
                let (rate, slow) = (stiffness.sqrt(), damping / 2.0);
                let left = if (rate - slow).abs() < 1e-6 * rate {
                    (-slow * t).exp() * (1.0 + slow * t)
                } else if slow < rate {
                    let turn = (rate * rate - slow * slow).sqrt();
                    let (sin, cos) = (turn * t).sin_cos();
                    (-slow * t).exp() * (cos + slow / turn * sin)
                } else {
                    let root = (slow * slow - rate * rate).sqrt();
                    let (a, b) = (root - slow, -root - slow);
                    (a * (b * t).exp() - b * (a * t).exp()) / (a - b)
                };
                1.0 - left
            }
        }
    }

    /// When a movement over this many points is over for the eye: less than one point is left.
    pub fn lands(&self, points: f64) -> f64 {
        const STEP: f64 = 0.004;
        let mut t = self.secs;
        while t > STEP && ((1.0 - self.at(t - STEP)) * points).abs() < 1.0 {
            t -= STEP;
        }
        if points < 1.0 { 0.0 } else { t }
    }
}

fn bezier([x1, y1, x2, y2]: [f32; 4], t: f64) -> f64 {
    let at = |a: f32, b: f32, s: f64| 3.0 * f64::from(a) * s * (1.0 - s).powi(2) + 3.0 * f64::from(b) * s * s * (1.0 - s) + s.powi(3);
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..24 {
        let mid = (lo + hi) / 2.0;
        if at(x1, x2, mid) < t { lo = mid } else { hi = mid }
    }
    at(y1, y2, lo)
}

/// How a window appears, and in reverse how it leaves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Entry {
    /// Grow from this part of its size.
    Pop(f64),
    /// Slide in from an edge of the screen, by default the nearest.
    Slide(Option<Dir>),
    /// Unfold from its horizontal middle line.
    Gnome,
}

impl Entry {
    /// The frame from which a window grows or slides to `r`.
    pub fn outside(self, r: Rect, mon: Rect) -> Rect {
        match self {
            Entry::Pop(k) => r.scale(k),
            Entry::Gnome => Rect::new(r.x, r.center().y, r.w, 1.0),
            Entry::Slide(edge) => {
                let c = r.center();
                let gaps = [(c.y - mon.y, Dir::Up), (mon.right() - c.x, Dir::Right), (mon.bottom() - c.y, Dir::Down), (c.x - mon.x, Dir::Left)];
                let nearest = gaps.into_iter().min_by(|a, b| a.0.total_cmp(&b.0)).expect("four edges").1;
                match edge.unwrap_or(nearest) {
                    Dir::Left => Rect { x: mon.x - r.w, ..r },
                    Dir::Right => Rect { x: mon.right(), ..r },
                    Dir::Up => Rect { y: mon.y - r.h, ..r },
                    Dir::Down => Rect { y: mon.bottom(), ..r },
                }
            }
        }
    }
}

/// Where a workspace is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    /// In the order of workspaces.
    pub order: usize,
    /// On the keyboard: the column and row of its key.
    pub key: Option<Point>,
}

/// Which way the view moves from one workspace to another.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Way {
    /// Later workspaces are on the right.
    Across,
    /// Later workspaces are below.
    Down,
    /// As the finger does, in a straight line from key to key.
    Keys,
}

/// How one workspace replaces another.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Switch {
    pub way: Way,
    pub fade: bool,
    /// How far they move, in screens.
    pub travel: f64,
}

impl Switch {
    /// Where the next workspace is, seen from the one before: always one screen away, however far
    /// apart the keys are, so that every switch is as quick as any other.
    pub fn step(&self, from: Spot, to: Spot) -> Point {
        let next = if to.order > from.order { 1.0 } else { -1.0 };
        match (self.way, from.key, to.key) {
            (Way::Down, ..) => Point { x: 0.0, y: next },
            (Way::Keys, Some(a), Some(b)) if a != b => {
                let (x, y) = (b.x - a.x, b.y - a.y);
                let far = x.abs().max(y.abs());
                Point { x: x / far, y: y / far }
            }
            _ => Point { x: next, y: 0.0 },
        }
    }
}

/// Whether the gradient of the focused border turns.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Turn {
    Off,
    /// Once around when a window gets the focus.
    Once,
    Loop,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bezier_curves() {
        for c in [[0.23, 1.0, 0.32, 1.0], [0.0, 0.0, 1.0, 1.0], [0.05, 0.9, 0.1, 1.05]] {
            assert!(bezier(c, 0.0).abs() < 1e-3 && (bezier(c, 1.0) - 1.0).abs() < 1e-3);
        }
        assert!((bezier([0.0, 0.0, 1.0, 1.0], 0.5) - 0.5).abs() < 1e-3);
        assert!(bezier([0.23, 1.0, 0.32, 1.0], 0.25) > 0.7, "starts fast");
    }

    /// Against small steps of the equation of motion: bouncy, critical and slow springs.
    #[test]
    fn springs_obey_physics() {
        for (stiffness, damping) in [(238.1191, 24.21279333), (600.0, 39.0), (100.0, 5.0), (400.0, 40.0), (400.0, 60.0)] {
            let m = Motion::spring(stiffness, damping);
            let (mut x, mut v, dt) = (0.0, 0.0, 1e-5);
            for i in 0..(m.secs.min(1.0) / dt) as usize {
                let t = i as f64 * dt;
                if i % 5000 == 0 {
                    assert!((m.at(t) - x).abs() < 1e-3, "{stiffness}/{damping} at {t}: {} and {x}", m.at(t));
                }
                v += (stiffness * (1.0 - x) - damping * v) * dt;
                x += v * dt;
            }
        }
    }

    /// The reason for additive animations: springs that start in the middle of one another add up to
    /// one spring that was redirected and kept its speed.
    #[test]
    fn springs_add_up_to_a_redirected_spring() {
        let (stiffness, damping, dt, turn) = (600.0, 39.0, 1e-5, 0.06);
        let m = Motion::spring(stiffness, damping);
        // Go from 0 toward 100, and after `turn` seconds toward -40 instead.
        let (mut x, mut v, mut goal) = (0.0, 0.0, 100.0);
        for i in 0..30_000 {
            let t = i as f64 * dt;
            if t >= turn {
                goal = -40.0;
            }
            if i % 1000 == 0 {
                let first = (0.0 - 100.0) * (1.0 - m.at(t));
                let second = if t >= turn { (100.0 - -40.0) * (1.0 - m.at(t - turn)) } else { 0.0 };
                assert!((goal + first + second - x).abs() < 0.2, "at {t}: {} and {x}", goal + first + second);
            }
            v += (stiffness * (goal - x) - damping * v) * dt;
            x += v * dt;
        }
    }

    #[test]
    fn landing_depends_on_the_distance() {
        let m = Motion::spring(600.0, 39.0);
        assert!(m.lands(0.5) == 0.0 && m.lands(20.0) < m.lands(1700.0) && m.lands(1700.0) <= m.secs);
        assert!(m.secs < 0.45, "{}", m.secs);
        let b = Motion::bezier(0.24, [0.23, 1.0, 0.32, 1.0]);
        assert!(b.lands(850.0) < 0.21 && Motion::bezier(0.0, [0.0; 4]).lands(100.0) == 0.0);
    }

    #[test]
    fn workspaces_lie_like_their_keys() {
        let spot = |order, x, y| Spot { order, key: Some(Point { x, y }) };
        let (one, q, r, v) = (spot(0, 1.0, 0.0), spot(25, 1.0, 1.0), spot(26, 4.0, 1.0), spot(30, 4.0, 3.0));
        let keys = Switch { way: Way::Keys, fade: false, travel: 1.0 };
        let step = |a, b| (keys.step(a, b).x, keys.step(a, b).y);
        assert_eq!((step(one, q), step(q, one)), ((0.0, 1.0), (0.0, -1.0)), "up and down");
        assert_eq!((step(q, r), step(r, q)), ((1.0, 0.0), (-1.0, 0.0)), "across, one screen for three keys");
        assert_eq!((step(one, v), step(v, one)), ((1.0, 1.0), (-1.0, -1.0)), "from corner to corner");
        assert_eq!(step(q, v), (1.0, 2.0 / 3.0));
        // Without a key, or with the same one, the order decides.
        let web = Spot { order: 40, key: None };
        assert_eq!((step(q, web), step(web, q), step(q, Spot { order: 2, ..q })), ((1.0, 0.0), (-1.0, 0.0), (-1.0, 0.0)));
        assert_eq!(Switch { way: Way::Across, ..keys }.step(one, q), Point { x: 1.0, y: 0.0 });
        assert_eq!(Switch { way: Way::Down, ..keys }.step(r, q), Point { x: 0.0, y: -1.0 });
    }

    #[test]
    fn windows_come_from_the_nearest_edge() {
        let mon = Rect::new(100.0, 0.0, 1000.0, 800.0);
        let r = Rect::new(150.0, 200.0, 300.0, 400.0);
        assert_eq!(Entry::Slide(None).outside(r, mon), Rect::new(-200.0, 200.0, 300.0, 400.0));
        assert_eq!(Entry::Slide(Some(Dir::Down)).outside(r, mon).y, 800.0);
        assert_eq!(Entry::Pop(0.5).outside(r, mon), Rect::new(225.0, 300.0, 150.0, 200.0));
    }
}
