//! Two small icons for a window's title bar: "pop out" and "put back" (the sorting editor's).

use crate::render::Renderer;
use crate::theme::Theme;
use crate::ui::{Point, Rect};

/// How wide such a button is.
pub(crate) const TOP_BTN_W: f32 = 38.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Glyph {
    PopOut,
    PopIn,
}

/// A small button on a title bar (pop out, put back, search): its icon, on the window buttons'
/// hover colour under the mouse.
pub(crate) fn caption_icon(r: &mut Renderer, theme: &Theme, rect: Rect, g: Glyph, hover: bool, pressed: bool, active: bool) {
    if hover {
        r.fill_rect(rect, if pressed { theme.caption_pressed } else { theme.caption_hover });
    }
    let ink = match () {
        _ if hover => theme.text,
        _ if active => theme.muted,
        _ => theme.muted.with_alpha(0.6),
    };
    glyph(r, g, rect, ink);
}

/// A small icon, drawn in `ink` in the middle of `at` (about 12 across).
fn glyph(r: &mut Renderer, g: Glyph, at: Rect, ink: crate::theme::Color) {
    let c = Point::new(r.snap(at.x + at.w / 2.0), r.snap(at.y + at.h / 2.0));
    let p = |x: f32, y: f32| Point::new(c.x + x, c.y + y);
    let w = 1.2;
    match g {
        Glyph::PopOut => {
            // A box with an arrow out of its top right corner.
            r.polyline(&[p(1.0, -3.5), p(-5.5, -3.5), p(-5.5, 5.5), p(3.5, 5.5), p(3.5, -1.0)], w, ink);
            r.line(p(-1.0, 1.0), p(5.5, -5.5), w, ink);
            r.polyline(&[p(1.5, -5.5), p(5.5, -5.5), p(5.5, -1.5)], w, ink);
        }
        Glyph::PopIn => {
            // A window with a panel on its right and an arrow into it.
            r.stroke_rect(Rect::new(c.x - 6.0, c.y - 6.0, 12.0, 12.0), 1.0, ink);
            r.line(p(2.5, -6.0), p(2.5, 6.0), 1.0, ink);
            r.polyline(&[p(-0.5, -2.5), p(-3.0, 0.0), p(-0.5, 2.5)], w, ink);
        }
    }
}
