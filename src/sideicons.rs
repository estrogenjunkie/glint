//! The sidebar's simple icons (`sidebar-icons: simple`): one-colour line drawings, made of lines on
//! a 16 x 16 grid and drawn at whatever size the skin gives the sidebar's icons. A coordinate
//! ending in .5 is the middle of a pixel at 100 %: those are put on whole pixels at every scale, so
//! straight lines are sharp; the others (roofs, circles) are drawn where they fall.

use crate::render::Renderer;
use crate::theme::Color;
use crate::ui::{Point, Rect};

/// What a simple icon shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glyph {
    Home,
    Desktop,
    Document,
    Download,
    Picture,
    Music,
    Video,
    Folder,
    Drive,
    Usb,
    Bin { full: bool },
    Network,
    Cloud,
    Linux,
    Tag,
    Gear,
}

impl Glyph {
    #[cfg(test)]
    const ALL: [Glyph; 17] = [
        Glyph::Home,
        Glyph::Desktop,
        Glyph::Document,
        Glyph::Download,
        Glyph::Picture,
        Glyph::Music,
        Glyph::Video,
        Glyph::Folder,
        Glyph::Drive,
        Glyph::Usb,
        Glyph::Bin { full: false },
        Glyph::Bin { full: true },
        Glyph::Network,
        Glyph::Cloud,
        Glyph::Linux,
        Glyph::Tag,
        Glyph::Gear,
    ];

    /// A Quick access place's icon, by its name ("Downloads").
    pub fn of_place(name: &str) -> Glyph {
        match name {
            "Home" => Glyph::Home,
            "Desktop" => Glyph::Desktop,
            "Documents" => Glyph::Document,
            "Downloads" => Glyph::Download,
            "Pictures" => Glyph::Picture,
            "Music" => Glyph::Music,
            "Videos" => Glyph::Video,
            _ => Glyph::Folder,
        }
    }

    /// A drive's icon, by its kind (folder.rs `Drive::kind_name`).
    pub fn of_drive(kind_name: &str) -> Glyph {
        if kind_name == "Removable Disk" {
            Glyph::Usb
        } else {
            Glyph::Drive
        }
    }
}

/// One piece of an icon, on the 16 x 16 grid.
enum Piece {
    /// Connected lines.
    Line(&'static [(f32, f32)]),
    /// A ring: its middle and radius.
    Ring(f32, f32, f32),
    /// A dot: its middle and radius.
    Dot(f32, f32, f32),
    /// A shape lightly filled with the icon's colour.
    Fill(&'static [(f32, f32)]),
    /// The gear's teeth, round the middle.
    Teeth,
}
use Piece::{Dot, Fill, Line, Ring, Teeth};

const BIN_LID: Piece = Line(&[(2.5, 3.5), (13.5, 3.5)]);
const BIN_GRIP: Piece = Line(&[(6.5, 3.5), (6.5, 1.5), (9.5, 1.5), (9.5, 3.5)]);
const BIN_CAN: Piece = Line(&[(3.5, 3.5), (4.5, 14.5), (11.5, 14.5), (12.5, 3.5)]);
const BIN_LEFT: Piece = Line(&[(6.5, 6.5), (6.5, 11.5)]);
const BIN_RIGHT: Piece = Line(&[(9.5, 6.5), (9.5, 11.5)]);

/// A cloud's outline: three round bumps on a flat bottom.
const CLOUD: &[(f32, f32)] = &[
    (4.5, 12.5), (3.38, 12.28), (2.42, 11.66), (1.76, 10.72), (1.5, 9.61), (1.68, 8.48), (2.27, 7.5), (3.18, 6.81), (4.28, 6.51), (4.53, 5.58),
    (5.01, 4.74), (5.68, 4.05), (6.51, 3.56), (7.44, 3.29), (8.4, 3.27), (9.34, 3.5), (10.18, 3.95), (10.89, 4.61), (11.4, 5.42), (11.69, 6.34),
    (11.74, 7.31), (12.76, 7.45), (13.65, 7.98), (14.26, 8.81), (14.5, 9.82), (14.32, 10.84), (13.77, 11.71), (12.91, 12.29), (11.9, 12.5), (4.5, 12.5),
];

fn pieces(glyph: Glyph) -> &'static [Piece] {
    match glyph {
        Glyph::Home => &[
            Line(&[(1.5, 7.5), (8.0, 2.0), (14.5, 7.5)]),
            Line(&[(3.5, 6.5), (3.5, 13.5), (12.5, 13.5), (12.5, 6.5)]),
            Line(&[(6.5, 13.5), (6.5, 9.5), (9.5, 9.5), (9.5, 13.5)]),
        ],
        Glyph::Desktop => &[
            Line(&[(1.5, 2.5), (14.5, 2.5), (14.5, 11.5), (1.5, 11.5), (1.5, 2.5)]),
            Line(&[(6.5, 11.5), (6.5, 13.5)]),
            Line(&[(9.5, 11.5), (9.5, 13.5)]),
            Line(&[(4.5, 13.5), (11.5, 13.5)]),
        ],
        Glyph::Document => &[
            Line(&[(3.5, 1.5), (9.5, 1.5), (12.5, 4.5), (12.5, 14.5), (3.5, 14.5), (3.5, 1.5)]),
            Line(&[(9.5, 1.5), (9.5, 4.5), (12.5, 4.5)]),
            Line(&[(5.5, 8.5), (10.5, 8.5)]),
            Line(&[(5.5, 11.5), (10.5, 11.5)]),
        ],
        Glyph::Download => &[
            Line(&[(7.5, 1.5), (7.5, 10.5)]),
            Line(&[(3.5, 6.5), (7.5, 10.5), (11.5, 6.5)]),
            Line(&[(1.5, 10.5), (1.5, 13.5), (13.5, 13.5), (13.5, 10.5)]),
        ],
        Glyph::Picture => &[
            Line(&[(1.5, 2.5), (14.5, 2.5), (14.5, 13.5), (1.5, 13.5), (1.5, 2.5)]),
            Ring(5.0, 6.0, 1.3),
            Line(&[(1.5, 12.0), (5.6, 8.7), (8.0, 10.8), (11.0, 7.8), (14.5, 11.0)]),
        ],
        Glyph::Music => &[
            Ring(3.7, 12.3, 1.8),
            Ring(11.7, 10.8, 1.8),
            Line(&[(5.5, 12.3), (5.5, 3.5), (13.5, 2.0), (13.5, 10.8)]),
        ],
        Glyph::Video => &[
            Line(&[(1.5, 4.5), (10.5, 4.5), (10.5, 11.5), (1.5, 11.5), (1.5, 4.5)]),
            Line(&[(10.5, 7.3), (14.5, 5.0), (14.5, 11.0), (10.5, 8.7)]),
        ],
        Glyph::Folder => &[Line(&[(1.5, 13.5), (1.5, 2.5), (6.0, 2.5), (7.8, 4.5), (14.5, 4.5), (14.5, 13.5), (1.5, 13.5)])],
        Glyph::Drive => &[
            Line(&[(1.5, 8.5), (3.5, 3.5), (12.5, 3.5), (14.5, 8.5), (14.5, 12.5), (1.5, 12.5), (1.5, 8.5), (14.5, 8.5)]),
            Line(&[(10.5, 10.5), (12.5, 10.5)]),
        ],
        Glyph::Usb => &[
            Line(&[(3.5, 6.5), (12.5, 6.5), (12.5, 14.5), (3.5, 14.5), (3.5, 6.5)]),
            Line(&[(5.5, 6.5), (5.5, 1.5), (10.5, 1.5), (10.5, 6.5)]),
            Line(&[(7.0, 3.5), (7.0, 4.5)]),
            Line(&[(9.0, 3.5), (9.0, 4.5)]),
        ],
        Glyph::Bin { full: false } => &[BIN_LID, BIN_GRIP, BIN_CAN, BIN_LEFT, BIN_RIGHT],
        // Something in it: the can is filled.
        Glyph::Bin { full: true } => &[Fill(&[(3.5, 3.5), (4.5, 14.5), (11.5, 14.5), (12.5, 3.5)]), BIN_LID, BIN_GRIP, BIN_CAN, BIN_LEFT, BIN_RIGHT],
        Glyph::Network => &[
            Line(&[(5.5, 1.5), (9.5, 1.5), (9.5, 5.5), (5.5, 5.5), (5.5, 1.5)]),
            Line(&[(1.5, 10.5), (5.5, 10.5), (5.5, 14.5), (1.5, 14.5), (1.5, 10.5)]),
            Line(&[(9.5, 10.5), (13.5, 10.5), (13.5, 14.5), (9.5, 14.5), (9.5, 10.5)]),
            Line(&[(7.5, 5.5), (7.5, 8.5)]),
            Line(&[(3.5, 10.5), (3.5, 8.5), (11.5, 8.5), (11.5, 10.5)]),
        ],
        Glyph::Cloud => &[Line(CLOUD)],
        Glyph::Linux => &[
            Line(&[(1.5, 2.5), (14.5, 2.5), (14.5, 13.5), (1.5, 13.5), (1.5, 2.5)]),
            Line(&[(4.0, 5.5), (6.6, 8.0), (4.0, 10.5)]),
            Line(&[(8.5, 10.5), (11.5, 10.5)]),
        ],
        Glyph::Tag => &[Line(&[(1.5, 1.5), (7.5, 1.5), (14.5, 8.5), (8.5, 14.5), (1.5, 7.5), (1.5, 1.5)]), Dot(4.8, 4.8, 0.9)],
        Glyph::Gear => &[Ring(8.0, 8.0, 3.4), Teeth],
    }
}

/// Where grid coordinate `v` goes, in screen pixels from the icon's edge: one ending in .5 so that a
/// line `pen` pixels thick there covers whole pixels.
fn place(v: f32, unit: f32, pen: f32) -> f32 {
    let at = v * unit;
    if v.fract() == 0.5 {
        (at - pen / 2.0).round() + pen / 2.0
    } else {
        at
    }
}

/// Draws `glyph` in `rect` (a square) in `color`.
pub fn draw(r: &mut Renderer, glyph: Glyph, rect: Rect, color: Color) {
    let s = r.scale();
    // One grid square, and a line's thickness, in screen pixels.
    let unit = rect.w * s / 16.0;
    let pen = (1.2 * unit).round().max(1.0);
    // (A touch over whole pixels: a line one pixel thick alone looks thin in colour.)
    let width = (pen + 0.2 * unit) / s;
    let (left, top) = (r.snap(rect.x), r.snap(rect.y));
    let at = |x: f32, y: f32| Point::new(left + place(x, unit, pen) / s, top + place(y, unit, pen) / s);
    let u = unit / s;
    for piece in pieces(glyph) {
        match *piece {
            Line(points) => {
                let points: Vec<Point> = points.iter().map(|&(x, y)| at(x, y)).collect();
                r.polyline(&points, width, color);
            }
            Ring(x, y, radius) => r.stroke_ellipse(at(x, y), radius * u, radius * u, width, color),
            Dot(x, y, radius) => r.fill_ellipse(at(x, y), radius * u, radius * u, color),
            Fill(points) => {
                let points: Vec<Point> = points.iter().map(|&(x, y)| at(x, y)).collect();
                r.fill_polygon(&points, color.with_alpha(color.a * 0.35));
            }
            Teeth => {
                for k in 0..8 {
                    let (sin, cos) = (k as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
                    r.line(at(8.0 + cos * 5.0, 8.0 + sin * 5.0), at(8.0 + cos * 6.6, 8.0 + sin * 6.6), 2.0 * u, color);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_stays_inside_its_square() {
        for g in Glyph::ALL {
            assert!(!pieces(g).is_empty(), "{g:?}");
            for piece in pieces(g) {
                let inside = |v: f32, by: f32| v - by >= 0.5 && v + by <= 15.5;
                match *piece {
                    Line(p) | Fill(p) => assert!(p.len() >= 2 && p.iter().all(|&(x, y)| inside(x, 0.0) && inside(y, 0.0)), "{g:?}"),
                    Ring(x, y, r) | Dot(x, y, r) => assert!(inside(x, r) && inside(y, r), "{g:?}"),
                    Teeth => {}
                }
            }
        }
    }

    /// At every usual scale, both edges of a line in the middle of a grid pixel fall on whole pixels.
    #[test]
    fn straight_lines_are_sharp_at_every_scale() {
        for scale in [1.0_f32, 1.25, 1.5, 1.75, 2.0, 2.5] {
            let pen = (1.2 * scale).round().max(1.0);
            for v in [1.5, 7.5, 14.5] {
                let edge = place(v, scale, pen) - pen / 2.0;
                assert!((edge - edge.round()).abs() < 0.001, "{v} at {scale}: {edge}");
                assert!((place(v, scale, pen) - v * scale).abs() <= 0.501, "{v} at {scale} hardly moves");
            }
        }
        assert_eq!(place(8.0, 1.0, 1.0), 8.0, "the others stay where they are");
    }

    #[test]
    fn places_and_drives_have_their_own() {
        assert_eq!(Glyph::of_place("Downloads"), Glyph::Download);
        assert_eq!(Glyph::of_place("Anything"), Glyph::Folder);
        assert_eq!(Glyph::of_drive("Removable Disk"), Glyph::Usb);
        assert_eq!(Glyph::of_drive("Network Drive"), Glyph::Drive);
    }
}
