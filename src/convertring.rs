//! The ring of formats round the pointer that a middle-click on a picture opens: one slice a
//! format, the one under the mouse pushed out. A click on a slice converts (fileops/pictures.rs);
//! a click anywhere else, or Esc, puts the ring away. The window owns it and, while it's open,
//! gives it the mouse first.
//!
//! The look and sizes follow the convert ring of Rusty Files (MIT, see res/licenses).

use std::f32::consts::{PI, TAU};

use crate::fileops::pictures::{Pdf, Target};
use crate::menu::lucide;
use crate::render::{Align, Renderer, RingPiece, TextStyle};
use crate::theme::Theme;
use crate::ui::{Point, Rect};

/// The hole's radius: inside it nothing is chosen.
const HOLE: f32 = 50.0;
/// How far the slice under the mouse stands out.
const LIFT: f32 = 8.0;
/// The space between two slices, along their middle.
const GAP: f32 = 3.0;
/// The disc in the middle of the hole.
const DISC: f32 = 24.0;
/// The names' size, and the smallest they shrink to.
const TEXT: f32 = 12.0;
const SMALLEST: f32 = 8.5;

/// An open ring.
struct Open {
    center: Point,
    /// The pictures it converts.
    paths: Vec<String>,
    targets: Vec<Target>,
    hot: Option<usize>,
    /// The tab and folder it was opened in: somewhere else, it goes.
    place: (u64, String),
}

#[derive(Default)]
pub struct ConvertRing {
    open: Option<Open>,
}

/// The ring's outer radius for `n` slices: room for a short name in each, from 124 to 170.
fn outer_radius(n: usize) -> f32 {
    // (the slice's chord at the middle radius holds about 52 of name)
    let mid = if n <= 2 { 0.0 } else { 26.0 / (PI / n as f32).sin() };
    (2.0 * mid - HOLE).clamp(HOLE + 74.0, 170.0)
}

/// How far from the middle anything of a ring of `n` slices reaches: a slice pushed out, and a
/// little room.
fn reach(n: usize) -> f32 {
    outer_radius(n) + LIFT + 10.0
}

/// The angle of the middle of slice `i` of `n` (0 at the top, clockwise, as `RingPiece` counts).
fn angle(i: usize, n: usize) -> f32 {
    i as f32 * TAU / n.max(1) as f32
}

/// The slice at `(dx, dy)` from the middle. None in the hole, and outside the ring.
fn slice_at(dx: f32, dy: f32, n: usize) -> Option<usize> {
    let d = dx.hypot(dy);
    if n == 0 || d < HOLE || d > reach(n) {
        return None;
    }
    let a = dx.atan2(-dy).rem_euclid(TAU);
    Some((a / (TAU / n as f32)).round() as usize % n)
}

/// Where a ring of `n` slices asked for at `at` goes: right there, moved only as far as it takes
/// to be whole inside `area`. An area too small for it gets it in its middle.
fn fit_center(at: Point, area: Rect, n: usize) -> Point {
    let m = reach(n);
    let fit = |v: f32, from: f32, len: f32| if len < 2.0 * m { from + len / 2.0 } else { v.clamp(from + m, from + len - m) };
    Point::new(fit(at.x, area.x, area.w), fit(at.y, area.y, area.h))
}

/// Whether the point (from the ring's middle) is inside slice `i` of `n`, a little in from its
/// edges.
fn holds(x: f32, y: f32, i: usize, n: usize) -> bool {
    let d = x.hypot(y);
    let half = PI / n.max(1) as f32;
    let off = (x.atan2(-y) - angle(i, n) + PI).rem_euclid(TAU) - PI;
    d >= HOLE + 2.0 && d <= outer_radius(n) - 2.0 && (n == 1 || d * (half - off.abs()).min(PI / 2.0).sin() >= GAP / 2.0 + 1.0)
}

/// The widest line of text, `high` tall and with its middle at (x, y), that stays in the slice.
fn room(x: f32, y: f32, high: f32, i: usize, n: usize) -> f32 {
    let fits = |half: f32| [y - high / 2.0, y, y + high / 2.0].iter().all(|&y| holds(x - half, y, i, n) && holds(x + half, y, i, n));
    if !fits(0.0) {
        return 0.0;
    }
    let (mut least, mut most) = (0.0, outer_radius(n));
    while most - least > 0.5 {
        let half = (least + most) / 2.0;
        if fits(half) {
            least = half;
        } else {
            most = half;
        }
    }
    2.0 * least
}

/// A slice's words: the format, and a smaller line under it where there is more to say.
fn words(to: Target) -> (&'static str, &'static str) {
    match (to.format, to.pdf) {
        (convert::Format::Jxl, _) => ("JPEG", "XL"),
        (_, Pdf::OneFile) => ("PDF", "one file"),
        (_, Pdf::Each) => ("PDF", "one each"),
        _ => (to.format.label(), ""),
    }
}

impl ConvertRing {
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Opens it round `at`, whole inside `area`, for the pictures at `paths`.
    pub fn show(&mut self, at: Point, area: Rect, paths: Vec<String>, targets: Vec<Target>, place: (u64, String)) {
        let center = fit_center(at, area, targets.len());
        let mut open = Open { center, paths, targets, hot: None, place };
        // (the slice under the mouse shows at once)
        open.hot = slice_at(at.x - center.x, at.y - center.y, open.targets.len());
        self.open = Some(open);
    }

    /// Puts it away; whether there was one.
    pub fn close(&mut self) -> bool {
        self.open.take().is_some()
    }

    /// Puts it away when the tab or folder it was opened in isn't the one on screen.
    pub fn keep_to(&mut self, tab: u64, folder: &str) {
        if self.open.as_ref().is_some_and(|o| o.place.0 != tab || o.place.1 != folder) {
            self.open = None;
        }
    }

    /// The mouse is at `p` (None: it left the window); whether another slice is under it now.
    pub fn point_at(&mut self, p: Option<Point>) -> bool {
        let Some(o) = self.open.as_mut() else { return false };
        let hot = p.and_then(|p| slice_at(p.x - o.center.x, p.y - o.center.y, o.targets.len()));
        std::mem::replace(&mut o.hot, hot) != hot
    }

    /// A click at `p`: the ring goes, and on a slice this is what to convert, to what.
    pub fn click(&mut self, p: Point) -> Option<(Vec<String>, Target)> {
        let o = self.open.take()?;
        let slice = slice_at(p.x - o.center.x, p.y - o.center.y, o.targets.len())?;
        Some((o.paths, o.targets[slice]))
    }

    pub fn paint(&self, r: &mut Renderer, theme: &Theme) {
        let Some(o) = &self.open else { return };
        let (n, c) = (o.targets.len(), o.center);
        let outer = outer_radius(n);
        let step = TAU / n.max(1) as f32;
        let surface = theme.panel.with_alpha(1.0);
        let edge = theme.muted.with_alpha(0.55);
        let shade = crate::theme::Color::rgba(0, 0, 0, if theme.dark { 0.35 } else { 0.14 });
        // The hole and the gaps hide what is under them: an empty ring, not a window onto the list.
        r.fill_ellipse(c, outer - 1.0, outer - 1.0, theme.window.with_alpha(1.0));
        for i in 0..n {
            let hot = o.hot == Some(i);
            let out = outer + if hot { LIFT } else { 0.0 };
            let half_gap = GAP / 2.0 / ((HOLE + out) / 2.0);
            let from = angle(i, n) - step / 2.0 + half_gap;
            let piece = RingPiece { from, to: from + step - 2.0 * half_gap, inner: HOLE, outer: out };
            r.ring_piece(Point::new(c.x, c.y + 3.0), piece, Some(shade), None, false);
            let fill = if hot { theme.accent.with_alpha(1.0) } else { surface };
            r.ring_piece(c, piece, Some(fill), Some((if hot { fill } else { edge }, 1.0)), false);
        }
        r.fill_ellipse(c, DISC, DISC, surface);
        lucide::draw_at(r, lucide::ARROW_LEFT_RIGHT, c, 20.0, theme.accent);
        for (i, &to) in o.targets.iter().enumerate() {
            let hot = o.hot == Some(i);
            let (name, more) = words(to);
            let ink = if hot { theme.on_accent } else { theme.text };
            let under = if hot { theme.on_accent } else { theme.muted };
            let lines: f32 = if more.is_empty() { 16.0 } else { 28.0 };
            // In the middle of the slice, or a little further out where it's wider; smaller only
            // when it fits nowhere.
            let middle = (HOLE + outer) / 2.0 + if hot { LIFT / 2.0 } else { 0.0 };
            let (sin, cos) = angle(i, n).sin_cos();
            let mut size = TEXT;
            let (at, wide) = loop {
                let style = TextStyle::new(ink).size(size).semibold();
                let need = r.measure(name, &style).max(if more.is_empty() { 0.0 } else { r.measure(more, &TextStyle::new(under).size(size - 2.0)) });
                let found = [0.0, 6.0, 12.0, 18.0, -6.0].iter().find_map(|&out| {
                    let (x, y) = ((middle + out) * sin, -(middle + out) * cos);
                    let room = room(x, y, lines - 4.0, i, n);
                    (room >= need).then_some((Point::new(c.x + x, c.y + y), room))
                });
                if let Some(found) = found {
                    break found;
                }
                if size <= SMALLEST {
                    break (Point::new(c.x + middle * sin, c.y - middle * cos), need);
                }
                size -= 0.5;
            };
            let style = TextStyle::new(ink).size(size).semibold().align(Align::Center);
            let width = wide + 8.0;
            let top = at.y - lines / 2.0;
            r.text(name, Rect::new(at.x - width / 2.0, top, width, 16.0), &style);
            if !more.is_empty() {
                let style = TextStyle::new(under).size(size - 2.0).align(Align::Center);
                r.text(more, Rect::new(at.x - width / 2.0, top + 14.0, width, 14.0), &style);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_slice_is_at_the_top_and_they_go_clockwise() {
        let n = 12;
        let r = (HOLE + outer_radius(n)) / 2.0;
        assert_eq!(slice_at(0.0, -r, n), Some(0));
        assert_eq!(slice_at(r, 0.0, n), Some(3));
        assert_eq!(slice_at(0.0, r, n), Some(6));
        assert_eq!(slice_at(-r, 0.0, n), Some(9));
        // a little left of the top is still the first
        assert_eq!(slice_at(-10.0, -r, n), Some(0));
    }

    #[test]
    fn the_hole_and_outside_choose_nothing() {
        assert_eq!(slice_at(0.0, -(HOLE - 1.0), 11), None);
        assert_eq!(slice_at(0.0, -(reach(11) + 1.0), 11), None);
        assert_eq!(slice_at(0.0, -(outer_radius(11) + LIFT), 11), Some(0), "the slice pushed out is still it");
        assert_eq!(slice_at(80.0, 0.0, 0), None);
    }

    #[test]
    fn the_ring_is_from_124_to_170() {
        assert_eq!(outer_radius(1), 124.0);
        assert!(outer_radius(12) > outer_radius(11) && (124.0..=170.0).contains(&outer_radius(11)));
        assert_eq!(outer_radius(40), 170.0);
    }

    #[test]
    fn it_opens_at_the_pointer_and_stays_inside_the_window() {
        let area = Rect::new(0.0, 80.0, 800.0, 600.0);
        let m = reach(12);
        let at = |x, y| {
            let c = fit_center(Point::new(x, y), area, 12);
            (c.x, c.y)
        };
        assert_eq!(at(400.0, 380.0), (400.0, 380.0));
        assert_eq!(at(10.0, 90.0), (m, 80.0 + m));
        assert_eq!(at(799.0, 679.0), (800.0 - m, 680.0 - m));
        let c = fit_center(Point::new(5.0, 5.0), Rect::new(0.0, 0.0, 200.0, 150.0), 12);
        assert_eq!((c.x, c.y), (100.0, 75.0));
    }

    #[test]
    fn a_click_on_a_slice_picks_it_and_any_click_puts_the_ring_away() {
        let targets = crate::fileops::pictures::targets(["a.png", "b.png"].into_iter());
        let (n, area) = (targets.len(), Rect::new(0.0, 0.0, 1000.0, 800.0));
        let mut ring = ConvertRing::default();
        let show = |ring: &mut ConvertRing| ring.show(Point::new(500.0, 400.0), area, vec!["x".into()], targets.clone(), (1, "f".into()));
        show(&mut ring);
        assert!(ring.point_at(Some(Point::new(500.0, 300.0))));
        assert!(!ring.point_at(Some(Point::new(501.0, 300.0))));
        assert_eq!(ring.click(Point::new(500.0, 300.0)), Some((vec!["x".to_string()], targets[0])));
        assert!(!ring.is_open() && n == 12);
        for miss in [Point::new(500.0, 400.0), Point::new(20.0, 20.0)] {
            show(&mut ring);
            assert_eq!(ring.click(miss), None);
            assert!(!ring.is_open());
        }
        show(&mut ring);
        ring.keep_to(1, "f");
        assert!(ring.is_open());
        ring.keep_to(2, "f");
        assert!(!ring.is_open());
    }

    #[test]
    fn every_slice_has_room_for_words() {
        // JPEG XL and the PDFs on two lines; about as wide as Segoe UI sets them at 12
        for n in [11, 12] {
            let middle = (HOLE + outer_radius(n)) / 2.0;
            for i in 0..n {
                let (sin, cos) = angle(i, n).sin_cos();
                let widest = [0.0, 6.0, 12.0, 18.0, -6.0].iter().map(|&out| room((middle + out) * sin, -(middle + out) * cos, 24.0, i, n)).fold(0.0, f32::max);
                assert!(widest >= 36.0, "{n} {i}: {widest}");
            }
        }
    }
}
