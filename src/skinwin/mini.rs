//! A small picture of Glint's window in a skin: what the skin editor shows beside the settings (a click
//! on a part of it goes to that part's settings) and on each skin's card. Everything is drawn at its
//! real size and made smaller as a whole (`Renderer::set_zoomed`), with the main window's own pieces
//! where it has them, so it looks as the window does. The folders and files in it are made up.

use std::sync::Arc;

use super::rows;
use crate::icons::Icons;
use crate::kit::droplist::DropLook;
use crate::list::{self, ThumbState};
use crate::menu::lucide;
use crate::preview::thumbs::Picture;
use crate::render::{Align, Renderer, TextStyle};
use crate::retro::eraicons::{self, DriveKind, FileKind, Role};
use crate::retro::retroctl::Room;
use crate::retro::retrolist;
use crate::sidebar::sideicons::{self, Glyph};
use crate::skin::parts::{DriveBars, Headings, ListRows, MenuPick, P};
use crate::theme::{size, Color, Era, IconSet, Paint, Place, SidebarStyle, Theme, WallpaperArea, WaveMode, Waves};
use crate::toolbar::pathbar;
use crate::ui::{Point, Rect};

/// A wallpaper read small, and how big it really is (pixels).
#[derive(Clone)]
pub struct Wall {
    pub pic: Arc<Picture>,
    pub full: (f32, f32),
}

/// What else the picture needs.
pub struct With<'a> {
    pub icons: &'a Icons,
    pub wall: Option<&'a Wall>,
    /// How big the room the wallpaper lies in really is, so it lies as it does there.
    pub real: (f32, f32),
    /// The screen's pixels to a DIP.
    pub scale: f32,
    /// A menu lies open over the files.
    pub menu: bool,
    /// Whether the sidebar shows.
    pub sidebar: bool,
}

const FILES: [(&str, bool, &str, &str); 24] = [
    ("Invoices", true, "13/11/2026 09:12", ""),
    ("Travel", true, "14/11/2026 18:40", ""),
    ("Work", true, "02/12/2026 08:03", ""),
    ("Budget 2026.csv", false, "03/12/2026 21:15", "14 KB"),
    ("Car insurance.txt", false, "05/12/2026 10:28", "61 KB"),
    ("Family recipes.md", false, "07/12/2026 17:54", "31 KB"),
    ("Garden plan.txt", false, "09/12/2026 12:06", "22 KB"),
    ("Moving checklist.md", false, "11/12/2026 19:31", "3 KB"),
    ("Phone contract.txt", false, "13/12/2026 11:47", "41 KB"),
    ("Reading list.txt", false, "15/12/2026 22:10", "2 KB"),
    ("Train tickets.txt", false, "17/12/2026 07:25", "18 KB"),
    ("Warranty.txt", false, "19/12/2026 15:02", "9 KB"),
    ("Water bill.txt", false, "20/12/2026 10:44", "12 KB"),
    ("Birthday list.md", false, "21/12/2026 20:31", "4 KB"),
    ("Camping checklist.txt", false, "22/12/2026 18:05", "7 KB"),
    ("Car service.txt", false, "23/12/2026 09:16", "26 KB"),
    ("Christmas dinner.md", false, "24/12/2026 12:02", "11 KB"),
    ("Film night.txt", false, "26/12/2026 21:48", "3 KB"),
    ("House rules.md", false, "27/12/2026 16:20", "5 KB"),
    ("Packing list.txt", false, "28/12/2026 08:37", "6 KB"),
    ("Phone numbers.csv", false, "28/12/2026 19:55", "19 KB"),
    ("Recipes to try.md", false, "29/12/2026 17:12", "24 KB"),
    ("Shopping.txt", false, "30/12/2026 11:08", "2 KB"),
    ("Travel budget.csv", false, "31/12/2026 13:40", "33 KB"),
];
/// The smallest a picture of the window gets for its shape.
const LEAST: (f32, f32) = (120.0, 150.0);
const PICKED: usize = 4;
const LIT: usize = 6;

/// Draws the picture in `at` of a window that starts at `base`, `zoom` times its real size. Returns
/// where each part of it is (rows.rs `PARTS`), what lies on top last.
pub fn paint(r: &mut Renderer, theme: &Theme, base: (f32, f32), at: Rect, zoom: f32, with: &With) -> Vec<(usize, Rect)> {
    // (Nothing in it is see-through to the desktop, and it's always drawn as it stands.)
    let mut theme = theme.clone();
    theme.see_through = 0.0;
    let t = &theme;
    r.set_zoomed(base.0 + at.x, base.1 + at.y, zoom);
    let all = Rect::new(0.0, 0.0, at.w / zoom, at.h / zoom);
    // (98's jagged words can't be read at half their size.)
    r.set_crisp(t.era.classic() && zoom >= 0.65);
    let clip = Rect::new(r.snap(0.0), r.snap(0.0), r.snap(all.w), r.snap(all.h));
    r.push_clip(clip);
    let keep = r.fade();
    let mut spots = vec![(rows::part_at("window"), all)];

    // Behind everything.
    let seven = t.era == Era::Win7;
    r.fill_rect(all, if seven { Color::hex(0xd5dfe5) } else { t.window.with_alpha(1.0) });
    if t.window_paint.gradient().is_some() && !seven {
        r.fill_paint(all, 0.0, &t.window_paint);
    }
    if t.wallpaper_behind() {
        r.fill_paint(all, 0.0, &t.panel_paint);
        wallpaper(r, t, all, with.wall, with.real, with.scale);
    }
    waves(r, &t.waves, all);

    let (title_h, toolbar_h, status_h) = (t.title_h(), t.toolbar_h(), t.status_h());
    let title = Rect::new(0.0, 0.0, all.w, title_h);
    let toolbar = Rect::new(0.0, title_h, all.w, toolbar_h);
    let status = Rect::new(0.0, all.h - status_h, all.w, status_h);
    let (side, files) = body(t, all, with.sidebar);
    let part = |r: &mut Renderer, p: Place| {
        t.set_place(p);
        r.set_fade(t.bar_fade());
    };

    part(r, Place::Title);
    let tabs = crate::titlebar::sample(r, t, title, toolbar_h, &["Documents", "Projects"]);
    part(r, Place::Toolbar);
    crate::toolbar::sample(r, t, toolbar, title_h, &["This PC", "Family files", "Documents"]);
    let round = t.panel_corner();
    let clipped = |r: &mut Renderer, rect: Rect, draw: &mut dyn FnMut(&mut Renderer)| {
        r.push_clip(rect);
        if round > 0.0 {
            r.push_round_clip(rect, round);
        }
        draw(r);
        if round > 0.0 {
            r.pop_round_clip();
        }
        r.pop_clip();
    };
    if side.w > 0.0 {
        part(r, Place::Sidebar);
        clipped(r, side, &mut |r| sidebar(r, t, side));
    }
    part(r, Place::List);
    let (mut picked, mut bar) = (Rect::default(), Rect::default());
    clipped(r, files, &mut |r| (picked, bar) = file_list(r, t, files, all, with));
    if t.panel_border.a > 0.0 {
        r.stroke_round_rect(files.inset(0.5, 0.5), (round - 0.5).max(0.0), 1.0, t.panel_border);
    }
    part(r, Place::Status);
    status_bar(r, t, status);
    t.set_place(Place::Other);
    r.set_fade(1.0);

    for (id, rect) in [("title", title), ("tabs", tabs), ("toolbar", toolbar), ("sidebar", side), ("files", files), ("select", picked), ("scroll", bar), ("status", status)] {
        if rect.w > 0.0 && rect.h > 0.0 {
            spots.push((rows::part_at(id), rect));
        }
    }
    if with.menu {
        let rect = menu(r, t, Point::new(files.x + files.w * 0.3, picked.bottom() + 6.0), all);
        spots.push((rows::part_at("menus"), rect));
    }
    r.set_fade(keep);
    r.pop_clip();
    r.set_crisp(Renderer::crisp_by_default());
    r.set_origin(base.0, base.1);
    spots.iter_mut().for_each(|(_, s)| *s = Rect::new(at.x + s.x * zoom, at.y + s.y * zoom, s.w * zoom, s.h * zoom));
    spots
}

/// Where the sidebar and the files are in a picture of the window as big as `all`.
fn body(t: &Theme, all: Rect, sidebar: bool) -> (Rect, Rect) {
    let gap = t.gap();
    let y = t.title_h() + t.toolbar_h() + gap;
    let h = (all.h - t.status_h() - y).max(0.0);
    let side_w = if sidebar { t.sidebar_w().min(all.w * 0.4) } else { 0.0 };
    (Rect::new(0.0, y, side_w, h), Rect::new(side_w + gap, y, (all.w - side_w - 2.0 * gap).max(0.0), h))
}

/// What the wallpaper lies over in the picture of the window in `at`, in the picture's own DIPs.
#[cfg(test)]
pub fn lies_over(t: &Theme, at: Rect) -> Rect {
    let zoom = zoom_of(at.w);
    let all = Rect::new(0.0, 0.0, at.w / zoom, at.h / zoom);
    if matches!(t.wallpaper_area, WallpaperArea::Window | WallpaperArea::WindowSized) { all } else { body(t, all, true).1 }
}

/// How much smaller than the window a picture of it `w` wide is drawn.
pub fn zoom_of(w: f32) -> f32 {
    (w / 860.0).clamp(0.7, 1.0)
}

/// Where the picture of the window goes in `room`. With a wallpaper, what it lies over has the shape
/// of the real one (`real`), so the same sides of it are cut off or left free as in the window; the
/// picture is as big as fits then, in the middle.
pub fn fitted(t: &Theme, room: Rect, real: (f32, f32)) -> Rect {
    if t.wallpaper.is_empty() || t.wallpaper_opacity <= 0.0 || real.0 < 1.0 || real.1 < 1.0 {
        return room;
    }
    let whole = matches!(t.wallpaper_area, WallpaperArea::Window | WallpaperArea::WindowSized);
    let height = |w: f32| {
        if whole {
            return w * real.1 / real.0;
        }
        let zoom = zoom_of(w);
        let all = Rect::new(0.0, 0.0, w / zoom, 1e4);
        let (_, files) = body(t, all, true);
        (all.h - files.h + files.w * real.1 / real.0) * zoom
    };
    let (mut low, mut w) = (LEAST.0.min(room.w), room.w);
    if height(w) > room.h {
        // (The wider, the taller: halved until it just fits.)
        for _ in 0..24 {
            let mid = (low + w) / 2.0;
            if height(mid) > room.h { w = mid } else { low = mid }
        }
        w = low;
    }
    let h = height(w).max(LEAST.1).min(room.h);
    Rect::new(room.x + (room.w - w) / 2.0, room.y + (room.h - h) / 2.0, w, h)
}

/// The wallpaper over `area`, as it lies in the main window.
pub fn wallpaper(r: &mut Renderer, t: &Theme, area: Rect, wall: Option<&Wall>, real: (f32, f32), scale: f32) {
    let Some(wall) = wall else { return };
    if t.wallpaper.is_empty() || t.wallpaper_opacity <= 0.0 {
        return;
    }
    // (At its own size and moved by so much, it's as much smaller as the picture is than the window.)
    let k = area.w / real.0.max(1.0);
    let mut t = t.clone();
    t.wallpaper_offset = (t.wallpaper_offset.0 * k, t.wallpaper_offset.1 * k);
    let small = (wall.pic.width() as f32, wall.pic.height() as f32);
    let dip_per_px = wall.full.0 / small.0.max(1.0) * k / scale.max(0.1);
    if let Some(how) = list::wallpaper_layout(area, small, &t, dip_per_px) {
        r.push_clip(area);
        r.wallpaper(&wall.pic, how, area, t.wallpaper_opacity, t.wallpaper_fade);
        r.pop_clip();
    }
}

/// The skin's waves, as a few plain lines.
fn waves(r: &mut Renderer, w: &Waves, area: Rect) {
    if w.mode == WaveMode::None {
        return;
    }
    for band in 0..2 {
        let mid = area.h * (0.52 + 0.2 * band as f32);
        for n in 0..7 {
            let shift = n as f32 * 0.16;
            let points: Vec<Point> = (0..=48)
                .map(|i| {
                    let x = i as f32 / 48.0;
                    let y = (x * 5.2 + shift + band as f32 * 1.7).sin() * 0.09 + (x * 9.0 - shift * 1.5).sin() * 0.03;
                    Point::new(area.x + x * area.w, mid + y * area.h + n as f32 * 5.0)
                })
                .collect();
            let (color, width) = if n == 3 { (w.glow, 3.0) } else { (w.line, 1.0) };
            r.polyline(&points, width, color.with_alpha(color.a * 0.6));
        }
    }
}

fn sidebar(r: &mut Renderer, t: &Theme, rect: Rect) {
    r.fill_paint_down(rect, 0.0, &t.through(&t.sidebar_paint), rect.y, rect.bottom());
    if t.bevels {
        pathbar::bevel(r, t, rect, false, t.window);
    }
    let parts = &t.parts;
    let boxes = t.sidebar_style == SidebarStyle::Panels;
    let margin = parts.num(P::SidebarMargin);
    let row_h = t.sidebar_row_h;
    let icon = parts.num(P::SidebarIcon);
    let text = size::FONT + parts.num(P::SidebarText);
    let headings = parts.sidebar_headings();
    let title = |words: &str| if headings == Headings::Capitals { words.to_uppercase() } else { words.to_string() };
    let groups: [(&str, &[(&str, Glyph, Role)]); 3] = [
        (
            "Quick access",
            &[("Home", Glyph::Home, Role::Home), ("Desktop", Glyph::Desktop, Role::Desktop), ("Documents", Glyph::Document, Role::Documents), ("Downloads", Glyph::Download, Role::Downloads)],
        ),
        ("Pinned", &[("Projects", Glyph::Folder, Role::Folder)]),
        ("This PC", &[("Local Disk (C:)", Glyph::Drive, Role::Drive(DriveKind::System)), ("Photos (D:)", Glyph::Drive, Role::Drive(DriveKind::Fixed))]),
    ];
    let bar_h = parts.num(P::DriveBarH);
    let bar_h = if t.era.classic() && !boxes { 10.0 } else { bar_h };
    let drive_h = row_h.max(size::FONT + 10.0 + bar_h + 5.0);
    let (x, w, pad) = if boxes { (rect.x + 8.0, rect.w - 16.0, 8.0) } else { (rect.x + margin, (rect.w - 2.0 * margin).max(0.0), parts.num(P::SidebarIndent)) };
    let mut y = rect.y + if boxes { 8.0 } else { 0.0 };
    for (name, places) in groups {
        let heading_h = match (headings, boxes) {
            (Headings::Hidden, _) => 0.0,
            (_, true) => 26.0,
            _ => size::HEADER_H,
        };
        let rows_h: f32 = places.iter().map(|p| if matches!(p.2, Role::Drive(_)) { drive_h } else { row_h }).sum();
        if boxes {
            let whole = Rect::new(x, y, w, heading_h + rows_h + 8.0);
            let radius = t.corner(whole.h);
            r.fill_paint(whole, radius, &t.through(&t.sidebar_panel));
            if heading_h > 0.0 {
                crate::sidebar::paint_panel_header(r, t, Rect::new(x, y, w, heading_h), &title(name), false, false, true);
            }
            r.stroke_round_rect(whole.inset(0.5, 0.5), (radius - 0.5).max(0.0), 1.0, t.line);
            y += 4.0;
        } else if heading_h > 0.0 {
            r.text(&title(name), Rect::new(x + pad, y, (w - pad).max(0.0), heading_h), &TextStyle::new(t.panel_header_text));
        }
        y += heading_h;
        for (i, (place, glyph, role)) in places.iter().enumerate() {
            let drive = matches!(role, Role::Drive(_));
            let h = if drive { drive_h } else { row_h };
            let row = if boxes { Rect::new(x + 4.0, y, w - 8.0, h) } else { Rect::new(x, y, w, h) };
            let on = *place == "Documents";
            let name_only = t.era.classic() && !boxes;
            // (XP's places are links: the one you're in is only bold.)
            let links = t.era == Era::Xp && boxes;
            if on && !name_only && !links {
                if seven(t) {
                    pathbar::fill_row(r, t, row, &t.sidebar_selection, false);
                } else {
                    pathbar::paint_row(r, t, row, true, &t.sidebar_selection, t.sidebar_select_edge, t.sidebar_select_edge_w, if boxes { t.corner(h) } else { 0.0 });
                }
            }
            let top_h = if drive { h - bar_h - 5.0 } else { h };
            let at = Rect::new(row.x + pad, row.y + (top_h - icon) / 2.0, icon, icon);
            match t.icons {
                IconSet::Windows => sideicons::draw(r, *glyph, at, t.accent),
                set => eraicons::draw(r, set, *role, at),
            }
            let words = Rect::new(at.right() + 8.0, row.y, (row.right() - at.right() - 14.0).max(0.0), top_h);
            let style = TextStyle::new(if on && !links { t.sidebar_selection_text } else { t.sidebar_text }).size(text);
            let style = if on && (boxes || parts.on(P::SelectBold)) { style.bold() } else { style };
            if on && name_only {
                let w = r.measure(place, &style).min(words.w).ceil();
                r.fill_paint(Rect::new(words.x - 2.0, words.y + (words.h - 16.0) / 2.0, w + 4.0, 16.0), 0.0, &t.sidebar_selection);
            }
            r.text(place, words, &style);
            let used = [0.64, 0.93][i.min(1)];
            let shown = match parts.drive_bars() {
                DriveBars::Always => true,
                DriveBars::Full => used > 0.9,
                DriveBars::Never => false,
            };
            if drive && shown && name_only {
                crate::sidebar::classic_usage(r, t, Rect::new(words.x, row.bottom() - 13.0, words.w, 10.0), used);
            } else if drive && shown {
                let bar = Rect::new(words.x, row.y + top_h, words.w, bar_h);
                let ends = if t.corner(bar_h) > 0.0 { bar_h / 2.0 } else { 0.0 };
                r.fill_paint(bar, ends, &t.bar_track_paint);
                r.fill_paint(Rect::new(bar.x, bar.y, bar.w * used, bar.h), ends, &t.usage_fill);
            }
            y += h;
        }
        y += if boxes { 12.0 } else { 6.0 };
    }
    // The Recycle Bin and Settings, below everything.
    let both = 2.0 * row_h;
    let first = if boxes { Rect::new(x + 4.0, rect.bottom() - both - 12.0, w - 8.0, row_h) } else { Rect::new(x, rect.bottom() - both - 8.0, w, row_h) };
    if first.y > y {
        if boxes {
            let whole = Rect::new(x, first.y - 4.0, w, both + 8.0);
            let radius = t.corner(whole.h);
            r.fill_paint(whole, radius, &t.through(&t.sidebar_panel));
            r.stroke_round_rect(whole.inset(0.5, 0.5), (radius - 0.5).max(0.0), 1.0, t.line);
        } else {
            r.fill_rect(Rect::new(rect.x + 8.0, first.y - 8.0, (rect.w - 16.0).max(0.0), 1.0), t.line);
        }
        for (i, name) in ["Recycle Bin", "Settings"].into_iter().enumerate() {
            let row = Rect::new(first.x, first.y + i as f32 * row_h, first.w, row_h);
            let at = Rect::new(row.x + pad, row.y + (row_h - icon) / 2.0, icon, icon);
            match (i, t.icons) {
                (0, IconSet::Windows) => sideicons::draw(r, Glyph::Bin { full: false }, at, t.bin_icon),
                (0, set) => eraicons::draw(r, set, Role::Bin { full: false }, at),
                _ => sideicons::draw(r, Glyph::Gear, at, t.settings_icon),
            }
            r.text(name, Rect::new(at.right() + 8.0, row.y, 120.0, row_h), &TextStyle::new(t.sidebar_text).size(text));
        }
    }
}

fn seven(t: &Theme) -> bool {
    t.era == Era::Win7
}

/// The files: where the selected one and the scroll bar are.
fn file_list(r: &mut Renderer, t: &Theme, rect: Rect, window: Rect, with: &With) -> (Rect, Rect) {
    if !t.wallpaper_behind() {
        r.fill_paint(rect, 0.0, &t.panel_paint);
        if t.wallpaper_area != WallpaperArea::Window {
            // (Laid out over the whole window, it's still seen only here.)
            let lies = if t.wallpaper_area == WallpaperArea::WindowSized { window } else { rect };
            r.push_clip(rect);
            wallpaper(r, t, lies, with.wall, with.real, with.scale);
            r.pop_clip();
        }
    }
    if t.bevels {
        pathbar::bevel(r, t, rect, false, t.window);
    }
    let parts = &t.parts;
    let old = t.era.old();
    let in_ = if t.era.classic() { 2.0 } else { 0.0 };
    let rect = rect.inset(in_, in_);
    let lane = Rect::new(rect.right() - t.scrollbar_lane(), rect.y, t.scrollbar_lane(), rect.h);
    let end = lane.x;
    let header = Rect::new(rect.x, rect.y, rect.w, t.header_h());
    let (size_w, date_w) = (74.0, 132.0);
    let size_x = end - size_w;
    let date_x = size_x - date_w;
    let cells = [("Name", rect.x, date_x), ("Date modified", date_x, size_x), ("Size", size_x, end)];
    if old {
        retrolist::header_band(r, t, header);
    } else {
        r.fill_paint(header, 0.0, &t.through(&t.list_header));
    }
    for (i, (label, x0, x1)) in cells.into_iter().enumerate() {
        let cell = Rect::new(x0, header.y, (x1 - x0).max(0.0), header.h);
        let words = if i == 0 { Rect::new(cell.x + 16.0, cell.y, (cell.w - 28.0).max(0.0), cell.h) } else { cell.inset(10.0, 0.0) };
        if old {
            retrolist::header_item(r, t, cell, words, label, i == 2, (i == 0).then_some(false), false);
            continue;
        }
        if t.bevels {
            pathbar::bevel(r, t, cell, true, t.list_header.base());
        }
        if i > 0 {
            r.fill_rect(Rect::new(cell.x, cell.y, 1.0, cell.h), t.column_line);
        }
        let mut style = TextStyle::new(t.list_header_text).align(if i == 2 { Align::Right } else { Align::Left });
        style.weight = if t.buttons == crate::theme::ButtonStyle::Liquid { 700 } else { parts.header_weight() };
        r.text(label, words, &style);
    }
    if !old {
        r.fill_rect(Rect::new(header.x, header.bottom(), header.w, 1.0), t.line);
    }

    let (row_h, icon) = (t.row_h, parts.num(P::ListIcon));
    let font = size::FONT + parts.num(P::ListText);
    let top = header.bottom() + 1.0;
    let name_only = t.era.classic();
    let hidden = parts.scrollbars_hidden();
    let row_right = if hidden { rect.right() } else { end };
    let mut picked = Rect::default();
    r.push_clip(Rect::new(rect.x, top, rect.w, (rect.bottom() - top).max(0.0)));
    for (i, (name, folder, date, size_text)) in FILES.into_iter().enumerate() {
        let row = Rect::new(rect.x, top + i as f32 * row_h, row_right - rect.x, row_h);
        if row.y >= rect.bottom() {
            break;
        }
        let on = i == PICKED;
        if parts.list_rows() == ListRows::Stripes && i % 2 == 1 {
            r.fill_rect(row, t.text.with_alpha(0.04));
        }
        if on {
            picked = row;
            if !name_only {
                pathbar::paint_row(r, t, row, true, &t.accent_tint_paint, t.select_edge, t.select_edge_w, 0.0);
            }
        } else if i == LIT {
            pathbar::paint_row(r, t, row, false, &t.hover_paint, t.select_edge, t.select_edge_w, 0.0);
        }
        if parts.list_rows() == ListRows::Lines {
            r.fill_rect(Rect::new(row.x, row.bottom() - 1.0, row.w, 1.0), t.line);
        }
        if parts.on(P::ColumnLines) {
            for x in [date_x, size_x] {
                r.fill_rect(Rect::new(x, row.y, 1.0, row_h), t.line);
            }
        }
        let at = Rect::new(row.x + 12.0, row.y + (row_h - icon) / 2.0, icon, icon);
        match t.icons {
            IconSet::Windows => {
                let id = if folder { with.icons.folder() } else { with.icons.of_type(name.rsplit('.').next().unwrap_or("txt")) };
                r.icon(with.icons, id, at);
            }
            set => eraicons::draw(r, set, if folder { Role::Folder } else { Role::File(FileKind::Text) }, at),
        }
        let words = Rect::new(at.right() + 8.0, row.y, (date_x - at.right() - 16.0).max(0.0), row_h);
        let style = TextStyle::new(if on { t.selection_text } else { t.text }).size(font);
        let style = if (on && parts.on(P::SelectBold)) || (folder && parts.on(P::FoldersBold)) { style.bold() } else { style };
        if on && name_only {
            let w = r.measure(name, &style).min(words.w).ceil();
            r.fill_paint(Rect::new(words.x - 2.0, row.y + 1.0, w + 4.0, row_h - 2.0), 0.0, &t.accent_tint_paint);
        }
        r.text(name, words, &style);
        let quiet = TextStyle::new(if on && !name_only { t.selection_details } else { t.muted }).size(font);
        r.text(date, Rect::new(date_x + 10.0, row.y, date_w - 20.0, row_h), &quiet);
        r.text(size_text, Rect::new(size_x + 10.0, row.y, size_w - 20.0, row_h), &quiet.align(Align::Right));
    }
    r.pop_clip();

    if hidden {
        return (picked, Rect::default());
    }
    let track = Rect::new(lane.x, top, lane.w, (rect.bottom() - top).max(0.0));
    let (margin, arrows) = (t.scrollbar_margin(), crate::retro::retroctl::arrows(t));
    let inner = Rect::new(track.x + margin, track.y + margin + arrows, t.scrollbar_w, (track.h - 2.0 * (margin + arrows)).max(0.0));
    let thumb = Rect::new(inner.x, inner.y, inner.w, inner.h * 0.45);
    list::paint_scrollbar(r, t, track, thumb, ThumbState::Rest, Room { start: false, end: true });
    (picked, track)
}

fn status_bar(r: &mut Renderer, t: &Theme, rect: Rect) {
    let left = "24 items \u{00b7} 1 selected (61 KB)";
    let right = "C: 415 GB free";
    let inner = rect.inset(12.0, 0.0);
    if t.era.old() {
        let style = TextStyle::new(retrolist::status_text(t));
        let w = r.measure(right, &style);
        retrolist::status_bar(r, t, rect, inner.right() - w - 28.0, 0.0);
        r.text(right, Rect::new(inner.right() - w - 15.0, inner.y, w + 1.0, inner.h), &style);
        r.text(left, inner, &style);
        return;
    }
    r.fill_paint(rect, 0.0, &t.through(&t.statusbar_paint));
    r.fill_rect(Rect::new(rect.x, rect.y, rect.w, 1.0), t.status_line);
    let style = TextStyle::new(t.status_text);
    r.text(left, inner, &style);
    r.text(right, inner, &style.align(Align::Right));
}

/// A menu with its corner at `p`, as droplist.rs draws them. Returns where it is.
fn menu(r: &mut Renderer, t: &Theme, p: Point, all: Rect) -> Rect {
    let look = DropLook::menu(t);
    const ITEMS: [(&str, Option<lucide::Icon>); 8] = [
        ("Open", Some(lucide::FOLDER_OPEN)),
        ("Open in new tab", Some(lucide::SQUARE_PLUS)),
        ("", None),
        ("Cut", Some(lucide::SCISSORS)),
        ("Copy", Some(lucide::COPY)),
        ("Rename", Some(lucide::PENCIL)),
        ("", None),
        ("Delete", Some(lucide::TRASH)),
    ];
    let h: f32 = ITEMS.iter().map(|(name, _)| if name.is_empty() { look.line_h } else { look.row_h }).sum::<f32>() + 8.0;
    let rect = Rect::new(p.x, p.y.min(all.h - h - 8.0).max(8.0), 190.0, h);
    if look.shadow {
        for (grow, a) in [(8.0, 0.05), (5.0, 0.08), (2.0, 0.12)] {
            r.fill_round_rect(Rect::new(rect.x - grow, rect.y - grow + 3.0, rect.w + 2.0 * grow, rect.h + 2.0 * grow), look.radius + grow, Color::rgba(0, 0, 0, a));
        }
    }
    r.fill_paint(rect, look.radius, &Paint::Flat(look.back));
    r.stroke_round_rect(rect.inset(0.5, 0.5), (look.radius - 0.5).max(0.0), 1.0, look.line);
    let mut y = rect.y + 4.0;
    for (i, (name, icon)) in ITEMS.into_iter().enumerate() {
        if name.is_empty() {
            if look.gap_line {
                r.fill_rect(Rect::new(rect.x + 10.0, (y + look.line_h / 2.0).floor(), rect.w - 20.0, 1.0), look.line.with_alpha(look.line.a * 0.7));
            }
            y += look.line_h;
            continue;
        }
        let row = Rect::new(rect.x + 4.0, y, rect.w - 8.0, look.row_h);
        let hot = i == 4;
        let solid = look.pick_look == MenuPick::Accent;
        if hot {
            r.fill_round_rect(row, look.row_radius(), if solid { look.pick } else { look.tint });
            if look.pick_look == MenuPick::TintLine {
                r.fill_rect(Rect::new(row.x, row.y, 3.0, row.h), look.pick);
            }
        }
        let ink = if hot && solid { look.on_pick } else { look.text };
        if let Some(icon) = icon.filter(|_| !look.old) {
            lucide::draw_at(r, icon, Point::new(row.x + 17.0, row.y + row.h / 2.0), 15.0, if hot && solid { ink } else { look.muted });
        }
        r.text(name, Rect::new(row.x + 34.0, row.y, row.w - 40.0, row.h), &TextStyle::new(ink));
        y += look.row_h;
    }
    rect
}
