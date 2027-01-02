//! Where everything in the skin editor goes: the bar at the top, the picture of Glint with the buttons
//! for its parts, the settings beside it, and the skins' cards.

use super::change::{choices, in_a_strip};
use super::rows::{self, At, Kind, PARTS};
use super::{picker, values, Hot, SkinWindow};
use crate::app::AppState;
use crate::kit::{self, options, size as ksize};
use crate::render::{Renderer, TextStyle};
use crate::settings::OptionStyle;
use crate::theme::{size, Color, Theme};
use crate::ui::{Point, Rect};

pub(super) const SEARCH_HINT: &str = "Find a setting";
pub(super) const NOTHING: &str = "No setting has that name.";
pub(super) const SIMPLE_TITLE: &str = "The main things";
pub(super) const BEFORE: &str = "Hold to see before";
pub(super) const READABLE: &str = "Make it readable";
/// The top: Glint's own skins have one bar with everything; the others a title bar of their own, and
/// this under it.
const TOP: f32 = 48.0;
const UNDER_TITLE: f32 = 40.0;
/// Round the page, and between the picture and the settings.
pub(super) const EDGE: f32 = 12.0;
/// The settings' room: left and right of them, a row's least height, and above and below what's in it.
const PAD: f32 = 16.0;
const ROW_H: f32 = 42.0;
const ROW_PAD: f32 = 7.0;
pub(super) const NAME_H: f32 = 18.0;
pub(super) const NOTE_H: f32 = 15.0;
const HEADING_H: f32 = 38.0;
/// Between a name and its control, and between two controls.
const APART: f32 = 16.0;
const GAP: f32 = 8.0;
const PANEL_MIN: f32 = 390.0;
pub(super) const SLIDER_W: f32 = 140.0;
pub(super) const CHIP_H: f32 = 30.0;
/// A colour's square in its chip, and the link's room.
pub(super) const SWATCH: f32 = 20.0;
pub(super) const LINK: f32 = 18.0;
pub(super) const THUMB: (f32, f32) = (66.0, 44.0);
const CELL: f32 = 26.0;
const PAD_H: f32 = 90.0;
/// A card: the picture's window, how wide a card is at least, and the room for its name.
pub(super) const CARD_WINDOW: f32 = 640.0;
const CARD_MIN: f32 = 220.0;
const CARD_GAP: f32 = 14.0;
pub(super) const CARD_NAME: f32 = 52.0;

/// Something that can be clicked.
#[derive(Clone, Copy, Debug)]
pub(super) struct Spot {
    pub hot: Hot,
    pub rect: Rect,
    /// It scrolls with the page (`rect` is from the page's top).
    pub scrolls: bool,
}

/// A row of the settings (page coordinates).
#[derive(Clone, Debug)]
pub(super) struct Line {
    pub at: At,
    pub rect: Rect,
    /// A thin line over it.
    pub line: bool,
    pub name: Vec<(String, Rect)>,
    pub note: Vec<(String, Rect)>,
    /// What its choices lie on.
    pub strip: Option<Rect>,
    /// Its colours that are hard to read: what to say, and where.
    pub hard: Vec<(String, Rect)>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Page {
    pub spots: Vec<Spot>,
    /// What the bar's choices lie on, its title, and the skin's name.
    pub strips: Vec<Rect>,
    pub title: Rect,
    pub skin: Rect,
    /// The picture of Glint, the line of words at the bottom, and the settings' card.
    pub picture: Rect,
    pub says: Rect,
    pub panel: Rect,
    /// What scrolls, and how tall it is.
    pub view: Rect,
    pub height: f32,
    pub headings: Vec<(String, Rect)>,
    pub lines: Vec<Line>,
    pub picker: Option<picker::Layout>,
    pub nothing: Option<Rect>,
    /// How many cards go side by side.
    pub across: usize,
}

impl Page {
    pub fn at(&self, hot: Hot) -> Option<&Spot> {
        self.spots.iter().find(|s| s.hot == hot)
    }

    pub fn line(&self, at: At) -> Option<&Line> {
        self.lines.iter().find(|l| l.at == at)
    }

    fn put(&mut self, hot: Hot, rect: Rect, scrolls: bool) {
        self.spots.push(Spot { hot, rect, scrolls });
    }
}

/// A row's name and note in skin `t` (one of them goes by whether it's dark).
pub(super) fn names(at: At, t: &Theme) -> (&'static str, String) {
    let row = rows::get(at);
    if !values::shows(row, t) {
        return (row.name, needs(at));
    }
    match row.kind {
        Kind::Partner if !t.dark => ("Matching dark skin", "Used when Windows turns dark".into()),
        _ => (row.name, row.note.to_string()),
    }
}

/// What a row that does nothing now waits for: "Only when “Corners” is “Slanted”".
fn needs(at: At) -> String {
    let Some((key, is)) = rows::get(at).when else { return String::new() };
    if key == "see-through-parts" {
        return "Only with waves, or a picture behind the whole window".into();
    }
    let Some(other) = PARTS.iter().flat_map(|p| p.rows).find(|r| r.key == key) else { return String::new() };
    let (not, word) = is.strip_prefix('!').map_or(("", is), |w| (" not", w));
    let word = choices(other).iter().find(|c| c.0 == word).map_or(if word == "true" { "on" } else { "off" }, |c| c.1);
    format!("Only when \u{201c}{}\u{201d} is{not} \u{201c}{word}\u{201d}", other.name)
}

/// What a row's only colour says: its code, or what it follows.
pub(super) fn colour_words(s: &values::Shown) -> String {
    match (&s.follows, s.text.as_str()) {
        (Some(f), _) => values::follows_words(f),
        (None, "none") => "None".into(),
        (None, t) if t.contains(',') => "Gradient".into(),
        (None, t) => t.to_string(),
    }
}

/// What to say about a row's colour `i` that's hard to read.
fn hard_words(at: At, i: usize) -> String {
    match values::colours_in(rows::get(at)).get(i) {
        Some((_, name, _)) if !name.is_empty() && !name.starts_with("Text") => format!("\u{201c}{name}\u{201d} is hard to read here."),
        _ => "This text is hard to read here.".into(),
    }
}

fn note_style() -> TextStyle {
    TextStyle::new(Color::hex(0)).size(ksize::NOTE_FONT)
}

fn words(r: &mut Renderer, t: &str) -> f32 {
    r.measure(t, &TextStyle::new(Color::hex(0))).ceil()
}

/// Boxes `w` wide each, `h` tall, from (`x`, `y`), as many to a line as fit in `room`.
fn wrapped(widths: &[f32], h: f32, gap: f32, x: f32, y: f32, room: f32) -> Vec<Rect> {
    let (mut cx, mut cy) = (x, y);
    widths
        .iter()
        .map(|w| {
            let w = w.min(room);
            if cx > x && cx + w > x + room + 0.5 {
                cx = x;
                cy += h + gap;
            }
            cx += w + gap;
            Rect::new(cx - w - gap, cy, w, h)
        })
        .collect()
}

/// The far right and bottom of some boxes.
fn end_of(boxes: &[Rect]) -> (f32, f32) {
    boxes.iter().fold((0.0, 0.0), |(x, y): (f32, f32), b| (x.max(b.right()), y.max(b.bottom())))
}

fn moved(b: Rect, dx: f32, dy: f32) -> Rect {
    Rect::new(b.x + dx, b.y + dy, b.w, b.h)
}

/// A row's controls, laid out from (0, 0).
#[derive(Default)]
struct Controls {
    spots: Vec<(Hot, Rect)>,
    strip: Option<Rect>,
    w: f32,
    h: f32,
    /// They always go under the name.
    under: bool,
}

impl SkinWindow {
    /// How tall the bar at the top is.
    pub(super) fn top(&self, t: &Theme) -> f32 {
        if options::plain(t) { TOP } else { size::TITLE_H + UNDER_TITLE }
    }

    /// A spot as it is on the window now.
    pub(super) fn placed(&self, s: &Spot) -> Rect {
        if s.scrolls { self.on_page(s.rect) } else { s.rect }
    }

    /// Something of the page, as it is on the window now.
    pub(super) fn on_page(&self, b: Rect) -> Rect {
        moved(b, 0.0, self.page.view.y - self.scroller.offset)
    }

    pub(super) fn on_screen(&self, hot: Hot) -> Option<Rect> {
        self.page.at(hot).map(|s| self.placed(s))
    }

    pub(super) fn layout(&mut self, app: &AppState) {
        self.refresh(app);
        self.layout_dirty = false;
        let t = app.theme.clone();
        let mut page = Page::default();
        let plain = options::plain(&t);
        self.lay_top(&mut page, &t, app);
        let (w, h) = self.size;
        let top = self.top(&t);
        // The line at the bottom.
        let foot = h - EDGE - options::H;
        if self.edit {
            let panel_w = ((w - 3.0 * EDGE) * 0.42).max(PANEL_MIN).min((w - 3.0 * EDGE) * 0.6);
            let left = (w - 3.0 * EDGE - panel_w).max(0.0).floor();
            let r = &mut self.renderer;
            let bw = options::pick_icon_width(r, BEFORE);
            page.put(Hot::Before, Rect::new(EDGE, foot, bw, options::H), false);
            page.says = Rect::new(EDGE + bw + 12.0, foot, (left - bw - 12.0).max(0.0), options::H);
            let widths: Vec<f32> = PARTS.iter().map(|p| options::pick_icon_width(r, p.name)).collect();
            let parts = wrapped(&widths, options::H, 6.0, EDGE, 0.0, left);
            let parts_h = end_of(&parts).1;
            let parts_y = foot - EDGE - parts_h;
            for (i, b) in parts.iter().enumerate() {
                page.put(Hot::Part(i), moved(*b, 0.0, parts_y), false);
            }
            page.picture = super::mini::fitted(&t, Rect::new(EDGE, top, left, (parts_y - EDGE - top).max(0.0)), self.room);
            page.panel = Rect::new(2.0 * EDGE + left, top, panel_w, (h - EDGE - top).max(0.0));
            let inset = if plain { 1.0 } else { 2.0 };
            page.view = page.panel.inset(inset, inset);
            self.lay_settings(&mut page, &t, app);
        } else {
            self.lay_cards(&mut page, app, top, foot);
        }
        self.page = page;
        self.scroller.set_extent(self.page.height, self.page.view.h);
        let b = self.border();
        let in_bar = self.page.spots.iter().filter(|s| !s.scrolls && s.rect.y < if plain { TOP } else { size::TITLE_H }).map(|s| moved(s.rect, b, b)).collect();
        super::DRAG_BAR.with(|d| *d.borrow_mut() = (b + if plain { TOP } else { size::TITLE_H }, in_bar));
    }

    fn lay_top(&mut self, page: &mut Page, t: &Theme, app: &AppState) {
        let plain = options::plain(t);
        let w = self.size.0;
        let r = &mut self.renderer;
        let close = Rect::new(w - ksize::CLOSE_W, 0.0, ksize::CLOSE_W, if plain { TOP } else { size::TITLE_H });
        let (mut x, y) = if plain {
            page.title = Rect::new(PAD, 0.0, r.measure(super::TITLE, &TextStyle::new(Color::hex(0)).semibold()).ceil() + 2.0, TOP);
            (page.title.right() + 18.0, (TOP - options::H) / 2.0)
        } else {
            page.title = Rect::new(0.0, 0.0, w - ksize::CLOSE_W, size::TITLE_H);
            (EDGE, size::TITLE_H + (UNDER_TITLE - options::H) / 2.0)
        };
        let mut strip = |page: &mut Page, r: &mut Renderer, labels: [&str; 2], hots: [Hot; 2]| {
            let (all, each) = options::place(r, &labels, 0.0, y);
            let dx = x - all.x;
            page.strips.push(moved(all, dx, 0.0));
            for (hot, b) in hots.into_iter().zip(each) {
                page.put(hot, moved(b, dx, 0.0), false);
            }
            x += all.w + 12.0;
        };
        strip(page, r, ["Skins", "Edit"], [Hot::View(false), Hot::View(true)]);
        if self.edit {
            strip(page, r, ["Simple", "Everything"], [Hot::All(false), Hot::All(true)]);
        }
        let end = if plain { close.x - 4.0 } else { w - EDGE };
        let undo = Rect::new(end - 2.0 * options::H - 4.0, y, options::H, options::H);
        if self.edit {
            let sw = (undo.x - x - 90.0).clamp(110.0, 210.0);
            let b = Rect::new(x, y, sw, options::H);
            page.put(Hot::Search, b, false);
            if !self.query.is_empty() {
                page.put(Hot::SearchClear, Rect::new(b.right() - 26.0, b.y + 2.0, 24.0, b.h - 4.0), false);
            }
            x = b.right() + 12.0;
        }
        page.skin = Rect::new(x, y, (undo.x - 8.0 - x).max(0.0), options::H);
        page.put(Hot::Undo, undo, false);
        page.put(Hot::Redo, moved(undo, options::H + 4.0, 0.0), false);
        page.put(Hot::Close, close, false);
        let _ = app;
    }

    /// The rows to show, under their headings.
    pub(super) fn groups(&self, app: &AppState) -> Vec<(&'static str, Vec<At>)> {
        let t = &app.theme;
        if !self.query.trim().is_empty() {
            return PARTS
                .iter()
                .enumerate()
                .map(|(p, part)| (part.name, (0..part.rows.len()).map(|r| (p, r)).filter(|at| rows::found(*at, &self.query)).collect()))
                .filter(|(_, found): &(_, Vec<At>)| !found.is_empty())
                .collect();
        }
        let shown = |at: &At| values::shows(rows::get(*at), t);
        if app.settings.skins_all {
            vec![(PARTS[self.part].name, (0..PARTS[self.part].rows.len()).map(|r| (self.part, r)).filter(shown).collect())]
        } else {
            vec![(SIMPLE_TITLE, rows::simple().into_iter().filter(shown).collect())]
        }
    }

    fn lay_settings(&mut self, page: &mut Page, t: &Theme, app: &AppState) {
        let lane = self.bar.place(page.view).lane.w;
        let x = page.view.x + PAD;
        let room = (page.view.w - PAD - (lane + 6.0).max(PAD)).max(200.0);
        let groups = self.groups(app);
        let mut y = 6.0;
        if groups.is_empty() {
            page.nothing = Some(Rect::new(x, y + 8.0, room, 30.0));
        }
        if self.dragging.is_none() {
            // (Not while something is dragged: nothing may move under the mouse then.)
            self.hard = self.hard_colours();
        }
        for (heading, ats) in groups {
            page.headings.push((heading.to_string(), Rect::new(x, y, room, HEADING_H)));
            y += HEADING_H;
            for (n, at) in ats.into_iter().enumerate() {
                y = self.lay_row(page, at, n > 0, x, y, room, t, app);
            }
            y += 10.0;
        }
        if page.picker.is_none() {
            self.picker = None;
        }
        page.height = y + 4.0;
    }

    /// The colours that are hard to read: their rows, and which of the row's they are.
    fn hard_colours(&self) -> Vec<(At, usize)> {
        let list = |at: At| values::colours_in(rows::get(at)).iter().enumerate();
        rows::all().flat_map(|at| list(at).filter(|(_, c)| values::hard_to_read(c.0, &self.colours)).map(move |(i, _)| (at, i))).collect()
    }

    /// One row at `y`. Returns where the next goes.
    #[allow(clippy::too_many_arguments)]
    fn lay_row(&mut self, page: &mut Page, at: At, line: bool, x: f32, y: f32, room: f32, t: &Theme, app: &AppState) -> f32 {
        let (name, note) = names(at, t);
        let name_w = words(&mut self.renderer, name);
        let mut controls = self.controls(at, room, t, app);
        // (What a setting waits for takes some words.)
        controls.under |= !values::shows(rows::get(at), t);
        // Beside the name when there's room for both, else under it.
        let beside = !controls.under && name_w + APART + controls.w <= room;
        let names_w = if beside { room - APART - controls.w } else { room };
        let style = TextStyle::new(Color::hex(0));
        let r = &mut self.renderer;
        let name_lines = kit::wrap(r, name, &style, names_w);
        let note_lines = if note.is_empty() { Vec::new() } else { kit::wrap(r, &note, &note_style(), names_w) };
        let said_h = name_lines.len() as f32 * NAME_H + note_lines.len() as f32 * NOTE_H;
        let h = if beside { said_h.max(controls.h) + 2.0 * ROW_PAD } else { said_h + 6.0 + controls.h + 2.0 * ROW_PAD }.max(ROW_H);
        let mut ty = if beside { y + ((h - said_h) / 2.0).round() } else { y + ROW_PAD };
        let mut put = |lines: Vec<String>, h: f32| -> Vec<(String, Rect)> {
            lines
                .into_iter()
                .map(|l| {
                    ty += h;
                    (l, Rect::new(x, ty - h, names_w, h))
                })
                .collect()
        };
        let (name, note) = (put(name_lines, NAME_H), put(note_lines, NOTE_H));
        let (dx, dy) = if beside { (x + room - controls.w, y + ((h - controls.h) / 2.0).round()) } else { (x, y + ROW_PAD + said_h + 6.0) };
        for (hot, b) in controls.spots {
            page.put(hot, moved(b, dx, dy), true);
        }
        let mut next = y + h;
        // The open picker comes right under its row, whatever there is to say about the colours.
        if let Some(p) = self.picker.clone().filter(|p| p.at == at) {
            let now = self.shown(p.key);
            let l = p.layout(&mut self.renderer, t, x, next, room, &now, &self.used);
            next = l.rect.bottom() + 10.0;
            for (pick, b) in &l.spots {
                page.put(Hot::Pick(*pick), *b, true);
            }
            page.picker = Some(l);
        }
        let mut hard = Vec::new();
        for i in self.hard.iter().filter(|h| h.0 == at).map(|h| h.1).collect::<Vec<_>>() {
            let text = hard_words(at, i);
            let bw = options::button_width(&mut self.renderer, t, READABLE);
            let tw = words(&mut self.renderer, &text);
            let one = tw + 12.0 + bw + 16.0 <= room;
            let b = Rect::new(x, next, room, if one { 38.0 } else { 62.0 });
            let by = if one { b.y + 5.0 } else { b.y + 29.0 };
            page.put(Hot::Fix(at, i), Rect::new(if one { b.right() - bw - 5.0 } else { b.x + 10.0 }, by, bw, options::H), true);
            hard.push((text, b));
            next = b.bottom() + 6.0;
        }
        page.lines.push(Line { at, rect: Rect::new(x, y, room, h), line, name, note, strip: controls.strip.map(|s| moved(s, dx, dy)), hard });
        next
    }

    /// Row `at`'s controls in `room`.
    fn controls(&mut self, at: At, room: f32, t: &Theme, app: &AppState) -> Controls {
        let row = rows::get(at);
        let mut c = Controls { h: options::H, ..Controls::default() };
        match row.kind {
            Kind::Colours(list) => {
                let widths: Vec<f32> = list
                    .iter()
                    .map(|(key, name, _)| {
                        let shown = self.shown(key);
                        let one = name.is_empty();
                        let text = if one { colour_words(&shown) } else { name.to_string() };
                        let link = if !one && shown.follows.is_some() { LINK } else { 0.0 };
                        (5.0 + SWATCH + 8.0 + words(&mut self.renderer, &text) + link + 10.0).min(room)
                    })
                    .collect();
                let boxes = wrapped(&widths, CHIP_H, GAP, 0.0, 0.0, room);
                (c.w, c.h) = end_of(&boxes);
                c.under = c.h > CHIP_H;
                c.spots = boxes.into_iter().enumerate().map(|(i, b)| (Hot::Colour(at, i), b)).collect();
            }
            Kind::Slider(min, max, _) => {
                // (Every slider's number has the same room, so the sliders stand under each other.)
                let least = words(&mut self.renderer, "+300%");
                let number = values::value_width(&mut self.renderer, row.key, min, max).max(least) + 16.0;
                if values::auto(row.key, t).is_some() {
                    let w = words(&mut self.renderer, "Auto") + 24.0;
                    c.spots.push((Hot::Auto(at), Rect::new(0.0, 2.0, w, options::PICK_H)));
                    c.w = w + GAP;
                }
                c.spots.push((Hot::Slide(at), Rect::new(c.w, 4.0, SLIDER_W, 20.0)));
                c.spots.push((Hot::Number(at), Rect::new(c.w + SLIDER_W + GAP, 0.0, number, options::H)));
                c.w += SLIDER_W + GAP + number;
            }
            Kind::Choice(_) | Kind::List(_) => {
                let labels: Vec<&str> = choices(row).iter().map(|l| l.1).collect();
                let r = &mut self.renderer;
                if in_a_strip(row, app.settings.option_style) {
                    let (all, each) = options::place(r, &labels, 0.0, 0.0);
                    if all.w <= room {
                        c.strip = Some(moved(all, -all.x, 0.0));
                        c.spots = each.into_iter().enumerate().map(|(i, b)| (Hot::Choice(at, i), moved(b, -all.x, 0.0))).collect();
                        c.w = all.w;
                        return c;
                    }
                }
                c.w = options::dropdown_width(r, t, labels, 120.0, room);
                c.spots = vec![(Hot::Drop(at), Rect::new(0.0, 0.0, c.w, options::H))];
            }
            Kind::Switch => {
                let (w, h) = if options::plain(t) { (options::SWITCH_W, options::SWITCH_H) } else { (ksize::TOGGLE_W, ksize::TOGGLE_H) };
                (c.w, c.h) = (w, h);
                c.spots = vec![(Hot::Switch(at), Rect::new(0.0, 0.0, w, h))];
            }
            Kind::Font | Kind::Partner => {
                let now = self.list_words(at, app);
                c.w = options::dropdown_width(&mut self.renderer, t, [now.as_str()], 170.0, room);
                c.spots = vec![(Hot::Drop(at), Rect::new(0.0, 0.0, c.w, options::H))];
            }
            Kind::Text => {
                c.w = 170.0;
                c.spots = vec![(Hot::Text(at), Rect::new(0.0, 0.0, c.w, options::H))];
            }
            Kind::Picture => {
                let n = self.offered(app).len() + 1;
                let boxes = wrapped(&vec![THUMB.0; n + 1], THUMB.1, GAP, 0.0, 0.0, room);
                (c.w, c.h) = end_of(&boxes);
                c.under = true;
                c.spots = boxes.iter().enumerate().map(|(i, b)| (if i < n { Hot::Thumb(at, i) } else { Hot::Browse(at) }, *b)).collect();
            }
            Kind::Place => {
                let grid = 3.0 * CELL + 2.0 * 4.0;
                // (Exactly the shape of what the wallpaper lies over: lower when that's very wide.)
                let shape = self.room.0.max(1.0) / self.room.1.max(1.0);
                let w = (PAD_H * shape).min((room - grid - 14.0).min(220.0)).max(24.0);
                let h = (w / shape).min(PAD_H);
                c.spots.push((Hot::Pad(at), Rect::new(0.0, ((PAD_H - h) / 2.0).round(), w, h)));
                let gy = (PAD_H - grid) / 2.0;
                for i in 0..9 {
                    let (gx, gy) = (w + 14.0 + (i % 3) as f32 * (CELL + 4.0), gy + (i / 3) as f32 * (CELL + 4.0));
                    c.spots.push((Hot::Grid(at, i), Rect::new(gx, gy, CELL, CELL)));
                }
                (c.w, c.h) = (w + 14.0 + grid, PAD_H);
            }
        }
        c
    }

    fn lay_cards(&mut self, page: &mut Page, app: &AppState, top: f32, foot: f32) {
        self.read_cards(app);
        let (w, t) = (self.size.0, &app.theme);
        page.view = Rect::new(0.0, top, w, (foot - EDGE - top).max(0.0));
        let lane = self.bar.place(page.view).lane.w;
        let room = (w - EDGE - lane.max(EDGE)).max(CARD_MIN);
        page.across = (((room + CARD_GAP) / (CARD_MIN + CARD_GAP)).floor() as usize).max(1);
        let cw = ((room - (page.across - 1) as f32 * CARD_GAP) / page.across as f32).floor();
        let ch = (cw * 0.56).round() + CARD_NAME;
        let edit_w = words(&mut self.renderer, "Edit") + 24.0;
        for i in 0..self.cards.len() {
            let (cx, cy) = (EDGE + (i % page.across) as f32 * (cw + CARD_GAP), 2.0 + (i / page.across) as f32 * (ch + CARD_GAP));
            let b = Rect::new(cx, cy, cw, ch);
            page.put(Hot::Card(i), b, true);
            let y = b.bottom() - CARD_NAME / 2.0 - options::H / 2.0;
            let more = Rect::new(b.right() - 10.0 - options::H, y, options::H, options::H);
            page.put(Hot::CardEdit(i), Rect::new(more.x - 6.0 - edit_w, y, edit_w, options::H), true);
            page.put(Hot::CardMore(i), more, true);
            page.height = b.bottom() + 6.0;
        }
        let r = &mut self.renderer;
        let mut x = EDGE;
        for (hot, label) in [(Hot::New, "New skin"), (Hot::Import, "Import\u{2026}"), (Hot::Folder, "Open skins folder")] {
            let bw = options::button_width(r, t, label);
            page.put(hot, Rect::new(x, foot, bw, options::H), false);
            x += bw + GAP;
        }
        page.says = Rect::new(x + 6.0, foot, (w - x - 6.0 - EDGE).max(0.0), options::H);
    }

    // ------------------------------------------------------------ what is where

    /// What is at `p`.
    pub(super) fn target_at(&self, p: Point) -> Option<Hot> {
        let view = self.page.view;
        if self.scroller.thumb(self.bar.track(view)).is_some_and(|b| b.inset(-3.0, 0.0).contains(p)) {
            return Some(Hot::Bar);
        }
        let on = |s: &&Spot| (!s.scrolls || view.contains(p)) && grown(s.hot, self.placed(s)).contains(p);
        if let Some(s) = self.page.spots.iter().rev().find(on) {
            return Some(s.hot);
        }
        if self.edit && self.page.picture.contains(p) {
            return self.spots.iter().rev().find(|s| s.1.contains(p)).map(|s| Hot::Picture(s.0));
        }
        None
    }

    /// Whether `hot` can be used now.
    pub(super) fn enabled(&self, hot: Hot, app: &AppState) -> bool {
        match hot {
            Hot::Undo => self.can_undo(app, false),
            Hot::Redo => self.can_undo(app, true),
            Hot::Before => self.before.is_some() || self.first(app).is_some(),
            Hot::Fix(..) | Hot::Pick(_) | Hot::Thumb(..) | Hot::Browse(_) => self.can_change(app),
            Hot::Colour(at, _) | Hot::Choice(at, _) | Hot::Drop(at) | Hot::Switch(at) | Hot::Slide(at) | Hot::Number(at) | Hot::Auto(at) | Hot::Text(at) | Hot::Pad(at) | Hot::Grid(at, _) => {
                self.works(at, app)
            }
            _ => true,
        }
    }

    /// The one that's picked of the ones side by side that `hot` is one of.
    pub(super) fn is_on(&self, hot: Hot, app: &AppState) -> bool {
        let t = &app.theme;
        match hot {
            Hot::View(e) => e == self.edit,
            Hot::All(a) => a == app.settings.skins_all,
            Hot::Part(p) => app.settings.skins_all && self.query.is_empty() && p == self.part,
            Hot::Before => self.before.is_some(),
            Hot::Choice(at, n) => choices(rows::get(at)).get(n).is_some_and(|c| c.0 == values::word_of(rows::get(at).key, t)),
            Hot::Auto(at) => values::auto(rows::get(at).key, t) == Some(true),
            Hot::Thumb(_, 0) => t.wallpaper.is_empty(),
            Hot::Thumb(_, n) => self.offered(app).get(n - 1).is_some_and(|p| super::pictures::same_path(p, &t.wallpaper)),
            Hot::Grid(_, i) => !t.wallpaper.is_empty() && values::grid_place(i) == (values::number_of("across", t), values::number_of("down", t)),
            Hot::Card(i) => self.cards.get(i).is_some_and(|c| c.id.eq_ignore_ascii_case(&app.settings.skin)),
            _ => false,
        }
    }

    /// Whether the option style is drop-downs (the page is laid out again when it changes).
    pub(super) fn drops(app: &AppState) -> bool {
        app.settings.option_style == OptionStyle::DropDowns
    }
}

/// A spot's room for the mouse: a little more than it shows for the thin ones.
fn grown(hot: Hot, b: Rect) -> Rect {
    match hot {
        Hot::Switch(_) => b.inset(-4.0, -6.0),
        Hot::Slide(_) | Hot::Pick(picker::Pick::SeeThrough | picker::Pick::Hue) => b.inset(0.0, -4.0),
        _ => b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boxes_go_on_the_next_line_when_one_is_full() {
        let b = wrapped(&[50.0, 50.0, 50.0], 30.0, 10.0, 5.0, 0.0, 120.0);
        assert_eq!(b.iter().map(|b| (b.x, b.y)).collect::<Vec<_>>(), [(5.0, 0.0), (65.0, 0.0), (5.0, 40.0)]);
        assert_eq!(wrapped(&[500.0], 30.0, 10.0, 0.0, 0.0, 120.0)[0].w, 120.0, "never wider than the room");
    }

    /// A setting the search found that does nothing now says what it waits for.
    #[test]
    fn a_setting_that_waits_says_for_what() {
        let at = |name: &str| rows::all().find(|a| rows::get(*a).name == name).unwrap();
        assert_eq!(needs(at("Slant")), "Only when \u{201c}Corners\u{201d} is \u{201c}Slanted\u{201d}");
        assert_eq!(needs(at("Ridge colour")), "Only when \u{201c}Ridges in the middle\u{201d} is \u{201c}on\u{201d}");
        assert_eq!(needs(at("Words in capitals")), "Only when \u{201c}Sort and View show\u{201d} is not \u{201c}Icons\u{201d}");
        assert_eq!(needs(at("See-through sidebar")), "Only with waves, or a picture behind the whole window");
        for a in rows::all().filter(|a| rows::get(*a).when.is_some()) {
            assert!(!needs(a).is_empty(), "{}", rows::get(a).name);
        }
    }
}
