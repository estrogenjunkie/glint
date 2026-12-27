//! The small one-colour pictures beside the pages' names, and the gear on Settings' own tab. Each is
//! drawn in lines, about 14 DIPs across, centred on a point.

use crate::render::Renderer;
use crate::theme::Color;
use crate::ui::{Point, Rect};

/// The picture of page `page` (`pages::PAGES`).
pub fn page(r: &mut Renderer, page: usize, c: Point, ink: Color) {
    match page {
        0 => gear(r, c, ink),
        1 => palette(r, c, ink),
        2 => folder(r, c, ink),
        3 => keys(r, c, ink),
        _ => info(r, c, ink),
    }
}

pub fn gear(r: &mut Renderer, c: Point, ink: Color) {
    r.stroke_ellipse(c, 4.4, 4.4, 1.3, ink);
    r.stroke_ellipse(c, 1.7, 1.7, 1.1, ink);
    for k in 0..8 {
        let (s, co) = (k as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
        r.line(Point::new(c.x + co * 4.8, c.y + s * 4.8), Point::new(c.x + co * 6.8, c.y + s * 6.8), 2.0, ink);
    }
}

fn palette(r: &mut Renderer, c: Point, ink: Color) {
    r.stroke_ellipse(c, 6.4, 6.4, 1.2, ink);
    for (x, y) in [(-3.0, 0.4), (-1.2, -3.0), (2.4, -2.4)] {
        r.fill_ellipse(Point::new(c.x + x, c.y + y), 1.1, 1.1, ink);
    }
    // The hole for the thumb.
    r.stroke_ellipse(Point::new(c.x + 2.2, c.y + 2.4), 1.6, 1.6, 1.1, ink);
}

fn folder(r: &mut Renderer, c: Point, ink: Color) {
    let p = |x: f32, y: f32| Point::new(c.x + x, c.y + y);
    r.polyline(&[p(-6.5, 5.0), p(-6.5, -5.0), p(-2.0, -5.0), p(-0.2, -3.0), p(6.5, -3.0), p(6.5, 5.0), p(-6.5, 5.0), p(-6.5, 4.0)], 1.2, ink);
}

fn keys(r: &mut Renderer, c: Point, ink: Color) {
    r.stroke_round_rect(Rect::new(c.x - 7.0, c.y - 4.5, 14.0, 9.0), 1.5, 1.2, ink);
    for x in [-4.2, -1.4, 1.4, 4.2] {
        r.fill_ellipse(Point::new(c.x + x, c.y - 1.5), 0.8, 0.8, ink);
    }
    r.line(Point::new(c.x - 3.0, c.y + 1.8), Point::new(c.x + 3.0, c.y + 1.8), 1.2, ink);
}

fn info(r: &mut Renderer, c: Point, ink: Color) {
    r.stroke_ellipse(c, 6.4, 6.4, 1.2, ink);
    r.fill_ellipse(Point::new(c.x, c.y - 3.0), 0.9, 0.9, ink);
    r.line(Point::new(c.x, c.y - 0.8), Point::new(c.x, c.y + 3.6), 1.4, ink);
}
