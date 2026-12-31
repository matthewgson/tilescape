//! The tiling tree of one workspace: i3-style nested containers. Pure data, no macOS calls.
//!
//! Windows that are minimized, hidden or in native full screen stay in the tree, marked `absent`.
//! They take no space, and come back exactly where they were.

use crate::geom::{Axis, Dir, Rect};
use std::collections::{HashMap, HashSet};

pub type Wid = u32;
type Nid = usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Tiles,
    Accordion,
}

/// Where a new window goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Insert {
    /// Beside the focused window, taking an equal share of the row (AeroSpace, i3).
    Even,
    /// Splitting the focused window along its longer side (Hyprland's dwindle).
    Dwindle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dimension {
    Smart,
    SmartOpposite,
    Width,
    Height,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Amount {
    By(f64),
    To(f64),
}

/// The smallest share of a row a window can be resized to, in points.
const MIN_TILE: f64 = 80.0;

#[derive(Clone, Debug)]
enum Kind {
    Win(Wid),
    Con { axis: Axis, layout: Layout, kids: Vec<Nid> },
}

#[derive(Clone, Debug)]
struct Node {
    parent: Option<Nid>,
    /// Share of the parent, relative to its siblings.
    weight: f64,
    /// When this node was last focused; the highest among siblings is the most recent.
    stamp: u64,
    /// Where the last layout put it.
    rect: Rect,
    kind: Kind,
}

#[derive(Clone, Debug)]
pub struct Tree {
    nodes: Vec<Option<Node>>,
    root: Nid,
    clock: u64,
    absent: HashSet<Wid>,
}

pub struct Spacing {
    pub inner_h: f64,
    pub inner_v: f64,
    pub accordion: f64,
}

impl Tree {
    pub fn new(axis: Axis, layout: Layout) -> Tree {
        let root = Node { parent: None, weight: 1.0, stamp: 0, rect: Rect::default(), kind: Kind::Con { axis, layout, kids: vec![] } };
        Tree { nodes: vec![Some(root)], root: 0, clock: 0, absent: HashSet::new() }
    }

    // --- Node access ------------------------------------------------------------------------

    fn n(&self, id: Nid) -> &Node {
        self.nodes[id].as_ref().expect("live node")
    }
    fn m(&mut self, id: Nid) -> &mut Node {
        self.nodes[id].as_mut().expect("live node")
    }
    fn alloc(&mut self, node: Node) -> Nid {
        match self.nodes.iter().position(Option::is_none) {
            Some(i) => {
                self.nodes[i] = Some(node);
                i
            }
            None => {
                self.nodes.push(Some(node));
                self.nodes.len() - 1
            }
        }
    }
    fn container(&mut self, axis: Axis, layout: Layout) -> Nid {
        self.alloc(Node { parent: None, weight: 1.0, stamp: 0, rect: Rect::default(), kind: Kind::Con { axis, layout, kids: vec![] } })
    }
    fn kids(&self, id: Nid) -> &[Nid] {
        if let Kind::Con { kids, .. } = &self.n(id).kind { kids } else { &[] }
    }
    fn kids_mut(&mut self, id: Nid) -> &mut Vec<Nid> {
        match &mut self.m(id).kind {
            Kind::Con { kids, .. } => kids,
            Kind::Win(_) => unreachable!("windows have no children"),
        }
    }
    fn axis(&self, id: Nid) -> Axis {
        if let Kind::Con { axis, .. } = self.n(id).kind { axis } else { Axis::H }
    }
    fn layout_of(&self, id: Nid) -> Option<Layout> {
        if let Kind::Con { layout, .. } = self.n(id).kind { Some(layout) } else { None }
    }
    fn index(&self, id: Nid) -> usize {
        let p = self.n(id).parent.expect("has a parent");
        self.kids(p).iter().position(|&k| k == id).expect("listed by its parent")
    }
    fn find(&self, wid: Wid) -> Option<Nid> {
        self.nodes.iter().position(|n| matches!(n, Some(Node { kind: Kind::Win(w), .. }) if *w == wid))
    }
    /// Has at least one window on screen.
    fn present(&self, id: Nid) -> bool {
        match &self.n(id).kind {
            Kind::Win(w) => !self.absent.contains(w),
            Kind::Con { kids, .. } => kids.iter().any(|&k| self.present(k)),
        }
    }
    fn present_kids(&self, id: Nid) -> Vec<Nid> {
        self.kids(id).iter().copied().filter(|&k| self.present(k)).collect()
    }
    fn recent_kid(&self, id: Nid) -> Option<Nid> {
        self.present_kids(id).into_iter().max_by_key(|&k| self.n(k).stamp)
    }

    fn detach(&mut self, id: Nid) {
        if let Some(p) = self.m(id).parent.take() {
            self.kids_mut(p).retain(|&k| k != id);
        }
    }
    /// Add `id` under `parent`. Without a weight it gets an average share.
    fn attach(&mut self, id: Nid, parent: Nid, at: usize, weight: Option<f64>) {
        let w = weight.unwrap_or_else(|| {
            let k = self.kids(parent);
            if k.is_empty() { 1.0 } else { k.iter().map(|&k| self.n(k).weight).sum::<f64>() / k.len() as f64 }
        });
        let node = self.m(id);
        node.parent = Some(parent);
        node.weight = w;
        let kids = self.kids_mut(parent);
        kids.insert(at.min(kids.len()), id);
    }
    /// Put a new container in `id`'s place, with `id` as its only child.
    fn wrap(&mut self, id: Nid, axis: Axis) -> Nid {
        let (parent, at) = (self.n(id).parent.expect("not the root"), self.index(id));
        let (weight, stamp) = (self.n(id).weight, self.n(id).stamp);
        let con = self.container(axis, Layout::Tiles);
        self.m(con).stamp = stamp;
        self.detach(id);
        self.attach(con, parent, at, Some(weight));
        self.attach(id, con, 0, Some(1.0));
        con
    }

    // --- Queries ----------------------------------------------------------------------------

    pub fn contains(&self, wid: Wid) -> bool {
        self.find(wid).is_some()
    }
    /// Every window, left to right, absent ones included.
    pub fn windows(&self) -> Vec<Wid> {
        let mut out = vec![];
        self.collect(self.root, &mut out);
        out
    }
    /// Windows that take up space, left to right.
    pub fn present_windows(&self) -> Vec<Wid> {
        self.windows().into_iter().filter(|w| !self.absent.contains(w)).collect()
    }
    fn collect(&self, id: Nid, out: &mut Vec<Wid>) {
        match &self.n(id).kind {
            Kind::Win(w) => out.push(*w),
            Kind::Con { kids, .. } => kids.iter().for_each(|&k| self.collect(k, out)),
        }
    }
    pub fn recent(&self) -> Option<Wid> {
        let mut at = self.root;
        loop {
            match self.n(at).kind {
                Kind::Win(w) => return Some(w),
                Kind::Con { .. } => at = self.recent_kid(at)?,
            }
        }
    }
    /// The layout of the container holding `wid`, or of the root.
    pub fn layout_at(&self, wid: Option<Wid>) -> (Layout, Axis) {
        let id = wid.and_then(|w| self.find(w)).and_then(|n| self.n(n).parent).unwrap_or(self.root);
        (self.layout_of(id).unwrap_or(Layout::Tiles), self.axis(id))
    }
    pub fn rect(&self, wid: Wid) -> Option<Rect> {
        self.find(wid).map(|n| self.n(n).rect)
    }

    // --- Changes ----------------------------------------------------------------------------

    /// Mark `wid` as the most recently focused, along with every container around it.
    pub fn touch(&mut self, wid: Wid) {
        self.clock += 1;
        let (now, mut at) = (self.clock, self.find(wid));
        while let Some(id) = at {
            self.m(id).stamp = now;
            at = self.n(id).parent;
        }
    }

    pub fn set_absent(&mut self, wid: Wid, absent: bool) {
        if absent {
            self.absent.insert(wid);
        } else {
            self.absent.remove(&wid);
        }
    }

    pub fn insert(&mut self, wid: Wid, how: Insert) {
        if self.contains(wid) {
            return;
        }
        let beside = self.recent().and_then(|w| self.find(w));
        let id = self.alloc(Node { parent: None, weight: 1.0, stamp: 0, rect: Rect::default(), kind: Kind::Win(wid) });
        let Some(b) = beside else {
            let end = self.kids(self.root).len();
            return self.attach(id, self.root, end, None);
        };
        let parent = self.n(b).parent.expect("windows have parents");
        if how == Insert::Dwindle && self.layout_of(parent) == Some(Layout::Tiles) && self.present_kids(parent).len() > 1 {
            let r = self.n(b).rect;
            let along = if r.w >= r.h { Axis::H } else { Axis::V };
            if along != self.axis(parent) {
                let con = self.wrap(b, along);
                return self.attach(id, con, 1, Some(1.0));
            }
            let half = self.n(b).weight / 2.0;
            self.m(b).weight = half;
            let at = self.index(b) + 1;
            return self.attach(id, parent, at, Some(half));
        }
        let at = self.index(b) + 1;
        self.attach(id, parent, at, None);
    }

    pub fn remove(&mut self, wid: Wid) -> bool {
        let Some(id) = self.find(wid) else { return false };
        self.detach(id);
        self.nodes[id] = None;
        self.absent.remove(&wid);
        self.normalize();
        true
    }

    /// Give `old`'s place to `new` (a native tab came to the front).
    pub fn replace(&mut self, old: Wid, new: Wid) -> bool {
        let Some(id) = self.find(old) else { return false };
        self.absent.remove(&old);
        self.m(id).kind = Kind::Win(new);
        true
    }

    pub fn swap(&mut self, a: Wid, b: Wid) {
        if let (Some(x), Some(y)) = (self.find(a), self.find(b)) {
            self.m(x).kind = Kind::Win(b);
            self.m(y).kind = Kind::Win(a);
        }
    }

    /// Drop empty containers, unwrap containers with one child, and make nested containers
    /// alternate direction (AeroSpace's two normalizations, always on).
    fn normalize(&mut self) {
        self.flatten(self.root);
        while let [only] = *self.kids(self.root) {
            let Kind::Con { axis, layout, kids } = self.n(only).kind.clone() else { break };
            for &k in &kids {
                self.m(k).parent = Some(self.root);
            }
            self.nodes[only] = None;
            self.m(self.root).kind = Kind::Con { axis, layout, kids };
        }
        self.alternate(self.root);
    }
    fn flatten(&mut self, id: Nid) {
        for k in self.kids(id).to_vec() {
            if matches!(self.n(k).kind, Kind::Win(_)) {
                continue;
            }
            self.flatten(k);
            match *self.kids(k) {
                [] => {
                    self.detach(k);
                    self.nodes[k] = None;
                }
                [only] => {
                    let (at, weight) = (self.index(k), self.n(k).weight);
                    self.detach(only);
                    self.detach(k);
                    self.nodes[k] = None;
                    self.attach(only, id, at, Some(weight));
                }
                _ => {}
            }
        }
    }
    fn alternate(&mut self, id: Nid) {
        let axis = self.axis(id);
        for k in self.kids(id).to_vec() {
            if let Kind::Con { axis: a, .. } = &mut self.m(k).kind {
                *a = axis.flip();
                self.alternate(k);
            }
        }
    }

    // --- Directional commands ---------------------------------------------------------------

    /// The nearest neighbor in `dir`: climbs until a container along that axis has one.
    fn neighbor(&self, from: Nid, dir: Dir) -> Option<Nid> {
        let mut at = from;
        while let Some(p) = self.n(at).parent {
            if self.axis(p) == dir.axis() {
                let i = self.index(at);
                let kids = self.kids(p);
                let hit = if dir.forward() {
                    kids[i + 1..].iter().find(|&&k| self.present(k))
                } else {
                    kids[..i].iter().rev().find(|&&k| self.present(k))
                };
                if hit.is_some() {
                    return hit.copied();
                }
            }
            at = p;
        }
        None
    }

    /// The window focus lands on when moving from `wid` in `dir`.
    pub fn look(&self, wid: Wid, dir: Dir) -> Option<Wid> {
        let mut at = self.neighbor(self.find(wid)?, dir)?;
        loop {
            match self.n(at).kind {
                Kind::Win(w) => return Some(w),
                Kind::Con { axis, .. } if axis == dir.axis() => {
                    let kids = self.present_kids(at);
                    at = *if dir.forward() { kids.first() } else { kids.last() }?;
                }
                Kind::Con { .. } => at = self.recent_kid(at)?,
            }
        }
    }

    /// Put the detached node `id` inside `con`, on the side it came from.
    fn enter(&mut self, id: Nid, con: Nid, dir: Dir) {
        let mut at = con;
        loop {
            if matches!(self.n(at).kind, Kind::Win(_)) {
                let (p, i) = (self.n(at).parent.expect("has a parent"), self.index(at));
                return self.attach(id, p, i + 1, None);
            }
            if self.axis(at) == dir.axis() {
                let end = if dir.forward() { 0 } else { self.kids(at).len() };
                return self.attach(id, at, end, None);
            }
            at = self.recent_kid(at).unwrap_or_else(|| self.kids(at)[0]);
        }
    }

    pub fn shift(&mut self, wid: Wid, dir: Dir) -> bool {
        let Some(id) = self.find(wid) else { return false };
        if self.present_windows().len() < 2 {
            return false;
        }
        let parent = self.n(id).parent.expect("has a parent");
        let i = self.index(id);
        let step = if self.axis(parent) == dir.axis() {
            let kids = self.kids(parent);
            let near = |j: &usize| self.present(kids[*j]);
            if dir.forward() { (i + 1..kids.len()).find(near) } else { (0..i).rev().find(near) }
        } else {
            None
        };
        if let Some(j) = step {
            let sibling = self.kids(parent)[j];
            if matches!(self.n(sibling).kind, Kind::Win(_)) {
                let kids = self.kids_mut(parent);
                kids.remove(i);
                kids.insert(j, id);
            } else {
                self.detach(id);
                self.enter(id, sibling, dir);
            }
        } else {
            // Leave this container: next to the first ancestor that sits in a row along `dir`.
            let mut at = parent;
            loop {
                match self.n(at).parent {
                    Some(p) if self.axis(p) == dir.axis() => {
                        let j = self.index(at) + usize::from(dir.forward());
                        self.detach(id);
                        self.attach(id, p, j, None);
                        break;
                    }
                    Some(p) => at = p,
                    None => {
                        // At the edge of the workspace: split it in two along `dir`.
                        self.detach(id);
                        let (old, new) = (self.root, self.container(dir.axis(), Layout::Tiles));
                        self.root = new;
                        self.attach(old, new, 0, Some(1.0));
                        self.attach(id, new, usize::from(dir.forward()), Some(1.0));
                        break;
                    }
                }
            }
        }
        self.normalize();
        self.touch(wid);
        true
    }

    /// Nest `wid` together with its neighbor in `dir`.
    pub fn join(&mut self, wid: Wid, dir: Dir) -> bool {
        let Some(id) = self.find(wid) else { return false };
        let Some(other) = self.neighbor(id, dir) else { return false };
        self.detach(id);
        if matches!(self.n(other).kind, Kind::Win(_)) {
            let p = self.n(other).parent.expect("has a parent");
            let con = self.wrap(other, self.axis(p).flip());
            self.attach(id, con, usize::from(!dir.forward()), Some(1.0));
        } else {
            self.enter(id, other, dir);
        }
        self.normalize();
        self.touch(wid);
        true
    }

    pub fn set_layout(&mut self, wid: Option<Wid>, layout: Option<Layout>, axis: Option<Axis>) {
        let id = wid.and_then(|w| self.find(w)).and_then(|n| self.n(n).parent).unwrap_or(self.root);
        if let Kind::Con { layout: l, axis: a, .. } = &mut self.m(id).kind {
            *l = layout.unwrap_or(*l);
            *a = axis.unwrap_or(*a);
        }
        // Directions alternate from the root down, so turning a nested container turns the rest.
        if let Some(mut want) = axis {
            let mut at = id;
            while let Some(p) = self.n(at).parent {
                want = want.flip();
                at = p;
            }
            if let Kind::Con { axis: a, .. } = &mut self.m(at).kind {
                *a = want;
            }
        }
        self.normalize();
    }

    /// One flat row again.
    pub fn flatten_all(&mut self) {
        let (wins, recent) = (self.windows(), self.recent());
        let absent = std::mem::take(&mut self.absent);
        *self = Tree::new(self.axis(self.root), Layout::Tiles);
        for w in wins {
            let end = self.kids(self.root).len();
            let id = self.alloc(Node { parent: None, weight: 1.0, stamp: 0, rect: Rect::default(), kind: Kind::Win(w) });
            self.attach(id, self.root, end, Some(1.0));
        }
        self.absent = absent;
        recent.inspect(|&w| self.touch(w));
    }

    pub fn balance(&mut self) {
        self.nodes.iter_mut().flatten().for_each(|n| n.weight = 1.0);
    }

    // --- Sizes ------------------------------------------------------------------------------

    fn extent(&self, id: Nid, axis: Axis) -> f64 {
        let r = self.n(id).rect;
        if axis == Axis::H { r.w } else { r.h }
    }

    /// The node to resize and its container: the closest one in a tiled row along the dimension.
    fn resizable(&self, wid: Wid, dim: Dimension) -> Option<(Nid, Nid)> {
        let rows = |axis: Option<Axis>| {
            let mut at = self.find(wid)?;
            while let Some(p) = self.n(at).parent {
                let fits = axis.is_none_or(|a| a == self.axis(p));
                if fits && self.layout_of(p) == Some(Layout::Tiles) && self.present_kids(p).len() > 1 {
                    return Some((at, p));
                }
                at = p;
            }
            None
        };
        match dim {
            Dimension::Smart => rows(None),
            Dimension::Width => rows(Some(Axis::H)),
            Dimension::Height => rows(Some(Axis::V)),
            Dimension::SmartOpposite => rows(Some(self.axis(rows(None)?.1).flip())),
        }
    }

    pub fn resize(&mut self, wid: Wid, dim: Dimension, amount: Amount) -> bool {
        let Some((node, parent)) = self.resizable(wid, dim) else { return false };
        let axis = self.axis(parent);
        let kids = self.present_kids(parent);
        let sizes: Vec<f64> = kids.iter().map(|&k| self.extent(k, axis).max(1.0)).collect();
        let at = kids.iter().position(|&k| k == node).expect("present");
        let total: f64 = sizes.iter().sum();
        let others = total - sizes[at];
        let want = match amount {
            Amount::By(d) => sizes[at] + d,
            Amount::To(s) => s,
        };
        let new = want.min(total - MIN_TILE * (kids.len() - 1) as f64).max(MIN_TILE.min(total / 2.0));
        let now: Vec<f64> = sizes.iter().enumerate().map(|(i, s)| if i == at { new } else { s / others * (total - new) }).collect();
        self.weigh(parent, &kids, &now);
        true
    }

    /// Give the present `kids` of `parent` new weights. The absent ones keep their share for when they return.
    fn weigh(&mut self, parent: Nid, kids: &[Nid], now: &[f64]) {
        let was: f64 = kids.iter().map(|&k| self.n(k).weight).sum();
        let scale = now.iter().sum::<f64>() / was;
        for k in self.kids(parent).to_vec() {
            self.m(k).weight = match kids.iter().position(|&p| p == k) {
                Some(i) => now[i],
                None => self.n(k).weight * scale,
            };
        }
    }

    /// Follow a mouse resize: move the shared edges of `wid` to where `now` puts them.
    pub fn drag_edges(&mut self, wid: Wid, now: Rect) {
        let Some(id) = self.find(wid) else { return };
        let was = self.n(id).rect;
        let edges = [
            (Dir::Left, was.x - now.x),
            (Dir::Right, now.right() - was.right()),
            (Dir::Up, was.y - now.y),
            (Dir::Down, now.bottom() - was.bottom()),
        ];
        for (dir, grow) in edges {
            if grow.abs() < 1.0 {
                continue;
            }
            // The row where this edge touches a neighbor.
            let mut at = id;
            while let Some(p) = self.n(at).parent {
                let kids = self.present_kids(p);
                let i = kids.iter().position(|&k| k == at).unwrap_or(0);
                let j = if dir.forward() { i + 1 } else { i.wrapping_sub(1) };
                if self.axis(p) == dir.axis() && self.layout_of(p) == Some(Layout::Tiles) && j < kids.len() {
                    let sizes: Vec<f64> = kids.iter().map(|&k| self.extent(k, dir.axis()).max(1.0)).collect();
                    let grow = grow.min(sizes[j] - MIN_TILE).max(MIN_TILE - sizes[i]);
                    let d = |n: usize| if n == i { grow } else if n == j { -grow } else { 0.0 };
                    let now: Vec<f64> = sizes.iter().enumerate().map(|(n, s)| (s + d(n)).max(1.0)).collect();
                    self.weigh(p, &kids, &now);
                    break;
                }
                at = p;
            }
        }
    }

    // --- Layout -----------------------------------------------------------------------------

    /// The least room `id` needs along `axis`, from the minimum sizes learned per window.
    fn need(&self, id: Nid, axis: Axis, sp: &Spacing, mins: &HashMap<Wid, (f64, f64)>) -> f64 {
        match self.n(id).kind {
            Kind::Win(w) => mins.get(&w).map_or(1.0, |m| if axis == Axis::H { m.0 } else { m.1 }).max(1.0),
            Kind::Con { axis: a, layout, .. } => {
                let kids = self.present_kids(id);
                let each = kids.iter().map(|&k| self.need(k, axis, sp, mins));
                if a == axis && layout == Layout::Tiles {
                    let gap = if axis == Axis::H { sp.inner_h } else { sp.inner_v };
                    each.sum::<f64>() + gap * kids.len().saturating_sub(1) as f64
                } else {
                    each.fold(1.0, f64::max)
                }
            }
        }
    }

    /// Place every present window inside `area`.
    pub fn arrange(&mut self, area: Rect, sp: &Spacing, mins: &HashMap<Wid, (f64, f64)>) -> Vec<(Wid, Rect)> {
        let mut out = vec![];
        self.place(self.root, area, sp, mins, &mut out);
        out
    }

    fn place(&mut self, id: Nid, area: Rect, sp: &Spacing, mins: &HashMap<Wid, (f64, f64)>, out: &mut Vec<(Wid, Rect)>) {
        self.m(id).rect = area;
        let (axis, layout) = match self.n(id).kind {
            Kind::Win(w) => return out.push((w, area)),
            Kind::Con { axis, layout, .. } => (axis, layout),
        };
        let kids = self.present_kids(id);
        if kids.is_empty() {
            return;
        }
        let (start, room) = if axis == Axis::H { (area.x, area.w) } else { (area.y, area.h) };
        let slice = |from: f64, to: f64| match axis {
            Axis::H => Rect::new(from, area.y, to - from, area.h),
            Axis::V => Rect::new(area.x, from, area.w, to - from),
        };
        if layout == Layout::Accordion {
            let recent = self.recent_kid(id).and_then(|r| kids.iter().position(|&k| k == r)).unwrap_or(0);
            let (last, p) = (kids.len() - 1, sp.accordion.min((room - 1.0).max(0.0) / 2.0));
            for (i, &k) in kids.iter().enumerate() {
                let (before, after) = match i {
                    0 if last == 0 => (0.0, 0.0),
                    0 => (0.0, p),
                    _ if i == last => (p, 0.0),
                    _ if i + 1 == recent => (0.0, 2.0 * p),
                    _ if i == recent + 1 => (2.0 * p, 0.0),
                    _ => (p, p),
                };
                self.place(k, slice(start + before, start + room - after), sp, mins, out);
            }
            return;
        }
        let gap = if axis == Axis::H { sp.inner_h } else { sp.inner_v };
        let room = (room - gap * (kids.len() - 1) as f64).max(kids.len() as f64);
        let weights: Vec<f64> = kids.iter().map(|&k| self.n(k).weight.max(1e-6)).collect();
        let needs: Vec<f64> = kids.iter().map(|&k| self.need(k, axis, sp, mins)).collect();
        let mut edge = start;
        for (&k, size) in kids.iter().zip(shares(room, &weights, &needs)) {
            // Round edges, not sizes, so rounding never opens or closes a gap.
            self.place(k, slice(edge.round(), (edge + size).round()), sp, mins, out);
            edge += size + gap;
        }
    }

    // --- Saving -----------------------------------------------------------------------------

    /// One-line text form, e.g. `h[12:1 v[13:1 14:2]:1]`.
    pub fn save(&self) -> String {
        let mut s = String::new();
        self.write(self.root, &mut s);
        s
    }
    fn write(&self, id: Nid, s: &mut String) {
        match &self.n(id).kind {
            Kind::Win(w) => s.push_str(&w.to_string()),
            Kind::Con { axis, layout, kids } => {
                s.push(match (axis, layout) {
                    (Axis::H, Layout::Tiles) => 'h',
                    (Axis::V, Layout::Tiles) => 'v',
                    (Axis::H, Layout::Accordion) => 'H',
                    (Axis::V, Layout::Accordion) => 'V',
                });
                s.push('[');
                for (i, &k) in kids.iter().enumerate() {
                    if i > 0 {
                        s.push(' ');
                    }
                    self.write(k, s);
                    s.push_str(&format!(":{:.4}", self.n(k).weight));
                }
                s.push(']');
            }
        }
    }

    pub fn load(text: &str) -> Option<Tree> {
        let mut t = Tree::new(Axis::H, Layout::Tiles);
        let mut rest = text.trim();
        let root = t.read(&mut rest, 0)?;
        if !rest.is_empty() || matches!(t.n(root).kind, Kind::Win(_)) {
            return None;
        }
        t.nodes[t.root] = None;
        t.root = root;
        let mut ids = t.windows();
        ids.sort_unstable();
        let unique = ids.windows(2).all(|p| p[0] != p[1]);
        t.normalize();
        unique.then_some(t)
    }
    fn read(&mut self, s: &mut &str, depth: usize) -> Option<Nid> {
        let c = s.chars().next().filter(|_| depth < 64)?;
        if c.is_ascii_digit() {
            let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
            let w = s[..end].parse().ok()?;
            *s = &s[end..];
            return Some(self.alloc(Node { parent: None, weight: 1.0, stamp: 0, rect: Rect::default(), kind: Kind::Win(w) }));
        }
        let axis = if c.eq_ignore_ascii_case(&'h') { Axis::H } else { Axis::V };
        let layout = if c.is_ascii_uppercase() { Layout::Accordion } else { Layout::Tiles };
        let con = self.container(axis, layout);
        *s = s.get(1..)?.strip_prefix('[')?;
        loop {
            if let Some(r) = s.strip_prefix(']') {
                *s = r;
                return Some(con);
            }
            let kid = self.read(s, depth + 1)?;
            *s = s.strip_prefix(':')?;
            let end = s.find([' ', ']'])?;
            let weight = s[..end].parse::<f64>().ok().filter(|w| w.is_finite() && *w > 0.0)?;
            *s = s[end..].trim_start_matches(' ');
            let n = self.kids(con).len();
            self.attach(kid, con, n, Some(weight));
        }
    }

    #[cfg(test)]
    pub fn check(&self) {
        fn walk(t: &Tree, id: Nid, seen: &mut usize) {
            *seen += 1;
            for &k in t.kids(id) {
                assert_eq!(t.n(k).parent, Some(id));
                assert!(t.n(k).weight > 0.0 && t.n(k).weight.is_finite());
                if matches!(t.n(k).kind, Kind::Con { .. }) {
                    assert!(t.kids(k).len() > 1, "unflattened container in {}", t.save());
                    assert_eq!(t.axis(k), t.axis(id).flip());
                }
                walk(t, k, seen);
            }
        }
        let mut seen = 0;
        walk(self, self.root, &mut seen);
        assert_eq!(seen, self.nodes.iter().flatten().count(), "leaked nodes");
    }
}

/// Split `room` by weight, giving no one less than they need while there is enough to go around.
fn shares(room: f64, weights: &[f64], needs: &[f64]) -> Vec<f64> {
    let total_need: f64 = needs.iter().sum();
    if total_need >= room {
        // One point for each (`room` has that much), and the rest by need.
        let (n, more) = (needs.len() as f64, total_need - needs.len() as f64);
        return needs.iter().map(|need| 1.0 + if more > 0.0 { (need - 1.0) / more * (room - n) } else { 0.0 }).collect();
    }
    let mut fixed = vec![false; weights.len()];
    loop {
        let free: f64 = room - (0..needs.len()).filter(|&i| fixed[i]).map(|i| needs[i]).sum::<f64>();
        let sum: f64 = (0..weights.len()).filter(|&i| !fixed[i]).map(|i| weights[i]).sum();
        let size = |i: usize| if fixed[i] { needs[i] } else { weights[i] / sum * free };
        let short: Vec<usize> = (0..weights.len()).filter(|&i| !fixed[i] && size(i) < needs[i]).collect();
        if short.is_empty() {
            return (0..weights.len()).map(size).collect();
        }
        short.into_iter().for_each(|i| fixed[i] = true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect::new(0.0, 0.0, 1000.0, 600.0);
    const SP: Spacing = Spacing { inner_h: 10.0, inner_v: 10.0, accordion: 30.0 };

    fn tree(ids: &[Wid]) -> Tree {
        let mut t = Tree::new(Axis::H, Layout::Tiles);
        for &w in ids {
            t.insert(w, Insert::Even);
            t.touch(w);
        }
        t.arrange(AREA, &SP, &HashMap::new());
        t
    }
    fn rects(t: &mut Tree) -> HashMap<Wid, Rect> {
        t.arrange(AREA, &SP, &HashMap::new()).into_iter().collect()
    }

    #[test]
    fn equal_columns_with_gaps() {
        let r = rects(&mut tree(&[1, 2]));
        assert_eq!(r[&1], Rect::new(0.0, 0.0, 495.0, 600.0));
        assert_eq!(r[&2], Rect::new(505.0, 0.0, 495.0, 600.0));
    }

    #[test]
    fn new_window_goes_beside_the_focused_one() {
        let mut t = tree(&[1, 2, 3]);
        t.touch(1);
        t.insert(4, Insert::Even);
        assert_eq!(t.windows(), [1, 4, 2, 3]);
    }

    #[test]
    fn dwindle_spirals() {
        let mut t = Tree::new(Axis::H, Layout::Tiles);
        for w in 1..=4 {
            t.insert(w, Insert::Dwindle);
            t.touch(w);
            t.arrange(AREA, &SP, &HashMap::new());
            t.check();
        }
        let shape = t.save().replace(".0000", "").replace(".5000", "");
        assert!(shape.starts_with("h[1:1 v[2:1 "), "{shape}");
        assert_eq!(rects(&mut t)[&1], Rect::new(0.0, 0.0, 495.0, 600.0));
    }

    #[test]
    fn focus_moves_through_nested_containers() {
        let mut t = tree(&[1, 2, 3]);
        t.join(3, Dir::Left); // 1 | (2 over 3)
        assert_eq!(t.windows(), [1, 2, 3]);
        assert_eq!(t.look(1, Dir::Right), Some(3), "the most recent of the stack");
        assert_eq!(t.look(3, Dir::Up), Some(2));
        assert_eq!(t.look(2, Dir::Left), Some(1));
        assert_eq!(t.look(1, Dir::Left), None);
    }

    #[test]
    fn shift_swaps_enters_and_leaves() {
        let mut t = tree(&[1, 2, 3]);
        t.shift(1, Dir::Right);
        assert_eq!(t.windows(), [2, 1, 3]);
        t.join(3, Dir::Left); // 2 | (1 over 3)
        t.shift(2, Dir::Right); // joins the stack, after its most recent window
        assert_eq!(t.windows(), [1, 3, 2]);
        t.check();
        let mut t = tree(&[1, 2]);
        t.shift(2, Dir::Down); // splits the workspace
        let r = rects(&mut t);
        assert!(r[&2].y > r[&1].y && r[&1].w == 1000.0);
    }

    #[test]
    fn a_lone_window_does_not_flip_the_workspace() {
        let mut t = tree(&[1]);
        assert!(!t.shift(1, Dir::Down));
        assert_eq!(t.layout_at(None).1, Axis::H);
    }

    #[test]
    fn resize_moves_the_shared_edge_and_keeps_the_total() {
        let mut t = tree(&[1, 2, 3]);
        let before = rects(&mut t);
        t.resize(1, Dimension::Smart, Amount::By(50.0));
        let r = rects(&mut t);
        assert!((r[&1].w - before[&1].w - 50.0).abs() <= 1.0);
        assert!((r[&3].right() - 1000.0).abs() < 0.01);
        t.resize(1, Dimension::Smart, Amount::By(9999.0));
        assert!(rects(&mut t)[&2].w >= MIN_TILE - 1.0);
        assert!(!t.resize(1, Dimension::Height, Amount::By(50.0)));
    }

    #[test]
    fn dragging_an_edge_changes_only_the_two_windows_it_separates() {
        let mut t = tree(&[1, 2, 3]);
        let b = rects(&mut t);
        let mut now = b[&2];
        now.w += 40.0;
        t.drag_edges(2, now);
        let r = rects(&mut t);
        assert!(r[&1].near(&b[&1], 1.0));
        assert!((r[&2].w - b[&2].w - 40.0).abs() <= 1.0 && (b[&3].w - r[&3].w - 40.0).abs() <= 1.0);
    }

    #[test]
    fn absent_windows_return_to_their_place() {
        let mut t = tree(&[1, 2, 3]);
        t.resize(2, Dimension::Smart, Amount::By(100.0));
        let before = rects(&mut t);
        t.set_absent(2, true);
        assert_eq!(rects(&mut t).len(), 2);
        assert_eq!(t.look(1, Dir::Right), Some(3));
        t.set_absent(2, false);
        assert_eq!(rects(&mut t), before);
    }

    /// A minimized window comes back to a tile of a useful size, whatever was resized meanwhile.
    #[test]
    fn resizing_keeps_the_share_of_absent_windows() {
        for drag in [false, true] {
            let mut t = tree(&[1, 2, 3]);
            t.set_absent(2, true);
            let r = rects(&mut t)[&1];
            if drag {
                t.drag_edges(1, Rect { w: r.w + 100.0, ..r });
            } else {
                t.resize(1, Dimension::Smart, Amount::By(100.0));
            }
            assert!((rects(&mut t)[&1].w - r.w - 100.0).abs() <= 1.0);
            t.set_absent(2, false);
            let w = rects(&mut t)[&2].w;
            assert!((w - 980.0 / 3.0).abs() <= 1.0, "{w}");
        }
    }

    #[test]
    fn learned_minimum_sizes_are_honored() {
        let mut t = tree(&[1, 2]);
        let r: HashMap<_, _> = t.arrange(AREA, &SP, &HashMap::from([(2, (700.0, 10.0))])).into_iter().collect();
        assert_eq!((r[&1].w, r[&2].w), (290.0, 700.0));
    }

    #[test]
    fn every_window_gets_some_room() {
        // Two that need more than there is, and one that needs nothing.
        let mut t = tree(&[1, 2, 3]);
        let r = t.arrange(AREA, &SP, &HashMap::from([(1, (2000.0, 1.0)), (2, (2000.0, 1.0))]));
        assert!(r.iter().all(|r| r.1.w >= 1.0) && r[2].1.right() == 1000.0, "{r:?}");
        // The padding of an accordion is wider than its column.
        t.set_layout(None, Some(Layout::Accordion), None);
        t.touch(1);
        for w in [40.0, 61.0, 1.0] {
            let r = t.arrange(Rect { w, ..AREA }, &SP, &HashMap::new());
            assert!(r.iter().all(|r| r.1.w >= 1.0 && r.1.x >= 0.0 && r.1.right() <= w), "{r:?}");
        }
    }

    #[test]
    fn saves_and_loads() {
        let mut t = tree(&[1, 2, 3, 4]);
        t.join(4, Dir::Left);
        t.resize(1, Dimension::Width, Amount::By(80.0));
        let mut u = Tree::load(&t.save()).unwrap();
        assert_eq!(rects(&mut t), rects(&mut u));
        for bad in ["", "12", "h[1:1 1:1]", "h[1:0]", "h[1:1", "h[x:1]", "h[1:1]z"] {
            assert!(Tree::load(bad).is_none(), "{bad}");
        }
    }

    /// Thousands of random commands: the tree stays sound and tiles exactly fill the area.
    #[test]
    fn random_commands_never_break_the_layout() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut rnd = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let dirs = [Dir::Left, Dir::Down, Dir::Up, Dir::Right];
        for _ in 0..200 {
            let mut t = Tree::new(Axis::H, Layout::Tiles);
            let mut next = 1;
            for _ in 0..60 {
                let wins = t.present_windows();
                let pick = (!wins.is_empty()).then(|| wins[rnd(wins.len() as u64) as usize]);
                let dir = dirs[rnd(4) as usize];
                match (rnd(12), pick) {
                    (0..=2, _) if wins.len() < 9 => {
                        t.insert(next, if rnd(2) == 0 { Insert::Even } else { Insert::Dwindle });
                        next += 1;
                    }
                    (3, Some(w)) => drop(t.remove(w)),
                    (4, Some(w)) => drop(t.join(w, dir)),
                    (5 | 6, Some(w)) => drop(t.shift(w, dir)),
                    (7, Some(w)) => drop(t.resize(w, Dimension::Smart, Amount::By(rnd(400) as f64 - 200.0))),
                    (8, Some(w)) => t.set_absent(w, true),
                    (9, _) => t.windows().into_iter().for_each(|w| t.set_absent(w, false)),
                    (10, Some(w)) => t.set_layout(Some(w), None, Some(if rnd(2) == 0 { Axis::H } else { Axis::V })),
                    (_, Some(w)) => t.touch(w),
                    _ => {}
                }
                t.check();
                let r = t.arrange(AREA, &SP, &HashMap::new());
                assert_eq!(r.len(), t.present_windows().len());
                for (i, (_, a)) in r.iter().enumerate() {
                    assert!(a.w >= 1.0 && a.h >= 1.0 && a.x >= -0.01 && a.right() <= 1000.01 && a.bottom() <= 600.01, "{a:?}");
                    for (_, b) in &r[i + 1..] {
                        assert_eq!(a.overlap(b), 0.0, "{a:?} {b:?} in {}", t.save());
                    }
                }
                if let Some(u) = r.iter().map(|x| x.1).reduce(|a, b| a.union(&b)) {
                    assert!(u.near(&AREA, 0.01), "{u:?} in {}", t.save());
                }
            }
        }
    }
}
