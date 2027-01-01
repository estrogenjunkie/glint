//! Big ring: where you are in the middle, each ring outwards one folder deeper, every slice as wide
//! as its share. The drive's free space is the dashed empty part. A click on a folder goes in (the
//! slices grow out of the one clicked), a click on the middle goes up, to every drive in one ring at
//! last; a click on a file picks it for the card beside the ring.

use std::f32::consts::{PI, TAU};

use super::things::{inside, oklch, things_in, Is, Thing};
use crate::diskpage::diskspace::{Kind, Look, Node};
use crate::folder;
use crate::render::{Align, Renderer, RingPiece, TextStyle};
use crate::theme::{Color, Theme};
use crate::ui::{Point, Rect};

/// Rings shown at most.
const DEEP: usize = 5;
/// A slice narrower than this (radians) isn't drawn: a hair no one can click.
const THIN: f32 = 0.01;
/// How long going in or up takes to draw, in seconds.
const ZOOM_TIME: f64 = 0.32;
/// What the ring's sizes are measured against: a ring this many DIPs from middle to edge.
const FULL: f32 = 278.0;

/// A drive as the ring shows it: its numbers, and its look once it's scanned.
pub struct DriveIn<'a> {
    pub root: &'a str,
    pub name: &'a str,
    pub total: u64,
    pub free: u64,
    pub look: Option<&'a Look>,
}

#[derive(Clone, Debug)]
pub struct Slice {
    pub thing: Thing,
    /// The drive's free space, not something on it.
    pub free: bool,
    pub piece: RingPiece,
    depth: usize,
    /// Where the slice would end with the drive's free space in it.
    full_to: f32,
    pub color: Color,
}

/// One letter (or a whole word along a spoke) of a name on a slice.
struct Letter {
    text: String,
    at: Point,
    turn: f32,
    size: f32,
    bold: bool,
    /// On the free space: in the skin's own colours.
    muted: Option<bool>,
}

/// Where the ring is: every drive, or a folder ("" the drive itself) of one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Place {
    pub top: bool,
    pub drive: String,
    pub rel: String,
}

/// What the kept layout was made for.
#[derive(Clone, PartialEq, Default)]
pub struct Key {
    pub place: Place,
    /// Each drive: its look (by where it is), its free space.
    pub drives: Vec<(String, usize, u64)>,
    pub center: (f32, f32),
    pub radius: f32,
    pub font: u32,
}

#[derive(Default)]
pub struct Ring {
    pub slices: Vec<Slice>,
    letters: Vec<Letter>,
    pub key: Key,
    pub center: Point,
    /// The middle's radius, and a ring's thickness.
    pub hole: f32,
    thick: f32,
    /// Going from the last place to this one: where each slice comes from, and since when.
    from: Vec<RingPiece>,
    started: Option<f64>,
}

impl Ring {
    /// Lays the ring out for `key`, unless it is already. `now` starts the slices moving when the
    /// place changed (None: Windows' animations are off).
    pub fn lay_out(&mut self, r: &mut Renderer, key: Key, drives: &[DriveIn], now: Option<f64>) {
        if self.key == key {
            return;
        }
        let first = self.slices.is_empty();
        let old = std::mem::take(&mut self.slices);
        let (old_key, old_hole, old_thick) = (std::mem::replace(&mut self.key, key), self.hole, self.thick);
        let key = self.key.clone();
        self.center = Point::new(key.center.0, key.center.1);
        let radius = key.radius;
        let (slices, hole, thick) = slices(&key.place, drives, radius);
        self.slices = slices;
        (self.hole, self.thick) = (hole, thick);
        self.letters.clear();
        for i in 0..self.slices.len() {
            self.label(r, i);
        }
        self.from.clear();
        self.started = None;
        let Some(now) = now else { return };
        if first {
            // The first look at a drive opens like a fan.
            self.from = self.slices.iter().map(|s| RingPiece { from: 0.0, to: 0.0, ..s.piece }).collect();
        } else if old_key.place != key.place && old_key.radius == key.radius {
            self.from = grow_from(&old, &old_key.place, old_hole, old_thick, &self.slices, &key.place, radius);
        }
        if !self.from.is_empty() {
            self.started = Some(now);
        }
    }

    /// Whether the slices are still moving.
    pub fn moving(&self) -> bool {
        self.started.is_some()
    }

    /// Moves on to `now`; whether they're still moving after it.
    pub fn tick(&mut self, now: f64) -> bool {
        if self.started.is_some_and(|s| now - s >= ZOOM_TIME) {
            self.started = None;
        }
        self.started.is_some()
    }

    pub fn paint(&self, r: &mut Renderer, theme: &Theme, now: f64, hover: Option<usize>, pick: Option<&Thing>) {
        let line = theme.panel.with_alpha(1.0);
        let t = self.started.map(|s| {
            let t = ((now - s) / ZOOM_TIME).clamp(0.0, 1.0) as f32;
            1.0 - (1.0 - t).powi(3)
        });
        for (i, s) in self.slices.iter().enumerate() {
            let piece = match (t, self.from.get(i)) {
                (Some(t), Some(f)) => {
                    let go = |a: f32, b: f32| a + (b - a) * t;
                    RingPiece { from: go(f.from, s.piece.from), to: go(f.to, s.piece.to), inner: go(f.inner, s.piece.inner), outer: go(f.outer, s.piece.outer) }
                }
                _ => s.piece,
            };
            if s.free {
                r.ring_piece(self.center, piece, Some(theme.text.with_alpha(0.02)), Some((theme.muted.with_alpha(0.65), 1.2)), true);
            } else {
                r.ring_piece(self.center, piece, Some(s.color), Some((line, 1.6)), false);
            }
        }
        if t.is_some() {
            return;
        }
        for l in &self.letters {
            let color = match l.muted {
                None => Color::hex(0x15101f),
                Some(true) => theme.muted,
                Some(false) => theme.text_strong,
            };
            let mut style = TextStyle::new(color).size(l.size);
            if l.bold {
                style = style.semibold();
            }
            r.text_turned(&l.text, l.at, l.turn, &style);
        }
        // What's picked and what's under the mouse, over everything.
        let light = theme.text_strong;
        if let Some(s) = pick.and_then(|p| self.slices.iter().find(|s| !s.free && s.thing.same(p))) {
            r.ring_piece(self.center, s.piece, None, Some((light, 2.2)), false);
        }
        if let Some(s) = hover.and_then(|i| self.slices.get(i)).filter(|s| !s.free) {
            r.ring_piece(self.center, s.piece, Some(Color::rgba(255, 255, 255, 0.14)), Some((light, 1.4)), false);
        }
    }

    /// Puts slice `i`'s name on it, where it fits: bent along the ring with its size under it, or
    /// alone, or in two lines, or along a spoke.
    fn label(&mut self, r: &mut Renderer, i: usize) {
        let s = &self.slices[i];
        let (p, thick, radius) = (s.piece, self.thick, self.key.radius);
        let span = p.to - p.from;
        let mid = if span >= TAU - 0.001 { 0.0 } else { (p.from + p.to) / 2.0 };
        if s.free {
            let size = folder::format_size(s.thing.size);
            let w = r.measure(&size, &style(14.0, true)).max(30.0);
            let at = if span > 2.0 { (self.hole + radius) / 2.0 } else { radius - (w / 2.0 + 14.0).max(38.0) };
            if at < self.hole + 16.0 || at * (span / 2.0).min(PI / 2.0).sin() * 2.0 < w + 34.0 {
                return;
            }
            let c = RingPiece::at(self.center, at, mid);
            self.letters.push(Letter { text: size, at: Point::new(c.x, c.y - 8.0), turn: 0.0, size: 14.0, bold: true, muted: Some(false) });
            self.letters.push(Letter { text: "Free".into(), at: Point::new(c.x, c.y + 10.0), turn: 0.0, size: 12.5, bold: false, muted: Some(true) });
            return;
        }
        let name = s.thing.name.clone();
        // (Only a drive has a short name, its letter: "Program Files" is another folder than
        // "Program Files (x86)".)
        let short = if s.thing.is == Is::Drive { s.thing.drive[..2].to_string() } else { name.clone() };
        let names = [name, short];
        let size = folder::format_size(s.thing.size);
        let bold = s.thing.is != Is::File;
        let middle = self.hole + (s.depth as f32 - 0.5) * thick;
        // Upside down in the lower half: turned round, so it reads left to right.
        let flip = mid.cos() < -0.001;
        let long = span * (middle - 7.0) - 8.0;
        let big = if s.depth == 1 && thick > 38.0 { 13.5 } else { 12.0 };
        let up = |o: f32| middle + if flip { -o } else { o };
        if names.iter().all(|n| bends(n)) {
            for n in &names {
                if thick >= 34.0 && long >= width(r, n, big, bold).max(width(r, &size, 11.5, false)) {
                    self.bend(r, n, big, up(7.5), mid, flip, bold);
                    self.bend(r, &size, 11.5, up(-8.0), mid, flip, false);
                    return;
                }
            }
            if thick >= 16.0 {
                for n in &names {
                    if long >= width(r, n, 12.0, bold) {
                        return self.bend(r, n, 12.0, middle, mid, flip, bold);
                    }
                }
            }
            if let Some((a, b)) = names[0].rsplit_once(' ').filter(|_| thick >= 34.0) {
                if long >= width(r, a, 12.0, bold).max(width(r, b, 12.0, bold)) {
                    self.bend(r, a, 12.0, up(7.5), mid, flip, bold);
                    return self.bend(r, b, 12.0, up(-7.5), mid, flip, bold);
                }
            }
        }
        if span * (middle - thick / 4.0) < 16.0 {
            return;
        }
        for n in names {
            let with_size = format!("{n}  {size}");
            let text = if thick - 12.0 >= r.measure(&with_size, &style(12.0, bold)) { with_size } else { n };
            if thick - 7.0 >= r.measure(&text, &style(12.0, bold)) {
                let turn = if mid > PI { mid + PI / 2.0 } else { mid - PI / 2.0 };
                self.letters.push(Letter { text, at: RingPiece::at(self.center, middle, mid), turn, size: 12.0, bold, muted: None });
                return;
            }
        }
    }

    /// `text` along a circle, each letter in its own place and turned to it.
    #[allow(clippy::too_many_arguments)]
    fn bend(&mut self, r: &mut Renderer, text: &str, size: f32, radius: f32, mid: f32, flip: bool, bold: bool) {
        let mut along = -width(r, text, size, bold) / 2.0;
        for c in text.chars() {
            let letter = c.to_string();
            let w = r.measure(&letter, &style(size, bold));
            let q = (along + w / 2.0) / radius;
            let angle = if flip { mid - q } else { mid + q };
            along += w;
            if c != ' ' {
                self.letters.push(Letter { text: letter, at: RingPiece::at(self.center, radius, angle), turn: angle + if flip { PI } else { 0.0 }, size, bold, muted: None });
            }
        }
    }
}

fn style(size: f32, bold: bool) -> TextStyle {
    let s = TextStyle::new(Color::hex(0)).size(size).align(Align::Left);
    if bold { s.semibold() } else { s }
}

/// How long `text` is letter by letter, as `bend` places it.
fn width(r: &mut Renderer, text: &str, size: f32, bold: bool) -> f32 {
    text.chars().map(|c| r.measure(&c.to_string(), &style(size, bold))).sum()
}

/// Whether `text`'s letters can be placed one by one: scripts whose letters join or change beside
/// each other (Arabic, Thai, emoji made of several) can't.
fn bends(text: &str) -> bool {
    text.chars().all(|c| matches!(c as u32, 0x20..=0x2ff | 0x370..=0x52f | 0x1e00..=0x1fff | 0x2010..=0x2027 | 0x20a0..=0x214f | 0x3040..=0x30ff | 0x4e00..=0x9fff))
}

/// The slices for `place`, the middle's radius and a ring's thickness.
fn slices(place: &Place, drives: &[DriveIn], radius: f32) -> (Vec<Slice>, f32, f32) {
    let mut out: Vec<Slice> = Vec::new();
    if place.top {
        let all: u64 = drives.iter().map(|d| d.total).sum();
        let mut at = 0.0;
        for d in drives {
            let span = (d.total as f64 / all.max(1) as f64) as f32 * TAU;
            put_drive(&mut out, d, at, at + span, 1);
            at += span;
        }
    } else if let Some(d) = drives.iter().find(|d| d.root == place.drive) {
        if place.rel.is_empty() {
            put_drive(&mut out, d, 0.0, TAU, 0);
        } else if let Some(n) = d.look.and_then(|l| l.tree.find(&place.rel)) {
            put_kids(&mut out, d.root, &place.rel, n, 0.0, TAU, 0);
        }
    }
    let rings = out.iter().filter(|s| !s.free).map(|s| s.depth).max().unwrap_or(1).max(1);
    let k = radius / FULL;
    let thick = ((radius - 80.0 * k) / rings as f32).min(if rings == 1 { 130.0 } else { 95.0 } * k);
    let hole = radius - rings as f32 * thick;
    for s in &mut out {
        s.piece.inner = hole + (s.depth as f32 - 1.0) * thick;
        s.piece.outer = if s.free { radius } else { hole + s.depth as f32 * thick };
        s.color = color(s);
    }
    (out, hole, thick)
}

fn slice(thing: Thing, from: f32, to: f32, full_to: f32, depth: usize) -> Slice {
    Slice { thing, free: false, piece: RingPiece { from, to, inner: 0.0, outer: 0.0 }, depth, full_to, color: Color::hex(0) }
}

/// A drive's slice (none at `depth` 0: it's the middle), its free space after it, and its items.
fn put_drive(out: &mut Vec<Slice>, d: &DriveIn, from: f32, to: f32, depth: usize) {
    let used = d.total.saturating_sub(d.free);
    let end = to - (to - from) * (d.free as f64 / d.total.max(1) as f64) as f32;
    let thing = Thing { drive: d.root.into(), rel: String::new(), is: Is::Drive, name: d.name.into(), size: used, kind: Kind::Other, date: 0, items: d.look.map_or(0, |l| l.tree.kids.len()) };
    if d.free > 0 {
        let mut free = slice(Thing { size: d.free, ..thing.clone() }, end, to, to, depth.max(1));
        free.free = true;
        out.push(free);
    }
    if depth > 0 {
        out.push(slice(thing, from, end, to, depth));
    }
    if let Some(l) = d.look {
        put_kids(out, d.root, "", &l.tree, from, end, depth);
    }
}

fn put_kids(out: &mut Vec<Slice>, drive: &str, rel: &str, n: &Node, from: f32, to: f32, depth: usize) {
    if depth >= DEEP || n.size == 0 {
        return;
    }
    let share = |size: u64| (size as f64 / n.size as f64) as f32 * (to - from);
    let mut at = from;
    // (What is too small to list has a slice of its own only in the first ring; further out it's
    // the gap after the others.)
    let rest_from = if depth == 0 { 1 } else { u64::MAX };
    for t in things_in(drive, rel, n, rest_from) {
        let end = (at + share(t.size)).min(to);
        if end - at >= THIN {
            let kid = if t.is == Is::Folder { n.kids.iter().find(|k| k.name == t.name) } else { None };
            let rel = inside(rel, &t.name);
            out.push(slice(t, at, end, end, depth + 1));
            if let Some(kid) = kid {
                put_kids(out, drive, &rel, kid, at, end, depth + 1);
            }
        }
        at = end;
    }
}

/// Calm colours round the ring by where a slice is; Windows' own things and what has no name are grey.
fn color(s: &Slice) -> Color {
    let d = s.depth as f32;
    let grey = matches!(s.thing.is, Is::Small | Is::Bin | Is::System) || (s.thing.kind == Kind::Windows && s.thing.is != Is::Drive);
    if grey {
        return oklch(0.70 - 0.03 * d, 0.012, 300.0);
    }
    let hue = (300.0 + (s.piece.from + s.piece.to) / 2.0 / TAU * 360.0) % 360.0;
    oklch(0.79 - 0.028 * d, if s.thing.is == Is::File { 0.075 } else { 0.105 }, hue)
}

/// Where the new slices come from, going from place `was` to `is`: out of the slice that was
/// clicked, or folding back into it. None for places not on each other's ring.
#[allow(clippy::too_many_arguments)]
fn grow_from(old: &[Slice], was: &Place, old_hole: f32, old_thick: f32, new: &[Slice], is: &Place, radius: f32) -> Vec<RingPiece> {
    let at = |slices: &[Slice], p: &Place| {
        let same = |s: &&Slice| !s.free && !p.top && s.thing.drive == p.drive && s.thing.rel == p.rel && matches!(s.thing.is, Is::Drive | Is::Folder);
        slices.iter().find(same).cloned()
    };
    let (z, into) = match (at(old, is), at(new, was)) {
        (Some(z), _) => (z, true),
        (None, Some(z)) => (z, false),
        _ => return Vec::new(),
    };
    let (start, span) = (z.piece.from, (z.full_to - z.piece.from).max(0.0001));
    let shift = if into { z.depth as f32 } else { -(z.depth as f32) };
    let angle = |t: f32| if into { start + t / TAU * span } else { ((t - start) / span).clamp(0.0, 1.0) * TAU };
    let reach = |r: f32| r.clamp((old_hole - 1.0).min(radius), radius);
    new.iter()
        .map(|s| RingPiece {
            from: angle(s.piece.from),
            to: angle(s.piece.to),
            inner: reach(old_hole + (s.depth as f32 + shift - 1.0) * old_thick),
            outer: if s.free { radius } else { reach(old_hole + (s.depth as f32 + shift) * old_thick) },
        })
        .collect()
}

/// The ring's middle and radius in `area`.
pub fn fit(area: Rect) -> (Point, f32) {
    let radius = (area.w.min(area.h) / 2.0).max(40.0);
    (Point::new(area.x + area.w / 2.0, area.y + area.h / 2.0), radius)
}

#[cfg(test)]
mod tests {
    use super::super::things::tests::{sample, GB};
    use super::*;

    fn drive_of(look: &Look) -> DriveIn<'_> {
        DriveIn { root: "C:\\", name: "Local Disk (C:)", total: look.total, free: look.free, look: Some(look) }
    }

    fn place(rel: &str) -> Place {
        Place { top: false, drive: "C:\\".into(), rel: rel.into() }
    }

    fn named<'a>(s: &'a [Slice], name: &str) -> &'a Slice {
        s.iter().find(|s| !s.free && s.thing.name == name).unwrap_or_else(|| panic!("{name}"))
    }

    #[test]
    fn a_drives_ring_shares_out_what_is_used_and_leaves_the_free_part_open() {
        let look = sample();
        let (s, hole, thick) = slices(&place(""), &[drive_of(&look)], 278.0);
        let free = s.iter().find(|s| s.free).unwrap();
        assert!((free.piece.to - TAU).abs() < 0.001 && (free.piece.from - 0.6 * TAU).abs() < 0.001);
        assert_eq!((free.thing.size, free.piece.outer), (400 * GB, 278.0));
        // 240 of 600 GB used: two fifths of the used part, from the top.
        let steam = named(&s, "Steam");
        assert!(steam.piece.from == 0.0 && (steam.piece.to - 0.24 * TAU).abs() < 0.001);
        assert_eq!((steam.piece.inner, steam.piece.outer), (hole, hole + thick));
        // A folder deeper is one ring further out, inside its folder's angles.
        let me = named(&s, "me");
        let users = named(&s, "Users");
        assert_eq!(me.piece.inner, users.piece.outer);
        assert!(me.piece.from >= users.piece.from && me.piece.to <= users.piece.to + 0.0001);
        assert!(s.iter().all(|s| s.piece.outer <= 278.01 && s.piece.inner >= hole - 0.01));
        assert!(hole >= 79.9);
    }

    #[test]
    fn inside_a_folder_it_fills_the_whole_ring_with_the_small_things_too() {
        let look = sample();
        let (s, _, _) = slices(&place("Users\\me"), &[drive_of(&look)], 278.0);
        assert!(!s.iter().any(|s| s.free));
        let first: Vec<(&str, f32)> = s.iter().filter(|s| s.depth == 1).map(|s| (s.thing.name.as_str(), s.piece.to - s.piece.from)).collect();
        assert_eq!(first.iter().map(|x| x.0).collect::<Vec<_>>(), ["Videos", "Downloads", "Smaller items"]);
        assert!((first.iter().map(|x| x.1).sum::<f32>() - TAU).abs() < 0.001);
        assert_eq!(named(&s, "film.mkv").thing.rel, "Users\\me\\Videos\\film.mkv");
        assert!(slices(&place("gone"), &[drive_of(&look)], 278.0).0.is_empty());
    }

    #[test]
    fn every_drive_is_in_one_ring_also_before_it_is_scanned() {
        let look = sample();
        let other = DriveIn { root: "D:\\", name: "Games (D:)", total: 1000 * GB, free: 100 * GB, look: None };
        let (s, _, _) = slices(&Place { top: true, ..Place::default() }, &[drive_of(&look), other], 278.0);
        let (c, d) = (named(&s, "Local Disk (C:)"), named(&s, "Games (D:)"));
        assert!((c.piece.to - 0.3 * TAU).abs() < 0.001 && (c.full_to - PI).abs() < 0.001);
        assert!((d.piece.from - PI).abs() < 0.001 && (d.piece.to - 0.95 * TAU).abs() < 0.001);
        assert_eq!(s.iter().filter(|s| s.free).count(), 2);
        assert_eq!(named(&s, "Steam").depth, 2);
    }

    #[test]
    fn the_mouse_finds_the_slice_it_is_on() {
        let look = sample();
        let c = Point::new(300.0, 300.0);
        let (s, _, _) = slices(&place(""), &[drive_of(&look)], 278.0);
        for x in &s {
            let at = RingPiece::at(c, (x.piece.inner + x.piece.outer) / 2.0, (x.piece.from + x.piece.to) / 2.0);
            let hit: Vec<_> = s.iter().filter(|o| o.piece.contains(c, at)).collect();
            assert!(hit.iter().any(|h| h.thing == x.thing && h.free == x.free), "{:?}", x.thing.name);
            assert_eq!(hit.len(), 1, "{:?}", x.thing.name);
        }
        assert!(!s.iter().any(|o| o.piece.contains(c, c)), "the middle is no slice");
    }

    /// Going in starts exactly where the clicked slice was, and going up folds back into it.
    #[test]
    fn slices_grow_out_of_the_one_clicked() {
        let look = sample();
        let d = [drive_of(&look)];
        let (root, hole, thick) = slices(&place(""), &d, 278.0);
        let (users, hole2, thick2) = slices(&place("Users"), &d, 278.0);
        let clicked = named(&root, "Users").piece;
        let from = grow_from(&root, &place(""), hole, thick, &users, &place("Users"), 278.0);
        let me = users.iter().position(|s| s.thing.name == "me").unwrap();
        assert!((from[me].from - clicked.from).abs() < 0.001 && from[me].to <= clicked.to + 0.001);
        assert!((from[me].inner - clicked.outer).abs() < 0.001, "it was one ring further out");
        let back = grow_from(&users, &place("Users"), hole2, thick2, &root, &place(""), 278.0);
        let i = root.iter().position(|s| !s.free && s.thing.name == "Users").unwrap();
        assert!(back[i].from.abs() < 0.001 && (back[i].to - TAU).abs() < 0.001);
        // Unrelated places just change.
        let (windows, ..) = slices(&place("Windows"), &d, 278.0);
        assert!(grow_from(&windows, &place("Windows"), hole, thick, &users, &place("Users"), 278.0).is_empty());
    }

    #[test]
    fn only_letters_that_stand_alone_are_bent() {
        assert!(bends("Baldur's Gate 3 – Öl") && bends("Программы") && bends("写真"));
        assert!(!bends("مرحبا") && !bends("\u{1f469}\u{200d}\u{1f4bb}") && !bends("e\u{301}"));
    }
}
