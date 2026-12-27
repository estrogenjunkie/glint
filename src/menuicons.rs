//! The little line icons beside Glint's own words in the file list's right-click menus (menu.rs
//! says which item has which). Each is a handful of strokes on a 16 x 16 grid, drawn here in one
//! colour at the menu's own DPI: straight strokes sit on whole pixels, so they stay crisp at 100,
//! 125, 150 and 200 %.
//!
//! popup.rs puts them on the items Windows draws, as pictures in the menu's own text colour;
//! skinmenu.rs draws them itself in a skin's own menus ([`draw`]). The pictures made are kept, so a
//! menu opens as fast the hundredth time as one without icons.

use std::cell::RefCell;
use std::collections::HashMap;

use windows::Win32::Graphics::Gdi::{AlphaBlend, CreateCompatibleDC, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION, HBITMAP, HDC, HGDIOBJ};

use crate::theme::Color;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MenuIcon {
    Open,
    NewTab,
    NewWindow,
    OtherSide,
    CopyAcross,
    MoveAcross,
    OpenWith,
    Folder,
    NewFolder,
    Star,
    Tag,
    NoTag,
    Cut,
    Copy,
    Paste,
    CopyPath,
    Extract,
    Compress,
    Rename,
    Delete,
    DeleteForever,
    Pin,
    Terminal,
    Properties,
    More,
    View,
    Sort,
    Group,
    Refresh,
    Undo,
    Redo,
    NewText,
    Twins,
    Eye,
    SelectAll,
}

/// One stroke (or dot) of an icon, on the 16 x 16 grid. Lines between pixels at 100 % are at a half.
enum Stroke {
    /// Straight lines from point to point.
    Line(&'static [(f32, f32)]),
    /// A box (x, y, width, height) with this corner radius.
    Box(f32, f32, f32, f32, f32),
    /// Part of a circle: its middle, its radius, and from and to which angle (in degrees, 0 on the
    /// right, going round clockwise).
    Arc(f32, f32, f32, f32, f32),
    /// A filled dot.
    Dot(f32, f32, f32),
}

/// The folder's outline, shared by the icons with a folder in them.
const FOLDER: &[(f32, f32)] = &[(1.5, 12.5), (1.5, 3.5), (6.0, 3.5), (7.5, 5.5), (14.5, 5.5), (14.5, 12.5), (1.5, 12.5)];
/// A sheet of paper with a folded corner, and the fold.
const PAPER: &[(f32, f32)] = &[(3.5, 1.5), (9.5, 1.5), (12.5, 4.5), (12.5, 14.5), (3.5, 14.5), (3.5, 1.5)];
const FOLD: &[(f32, f32)] = &[(9.5, 1.5), (9.5, 4.5), (12.5, 4.5)];
/// A price tag's outline, its point at the bottom right.
const TAG: &[(f32, f32)] = &[(2.5, 2.5), (7.5, 2.5), (13.7, 8.7), (8.7, 13.7), (2.5, 7.5), (2.5, 2.5)];

fn strokes(icon: MenuIcon) -> &'static [Stroke] {
    use Stroke::{Arc, Box, Dot, Line};
    match icon {
        MenuIcon::Open => &[Line(&[(7.0, 3.5), (2.5, 3.5), (2.5, 13.5), (12.5, 13.5), (12.5, 9.0)]), Line(&[(9.5, 2.5), (13.5, 2.5), (13.5, 6.5)]), Line(&[(13.5, 2.5), (7.0, 9.0)])],
        MenuIcon::NewTab => &[Box(1.5, 2.5, 13.0, 11.0, 1.5), Line(&[(1.5, 5.5), (14.5, 5.5)]), Line(&[(7.5, 2.5), (7.5, 5.5)]), Line(&[(8.5, 7.5), (8.5, 11.5)]), Line(&[(6.5, 9.5), (10.5, 9.5)])],
        MenuIcon::NewWindow => &[Box(1.5, 2.5, 13.0, 11.0, 1.5), Line(&[(1.5, 5.5), (14.5, 5.5)])],
        MenuIcon::OtherSide => &[Box(1.5, 2.5, 13.0, 11.0, 1.5), Line(&[(8.5, 2.5), (8.5, 13.5)])],
        MenuIcon::CopyAcross => &[Line(&[(14.5, 2.5), (14.5, 13.5)]), Line(&[(5.5, 8.5), (11.5, 8.5)]), Line(&[(8.5, 5.5), (11.5, 8.5), (8.5, 11.5)]), Line(&[(1.5, 8.5), (3.5, 8.5)])],
        MenuIcon::MoveAcross => &[Line(&[(14.5, 2.5), (14.5, 13.5)]), Line(&[(1.5, 8.5), (11.5, 8.5)]), Line(&[(8.5, 5.5), (11.5, 8.5), (8.5, 11.5)])],
        MenuIcon::OpenWith => &[Box(2.5, 2.5, 4.0, 4.0, 0.5), Box(9.5, 2.5, 4.0, 4.0, 0.5), Box(2.5, 9.5, 4.0, 4.0, 0.5), Line(&[(11.5, 9.5), (11.5, 13.5)]), Line(&[(9.5, 11.5), (13.5, 11.5)])],
        MenuIcon::Folder => &[Line(FOLDER)],
        MenuIcon::NewFolder => &[Line(FOLDER), Line(&[(8.5, 7.0), (8.5, 11.0)]), Line(&[(6.5, 9.5), (10.5, 9.5)])],
        MenuIcon::Star => &[Line(&[(8.0, 1.8), (9.9, 5.9), (14.3, 6.4), (11.0, 9.4), (11.9, 13.8), (8.0, 11.6), (4.1, 13.8), (5.0, 9.4), (1.7, 6.4), (6.1, 5.9), (8.0, 1.8)])],
        MenuIcon::Tag => &[Line(TAG), Dot(5.5, 5.5, 1.0)],
        MenuIcon::NoTag => &[Line(TAG), Line(&[(2.0, 14.0), (14.0, 2.0)])],
        MenuIcon::Cut => &[Arc(4.5, 12.0, 2.0, 0.0, 360.0), Arc(11.5, 12.0, 2.0, 0.0, 360.0), Line(&[(5.6, 10.3), (11.0, 1.8)]), Line(&[(10.4, 10.3), (5.0, 1.8)])],
        MenuIcon::Copy => &[Box(5.5, 5.5, 8.0, 9.0, 1.5), Line(&[(3.5, 10.5), (2.5, 10.5), (2.5, 1.5), (10.5, 1.5), (10.5, 3.5)])],
        MenuIcon::Paste => &[Line(&[(5.5, 2.5), (3.5, 2.5), (3.5, 14.5), (12.5, 14.5), (12.5, 2.5), (10.5, 2.5)]), Box(5.5, 1.5, 5.0, 2.0, 0.5), Line(&[(5.5, 7.5), (10.5, 7.5)]), Line(&[(5.5, 10.5), (10.5, 10.5)])],
        MenuIcon::CopyPath => &[
            Arc(5.0, 8.0, 3.5, 90.0, 270.0),
            Line(&[(5.0, 4.5), (6.5, 4.5)]),
            Line(&[(5.0, 11.5), (6.5, 11.5)]),
            Arc(11.0, 8.0, 3.5, -90.0, 90.0),
            Line(&[(9.5, 4.5), (11.0, 4.5)]),
            Line(&[(9.5, 11.5), (11.0, 11.5)]),
            Line(&[(5.5, 8.5), (10.5, 8.5)]),
        ],
        MenuIcon::Compress => &[Box(1.5, 2.5, 13.0, 3.0, 0.5), Line(&[(2.5, 5.5), (2.5, 13.5), (13.5, 13.5), (13.5, 5.5)]), Line(&[(6.0, 8.5), (10.0, 8.5)])],
        MenuIcon::Extract => &[Line(&[(4.5, 6.5), (2.5, 6.5), (2.5, 13.5), (13.5, 13.5), (13.5, 6.5), (11.5, 6.5)]), Line(&[(8.5, 10.5), (8.5, 1.5)]), Line(&[(5.5, 4.5), (8.5, 1.5), (11.5, 4.5)])],
        MenuIcon::Rename => &[Line(&[(6.5, 4.5), (1.5, 4.5), (1.5, 11.5), (6.5, 11.5)]), Line(&[(10.5, 4.5), (14.5, 4.5), (14.5, 11.5), (10.5, 11.5)]), Line(&[(8.5, 2.5), (8.5, 13.5)]), Line(&[(7.0, 1.5), (10.0, 1.5)]), Line(&[(7.0, 14.5), (10.0, 14.5)])],
        MenuIcon::Delete => &[Line(&[(2.0, 4.5), (14.0, 4.5)]), Line(&[(5.5, 4.5), (5.5, 2.5), (10.5, 2.5), (10.5, 4.5)]), Line(&[(3.5, 4.5), (4.5, 14.5), (11.5, 14.5), (12.5, 4.5)]), Line(&[(6.5, 7.5), (6.5, 11.5)]), Line(&[(9.5, 7.5), (9.5, 11.5)])],
        MenuIcon::DeleteForever => &[Line(&[(2.0, 4.5), (14.0, 4.5)]), Line(&[(5.5, 4.5), (5.5, 2.5), (10.5, 2.5), (10.5, 4.5)]), Line(&[(3.5, 4.5), (4.5, 14.5), (11.5, 14.5), (12.5, 4.5)]), Line(&[(6.2, 7.7), (9.8, 11.3)]), Line(&[(9.8, 7.7), (6.2, 11.3)])],
        MenuIcon::Pin => &[Line(&[(5.5, 1.5), (11.5, 1.5)]), Line(&[(6.5, 1.5), (6.5, 6.0), (4.5, 9.5), (12.5, 9.5), (10.5, 6.0), (10.5, 1.5)]), Line(&[(8.5, 9.5), (8.5, 14.5)])],
        MenuIcon::Terminal => &[Box(1.5, 2.5, 13.0, 11.0, 1.5), Line(&[(4.5, 6.0), (6.7, 8.2), (4.5, 10.4)]), Line(&[(8.5, 10.5), (11.5, 10.5)])],
        MenuIcon::Properties => &[Arc(8.5, 8.5, 6.0, 0.0, 360.0), Line(&[(8.5, 8.0), (8.5, 11.5)]), Dot(8.5, 5.5, 0.9)],
        MenuIcon::More => &[Dot(3.0, 8.0, 1.1), Dot(8.0, 8.0, 1.1), Dot(13.0, 8.0, 1.1)],
        MenuIcon::View => &[Box(2.5, 2.5, 4.0, 4.0, 0.5), Box(9.5, 2.5, 4.0, 4.0, 0.5), Box(2.5, 9.5, 4.0, 4.0, 0.5), Box(9.5, 9.5, 4.0, 4.0, 0.5)],
        MenuIcon::Sort => &[Line(&[(4.5, 13.5), (4.5, 2.5)]), Line(&[(1.5, 5.5), (4.5, 2.5), (7.5, 5.5)]), Line(&[(11.5, 2.5), (11.5, 13.5)]), Line(&[(8.5, 10.5), (11.5, 13.5), (14.5, 10.5)])],
        MenuIcon::Group => &[Line(&[(1.5, 2.5), (6.5, 2.5)]), Line(&[(4.5, 5.5), (14.5, 5.5)]), Line(&[(1.5, 9.5), (6.5, 9.5)]), Line(&[(4.5, 12.5), (14.5, 12.5)])],
        MenuIcon::Refresh => &[Arc(8.0, 8.0, 5.5, -30.0, 280.0), Line(&[(13.5, 1.8), (13.5, 5.5), (9.8, 5.5)])],
        MenuIcon::Undo => &[Line(&[(5.5, 2.5), (2.5, 5.5), (5.5, 8.5)]), Line(&[(2.5, 5.5), (9.5, 5.5)]), Arc(9.5, 9.5, 4.0, -90.0, 90.0), Line(&[(9.5, 13.5), (5.5, 13.5)])],
        MenuIcon::Redo => &[Line(&[(10.5, 2.5), (13.5, 5.5), (10.5, 8.5)]), Line(&[(13.5, 5.5), (6.5, 5.5)]), Arc(6.5, 9.5, 4.0, 90.0, 270.0), Line(&[(6.5, 13.5), (10.5, 13.5)])],
        MenuIcon::NewText => &[Line(PAPER), Line(FOLD), Line(&[(5.5, 8.5), (10.5, 8.5)]), Line(&[(5.5, 11.5), (10.5, 11.5)])],
        MenuIcon::Twins => &[Box(1.5, 3.5, 5.0, 9.0, 1.0), Box(9.5, 3.5, 5.0, 9.0, 1.0)],
        MenuIcon::Eye => &[Arc(8.0, 13.0, 8.5, -143.0, -37.0), Arc(8.0, 3.0, 8.5, 37.0, 143.0), Arc(8.0, 8.0, 2.0, 0.0, 360.0)],
        MenuIcon::SelectAll => &[Box(1.5, 1.5, 13.0, 13.0, 1.5), Line(&[(4.7, 8.2), (7.0, 10.5), (11.5, 5.6)])],
    }
}

/// How much of each pixel of a `side` x `side` picture the icon covers (0 to 1), top row first.
/// `side` is 16 DIPs in pixels.
fn mask(icon: MenuIcon, side: usize) -> Vec<f32> {
    let k = side as f32 / 16.0;
    let pen = (1.1 * k).round().max(1.0);
    // Where a level or upright line goes, so it covers whole pixels: the middle of one for a pen
    // an odd number of pixels wide, between two for an even one.
    let snap = |v: f32| if pen as u32 % 2 == 1 { (v * k).floor() + 0.5 } else { (v * k).round() };
    let mut out = vec![0.0f32; side * side];
    let mut cover = |far: &dyn Fn(f32, f32) -> f32, half: f32| {
        for (i, o) in out.iter_mut().enumerate() {
            let d = far((i % side) as f32 + 0.5, (i / side) as f32 + 0.5);
            *o = o.max((half + 0.5 - d).clamp(0.0, 1.0));
        }
    };
    for s in strokes(icon) {
        match *s {
            Stroke::Line(points) => {
                let level = |a: (f32, f32), b: (f32, f32)| a.1 == b.1;
                let upright = |a: (f32, f32), b: (f32, f32)| a.0 == b.0;
                let n = points.len();
                let closed = n > 2 && points[0] == points[n - 1];
                let placed: Vec<(f32, f32)> = (0..n)
                    .map(|i| {
                        let p = points[i];
                        let before = if i > 0 { Some(points[i - 1]) } else if closed { Some(points[n - 2]) } else { None };
                        let after = if i + 1 < n { Some(points[i + 1]) } else if closed { Some(points[1]) } else { None };
                        let beside = |test: &dyn Fn((f32, f32), (f32, f32)) -> bool| before.is_some_and(|q| test(p, q)) || after.is_some_and(|q| test(p, q));
                        (if beside(&upright) { snap(p.0) } else { p.0 * k }, if beside(&level) { snap(p.1) } else { p.1 * k })
                    })
                    .collect();
                for ends in placed.windows(2) {
                    let ((ax, ay), (bx, by)) = (ends[0], ends[1]);
                    let (dx, dy) = (bx - ax, by - ay);
                    let long = (dx * dx + dy * dy).max(1e-6);
                    cover(
                        &|x, y| {
                            let t = (((x - ax) * dx + (y - ay) * dy) / long).clamp(0.0, 1.0);
                            (x - ax - t * dx).hypot(y - ay - t * dy)
                        },
                        pen / 2.0,
                    );
                }
            }
            Stroke::Box(x, y, w, h, r) => {
                let (l, t, right, b) = (snap(x), snap(y), snap(x + w), snap(y + h));
                let (cx, cy) = ((l + right) / 2.0, (t + b) / 2.0);
                let r = r * k;
                let (hw, hh) = ((right - l) / 2.0 - r, (b - t) / 2.0 - r);
                cover(
                    &|x, y| {
                        let (qx, qy) = ((x - cx).abs() - hw, (y - cy).abs() - hh);
                        (qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r).abs()
                    },
                    pen / 2.0,
                );
            }
            Stroke::Arc(cx, cy, r, from, to) => {
                let (cx, cy, r) = (cx * k, cy * k, r * k);
                let end = |deg: f32| (cx + r * deg.to_radians().cos(), cy + r * deg.to_radians().sin());
                let (a, b) = (end(from), end(to));
                cover(
                    &|x, y| {
                        let turn = ((y - cy).atan2(x - cx).to_degrees() - from).rem_euclid(360.0);
                        if turn <= to - from {
                            ((x - cx).hypot(y - cy) - r).abs()
                        } else {
                            (x - a.0).hypot(y - a.1).min((x - b.0).hypot(y - b.1))
                        }
                    },
                    pen / 2.0,
                );
            }
            Stroke::Dot(cx, cy, r) => cover(&|x, y| (x - cx * k).hypot(y - cy * k), r * k),
        }
    }
    out
}

/// The icon's pixels in `ink` (see-through as `ink` is): see-through, red, green and blue from the
/// top byte down, the colours already times the see-through, as Windows wants them.
fn pixels(icon: MenuIcon, side: usize, ink: Color) -> Vec<u32> {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    mask(icon, side)
        .into_iter()
        .map(|cover| {
            let a = cover * ink.a.clamp(0.0, 1.0);
            (byte(a) << 24) | (byte(a * ink.r) << 16) | (byte(a * ink.g) << 8) | byte(a * ink.b)
        })
        .collect()
}

/// How many pixels an icon is across at `scale`.
pub fn side_at(scale: f32) -> usize {
    (16.0 * scale).round().max(1.0) as usize
}

/// More pictures than this and they're made again (every icon in a few colours and sizes fits; a
/// skin being edited could otherwise go on adding colours).
const MOST_KEPT: usize = 400;

thread_local! {
    /// The pictures made so far, by icon, size and colour.
    static KEPT: RefCell<HashMap<(MenuIcon, usize, u32, u8), HBITMAP>> = RefCell::new(HashMap::new());
}

/// The icon as a picture in `ink`, `side` pixels across. It stays this module's: don't delete it.
pub fn picture(icon: MenuIcon, side: usize, ink: Color) -> Option<HBITMAP> {
    let key = (icon, side, ink.to_colorref(), (ink.a.clamp(0.0, 1.0) * 255.0).round() as u8);
    KEPT.with(|kept| {
        let mut kept = kept.borrow_mut();
        if let Some(&p) = kept.get(&key) {
            return Some(p);
        }
        let made = crate::popup::picture_of(side, side, &pixels(icon, side, ink))?;
        kept.insert(key, made);
        Some(made)
    })
}

/// Lets the pictures go when there are too many. Only while no menu is open: an open one uses them.
pub fn tidy() {
    KEPT.with(|kept| {
        let mut kept = kept.borrow_mut();
        if kept.len() > MOST_KEPT {
            for (_, p) in kept.drain() {
                // SAFETY: a picture made in `picture`, in no menu any more.
                let _ = unsafe { DeleteObject(HGDIOBJ(p.0)) };
            }
        }
    });
}

/// Draws the icon in `ink` with its top left corner at (x, y).
///
/// # Safety
/// `dc` must be a live DC.
pub unsafe fn draw(dc: HDC, icon: MenuIcon, x: i32, y: i32, side: usize, ink: Color) {
    let Some(p) = picture(icon, side, ink) else { return };
    let n = side as i32;
    // SAFETY: the DC made here is let go of here, with its own bitmap back in it.
    unsafe {
        let from = CreateCompatibleDC(Some(dc));
        if from.is_invalid() {
            return;
        }
        let old = SelectObject(from, HGDIOBJ(p.0));
        let how = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        let _ = AlphaBlend(dc, x, y, n, n, from, 0, 0, n, n, how);
        SelectObject(from, old);
        let _ = DeleteDC(from);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [MenuIcon; 35] = [
        MenuIcon::Open, MenuIcon::NewTab, MenuIcon::NewWindow, MenuIcon::OtherSide, MenuIcon::CopyAcross, MenuIcon::MoveAcross, MenuIcon::OpenWith,
        MenuIcon::Folder, MenuIcon::NewFolder, MenuIcon::Star, MenuIcon::Tag, MenuIcon::NoTag, MenuIcon::Cut, MenuIcon::Copy, MenuIcon::Paste,
        MenuIcon::CopyPath, MenuIcon::Extract, MenuIcon::Compress, MenuIcon::Rename, MenuIcon::Delete, MenuIcon::DeleteForever, MenuIcon::Pin,
        MenuIcon::Terminal, MenuIcon::Properties, MenuIcon::More, MenuIcon::View, MenuIcon::Sort, MenuIcon::Group, MenuIcon::Refresh, MenuIcon::Undo,
        MenuIcon::Redo, MenuIcon::NewText, MenuIcon::Twins, MenuIcon::Eye, MenuIcon::SelectAll,
    ];

    #[test]
    fn icons_are_whole_at_every_size_and_no_two_are_the_same() {
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0, 3.0] {
            let side = side_at(scale);
            let mut seen: Vec<Vec<u32>> = Vec::new();
            for icon in ALL {
                let px = pixels(icon, side, Color::hex(0xffffff));
                assert_eq!(px.len(), side * side);
                // Really there, and mostly see-through (lines, not a block).
                let covered = px.iter().filter(|&&p| p >> 24 > 128).count();
                assert!(covered >= side / 2 && covered < side * side / 2, "{icon:?} at {scale}: {covered}");
                // No colour is more than its see-through allows (Windows draws it wrong otherwise).
                assert!(px.iter().all(|&p| (p >> 16 & 0xff).max(p >> 8 & 0xff).max(p & 0xff) <= p >> 24), "{icon:?}");
                assert!(!seen.contains(&px), "{icon:?} looks like another one");
                seen.push(px);
            }
        }
    }

    #[test]
    fn straight_strokes_are_crisp_at_every_size() {
        // The window's title line: whole pixels, none half covered beside it.
        for side in [16, 20, 24, 28, 32] {
            let m = mask(MenuIcon::NewWindow, side);
            let middle: Vec<f32> = (0..side).map(|y| m[y * side + side / 2]).collect();
            assert!(middle.iter().all(|&c| !(0.001..=0.999).contains(&c)), "{side}: {middle:?}");
        }
    }

    #[test]
    fn a_dimmed_icon_is_the_same_shape_and_fainter() {
        let full = pixels(MenuIcon::Copy, 16, Color::hex(0));
        let dim = pixels(MenuIcon::Copy, 16, Color::hex(0).with_alpha(0.4));
        for (f, d) in full.iter().zip(&dim) {
            assert_eq!(f >> 24 == 0, d >> 24 == 0);
            assert!(d >> 24 <= 102);
        }
    }

    #[test]
    fn a_picture_is_made_once() {
        let a = picture(MenuIcon::Eye, 16, Color::hex(0xffffff)).expect("a picture");
        assert_eq!(picture(MenuIcon::Eye, 16, Color::hex(0xffffff)), Some(a));
        assert_ne!(picture(MenuIcon::Eye, 16, Color::hex(0)), Some(a), "another colour");
        assert_ne!(picture(MenuIcon::Eye, 24, Color::hex(0xffffff)), Some(a), "another size");
    }
}
