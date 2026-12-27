//! The one-colour pictures beside the pages' names, and the gear on Settings' own tab (lucide.rs),
//! each centred on a point.

use crate::lucide;
use crate::render::Renderer;
use crate::theme::Color;
use crate::ui::Point;

const SIDE: f32 = 16.0;

/// The picture of page `page` (`pages::PAGES`).
pub fn page(r: &mut Renderer, page: usize, c: Point, ink: Color) {
    let icon = match page {
        0 => lucide::SETTINGS,
        1 => lucide::PALETTE,
        2 => lucide::FOLDER,
        3 => lucide::KEYBOARD,
        _ => lucide::INFO,
    };
    lucide::draw_at(r, icon, c, SIDE, ink);
}

pub fn gear(r: &mut Renderer, c: Point, ink: Color) {
    lucide::draw_at(r, lucide::SETTINGS, c, SIDE, ink);
}
