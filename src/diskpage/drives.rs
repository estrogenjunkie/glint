//! All drives: a column per drive, its free space as a dashed box on top and under it the big things
//! on it, as big as they are and in their type's colour. A click on one opens its folder.

use super::things::{big_things, box_color, ink_on, percent, squares, Is, Thing, SMALLER};
use crate::diskpage::diskspace::{Kind, Look};
use crate::folder;
use crate::menu::lucide;
use crate::render::{Align, Renderer, TextStyle};
use crate::theme::{Color, Theme};
use crate::ui::{Point, Rect};

/// Between two columns.
const GAP: f32 = 14.0;
/// The line over each column: the drive's name and how full it is.
pub const HEAD_H: f32 = 46.0;
/// A drive this full (percent) says so in amber.
const NEARLY_FULL: u64 = 85;
/// The other drives' columns while one is widened.
const SIDE_W: f32 = 124.0;

/// How wide the columns are.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Wide {
    #[default]
    Equal,
    /// By how big each drive is.
    ToScale,
    /// This drive ("C:\\") wide, the others narrow.
    One(String),
}

/// A drive for the columns.
pub struct DriveIn<'a> {
    pub root: &'a str,
    pub name: &'a str,
    pub total: u64,
    pub free: u64,
    pub look: Option<&'a Look>,
}

pub struct Column {
    /// The drive itself.
    pub thing: Thing,
    pub total: u64,
    pub free: u64,
    pub head: Rect,
    pub free_box: Rect,
    /// Where its things go (or how far its scan is).
    pub body: Rect,
    pub scanned: bool,
    kinds: [u64; 9],
}

pub struct Block {
    pub thing: Thing,
    pub rect: Rect,
    /// Its words, each with its own place in the box.
    lines: Vec<(String, Rect, f32, bool)>,
    /// A narrow, tall box: its name runs downwards, a line each.
    down: Vec<(String, Point)>,
    sign: bool,
}

#[derive(Clone, PartialEq, Default)]
pub struct Key {
    pub drives: Vec<(String, usize, u64)>,
    pub area: (f32, f32, f32, f32),
    pub wide: Wide,
    pub font: u32,
}

#[derive(Default)]
pub struct Drives {
    pub wide: Wide,
    /// Only this type is lit up.
    pub lit: Option<Kind>,
    pub columns: Vec<Column>,
    pub blocks: Vec<Block>,
    /// What each type takes on all of them, biggest first.
    pub kinds: Vec<(Kind, u64)>,
    key: Option<Key>,
}

/// Each column's width out of `w`.
fn widths(totals: &[(&str, u64)], wide: &Wide, w: f32) -> Vec<f32> {
    let n = totals.len().max(1) as f32;
    let room = (w - GAP * (n - 1.0)).max(n);
    let all: u64 = totals.iter().map(|t| t.1).sum::<u64>().max(1);
    match wide {
        // (A small drive beside a huge one still has room for its name.)
        Wide::ToScale => {
            let least = (room / n).min(70.0);
            let spare = room - least * n;
            totals.iter().map(|t| least + spare * (t.1 as f64 / all as f64) as f32).collect()
        }
        Wide::One(root) if totals.iter().any(|t| t.0 == root) && totals.len() > 1 => {
            let side = SIDE_W.min(room / n);
            totals.iter().map(|t| if t.0 == root { room - side * (n - 1.0) } else { side }).collect()
        }
        _ => vec![room / n; totals.len()],
    }
}

/// What a block is called: the small things of a folder by their folder's name.
pub fn title(t: &Thing) -> &str {
    if t.is == Is::Small && !t.rel.is_empty() { folder::file_name(&t.rel) } else { &t.name }
}

/// The folder a thing is in, for the line under its size ("Steam").
fn home_of(t: &Thing) -> &str {
    let mut parts = t.rel.rsplit('\\').skip(1);
    match parts.next() {
        // (Steam keeps games in steamapps\common: that says nothing.)
        Some("common") => "Steam",
        Some(p) => p,
        None => "",
    }
}

impl Drives {
    pub fn lay_out(&mut self, r: &mut Renderer, key: Key, drives: &[DriveIn]) {
        if self.key.as_ref() == Some(&key) {
            return;
        }
        self.columns.clear();
        self.blocks.clear();
        let mut kinds = [0u64; 9];
        let (ax, ay, aw, ah) = key.area;
        let totals: Vec<(&str, u64)> = drives.iter().map(|d| (d.root, d.total)).collect();
        let mut x = ax;
        for (d, w) in drives.iter().zip(widths(&totals, &key.wide, aw)) {
            let map = Rect::new(x, ay + HEAD_H, w, (ah - HEAD_H).max(0.0));
            let free_h = (map.h as f64 * d.free as f64 / d.total.max(1) as f64) as f32;
            let body = Rect::new(x, map.y + free_h, w, map.h - free_h);
            self.columns.push(Column {
                thing: Thing { drive: d.root.into(), rel: String::new(), is: Is::Drive, name: d.name.into(), size: d.total.saturating_sub(d.free), kind: Kind::Other, date: 0, items: 0 },
                total: d.total,
                free: d.free,
                head: Rect::new(x, ay, w, HEAD_H),
                free_box: Rect::new(x, map.y, w, (free_h - 3.0).max(0.0)),
                body,
                scanned: d.look.is_some(),
                kinds: d.look.map_or([0; 9], |l| l.kinds),
            });
            if let Some(look) = d.look {
                for (sum, k) in kinds.iter_mut().zip(look.kinds) {
                    *sum += k;
                }
                for (thing, rect) in place(big_things(look), body) {
                    self.blocks.push(block(r, thing, rect));
                }
            }
            x += w + GAP;
        }
        self.kinds = Kind::ALL.iter().map(|&k| (k, kinds[k.index()])).filter(|k| k.1 >= crate::diskpage::diskspace::SHOWN).collect();
        self.kinds.sort_by(|a, b| b.1.cmp(&a.1));
        self.key = Some(key);
    }

    pub fn paint_head(&self, r: &mut Renderer, theme: &Theme, i: usize, hover: bool, hover_open: bool, open: Rect) {
        let c = &self.columns[i];
        if hover {
            r.fill_paint(Rect::new(c.head.x, c.head.y, c.head.w - open.w - 2.0, c.head.h - 4.0), theme.radius.min(6.0), &theme.hover_paint);
        }
        let x = c.head.x + 6.0;
        let w = (c.head.w - open.w - 12.0).max(0.0);
        let style = TextStyle::new(theme.text_strong).size(13.5).semibold();
        // (Too narrow for its name: "C:".)
        let name = if r.measure(&c.thing.name, &style) <= w { c.thing.name.as_str() } else { &c.thing.drive[..2] };
        r.text(name, Rect::new(x, c.head.y + 3.0, w, 19.0), &style);
        let full = c.thing.size * 100 / c.total.max(1);
        let words = format!("{full}% full");
        let style = TextStyle::new(if full >= NEARLY_FULL { super::GREW } else { theme.text });
        let fw = r.measure(&words, &style) + 1.0;
        r.text(&words, Rect::new(x, c.head.y + 22.0, fw.min(w), 17.0), &style);
        let more = match self.lit {
            Some(k) => format!(" \u{b7} {} {}", k.name(), folder::format_size(c.kinds[k.index()])),
            None => format!(" \u{b7} {} free", folder::format_size(c.free)),
        };
        let style = TextStyle::new(theme.muted);
        // (Left out whole in a narrow column: half a number would be a wrong one.)
        if fw + r.measure(&more, &style) <= w {
            r.text(&more, Rect::new(x + fw, c.head.y + 22.0, w - fw, 17.0), &style);
        }
        if hover_open {
            r.fill_paint(open, theme.radius.min(6.0), &theme.hover_paint);
        }
        lucide::draw_at(r, lucide::SQUARE_ARROW_OUT_UP_RIGHT, Point::new(open.x + open.w / 2.0, open.y + open.h / 2.0), 14.0, if hover_open { theme.text_strong } else { theme.muted });
    }

    pub fn paint_free(&self, r: &mut Renderer, theme: &Theme, i: usize) {
        let c = &self.columns[i];
        if c.free_box.h < 2.0 {
            return;
        }
        let b = c.free_box.inset(0.6, 0.6);
        r.dash_round_rect(b, theme.radius.min(6.0), 1.2, theme.muted.with_alpha(0.5));
        let words = format!("{} free", folder::format_size(c.free));
        for size in [19.0, 13.0] {
            let style = TextStyle::new(theme.muted).size(size).align(Align::Center);
            if (size < 14.0 || b.h > 120.0) && b.h >= size * 1.6 && r.measure(&words, &style) + 12.0 <= b.w {
                return r.text(&words, b, &style);
            }
        }
    }

    pub fn paint_block(&self, r: &mut Renderer, theme: &Theme, i: usize, hover: bool) {
        let b = &self.blocks[i];
        let dim = self.lit.is_some_and(|k| k != b.thing.kind);
        let strength = match (dim, hover, self.lit.is_some()) {
            (true, false, _) => 0.09,
            (_, true, _) => 0.58,
            (_, _, true) => 0.54,
            _ => 0.43,
        };
        let fill = box_color(theme, b.thing.kind, strength);
        let ink = if dim && !hover { theme.disabled } else { ink_on(fill) };
        r.fill_round_rect(b.rect, 4.0, fill);
        if hover {
            r.stroke_round_rect(b.rect.inset(0.75, 0.75), 3.5, 1.5, theme.text_strong);
        }
        r.push_clip(b.rect);
        for (text, at, size, bold) in &b.lines {
            let mut style = TextStyle::new(if *bold { ink } else { ink.with_alpha(ink.a * 0.86) }).size(*size);
            if *bold {
                style = style.semibold();
            }
            r.text(text, *at, &style);
        }
        for (text, at) in &b.down {
            r.text_turned(text, *at, std::f32::consts::FRAC_PI_2, &TextStyle::new(ink).size(11.5).semibold());
        }
        r.pop_clip();
        if b.sign {
            lucide::draw_at(r, lucide::SQUARE_ARROW_OUT_UP_RIGHT, Point::new(b.rect.right() - 13.0, b.rect.bottom() - 13.0), 13.0, ink.with_alpha(ink.a * 0.75));
        }
    }

    /// What is said about block `i` beside the mouse.
    pub fn tip(&self, i: usize) -> Option<Vec<String>> {
        let t = &self.blocks.get(i)?.thing;
        let name = if t.is == Is::Small && !t.rel.is_empty() { format!("{SMALLER} in {}", title(t)) } else { t.name.clone() };
        let drive = self.columns.iter().find(|c| c.thing.drive == t.drive)?;
        let mut out = vec![name, format!("{} \u{b7} {} of {}", folder::format_size(t.size), percent(t.size, drive.total), &t.drive[..2])];
        if t.has_path() {
            out.push(t.path());
        }
        Some(out)
    }
}

/// `things` as boxes in `body`: each type together, its things biggest first.
fn place(things: Vec<Thing>, body: Rect) -> Vec<(Thing, Rect)> {
    let mut groups: Vec<(u64, Vec<Thing>)> = Kind::ALL.iter().map(|_| (0, Vec::new())).collect();
    for t in things {
        let g = &mut groups[t.kind.index()];
        g.0 += t.size;
        g.1.push(t);
    }
    groups.retain(|g| g.0 > 0);
    groups.sort_by(|a, b| b.0.cmp(&a.0));
    let sizes: Vec<u64> = groups.iter().map(|g| g.0).collect();
    let boxes = squares(&sizes, body);
    let mut out = Vec::new();
    for ((_, things), area) in groups.into_iter().zip(boxes) {
        let sizes: Vec<u64> = things.iter().map(|t| t.size).collect();
        out.extend(things.into_iter().zip(squares(&sizes, area)));
    }
    out
}

/// A thing's box with its words, as big as they fit.
fn block(r: &mut Renderer, thing: Thing, at: Rect) -> Block {
    // (Two DIPs between two boxes.)
    let rect = Rect::new(at.x, at.y, (at.w - 2.0).max(1.0), (at.h - 2.0).max(1.0));
    let name = title(&thing).to_string();
    let short = short_name(&name).to_string();
    let size = folder::format_size(thing.size);
    let mut out = Block { thing, rect, lines: Vec::new(), down: Vec::new(), sign: false };
    let area = rect.w * rect.h;
    for (font, words, pad) in [(18.0, &name, 7.0), (15.0, &name, 7.0), (13.0, &name, 7.0), (11.5, &name, 7.0), (11.5, &short, 4.0)] {
        if font == 18.0 && area < 13_000.0 || font == 15.0 && area < 6_500.0 {
            continue;
        }
        let w = rect.w - 2.0 * pad;
        let style = TextStyle::new(Color::hex(0)).size(font).semibold();
        let Some(lines) = wrap(words, w - 1.0, 4, |t| r.measure(t, &style)) else { continue };
        let line_h = (font * 1.24_f32).round();
        let words_h = lines.len() as f32 * line_h;
        if words_h + 4.0 > rect.h {
            continue;
        }
        let small = TextStyle::new(Color::hex(0)).size(11.5);
        let two = words_h + 23.0 <= rect.h && r.measure(&size, &small) <= w;
        let home = home_of(&out.thing).to_string();
        let three = two && !home.is_empty() && words_h + 40.0 <= rect.h && r.measure(&home, &small) <= w && !name.starts_with(&home);
        let mut y = rect.y + if words_h + 12.0 > rect.h { (rect.h - words_h) / 2.0 } else { 5.0 };
        for l in lines {
            out.lines.push((l, Rect::new(rect.x + pad, y, w, line_h), font, true));
            y += line_h;
        }
        for l in [Some(size).filter(|_| two), Some(home).filter(|_| three)].into_iter().flatten() {
            out.lines.push((l, Rect::new(rect.x + pad, y, w, 16.0), 11.5, false));
            y += 16.0;
        }
        out.sign = rect.w > 70.0 && rect.bottom() - y > 26.0;
        return out;
    }
    // Too narrow for a line: the name runs downwards.
    if rect.w >= 19.0 {
        let style = TextStyle::new(Color::hex(0)).size(11.5).semibold();
        let most = ((rect.w - 4.0) / 15.0) as usize;
        if let Some(lines) = wrap(&short, rect.h - 11.0, most, |t| r.measure(t, &style)) {
            let mut x = rect.x + rect.w / 2.0 + (lines.len() as f32 - 1.0) * 7.5;
            for l in lines {
                let w = r.measure(&l, &style);
                out.down.push((l, Point::new(x, rect.y + 6.0 + w / 2.0)));
                x -= 15.0;
            }
        }
    }
    out
}

/// A name without what is in brackets at its end and without its file type.
fn short_name(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i > 0 && (2..=5).contains(&(name.len() - i - 1)) && name[i + 1..].bytes().all(|b| b.is_ascii_alphanumeric()) => &name[..i],
        _ => name,
    }
}

/// `text` in at most `most` lines of whole words, each no wider than `w`; None when it doesn't fit.
pub fn wrap(text: &str, w: f32, most: usize, mut measure: impl FnMut(&str) -> f32) -> Option<Vec<String>> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        if let Some(last) = lines.last_mut() {
            let both = format!("{last} {word}");
            if measure(&both) <= w {
                *last = both;
                continue;
            }
        }
        if lines.len() == most || measure(word) > w {
            return None;
        }
        lines.push(word.to_string());
    }
    (!lines.is_empty()).then_some(lines)
}

#[cfg(test)]
mod tests {
    use super::super::things::tests::{sample, GB};
    use super::*;

    #[test]
    fn columns_share_the_width() {
        let drives = [("C:\\", 1000 * GB), ("D:\\", 3000 * GB), ("X:\\", 100 * GB)];
        let all = |w: &Wide| widths(&drives, w, 928.0);
        assert_eq!(all(&Wide::Equal), [300.0; 3]);
        assert_eq!(all(&Wide::One("D:\\".into())), [124.0, 652.0, 124.0]);
        assert_eq!(all(&Wide::One("E:\\".into())), [300.0; 3], "a drive that's gone");
        let scale = all(&Wide::ToScale);
        assert!(scale[1] > 2.0 * scale[0] && scale[2] >= 70.0 && (scale.iter().sum::<f32>() - 900.0).abs() < 0.01, "{scale:?}");
        assert_eq!(widths(&drives[..1], &Wide::One("C:\\".into()), 500.0), [500.0]);
        assert!(widths(&[], &Wide::Equal, 500.0).is_empty());
    }

    #[test]
    fn a_types_things_stand_together() {
        let look = sample();
        let body = Rect::new(0.0, 100.0, 280.0, 400.0);
        let boxes = place(big_things(&look), body);
        let games: Vec<&Rect> = boxes.iter().filter(|b| b.0.kind == Kind::Games).map(|b| &b.1).collect();
        assert_eq!(games.len(), 3, "two games, and Steam's own small files");
        let area: f32 = games.iter().map(|b| b.w * b.h).sum();
        assert!((area - 280.0 * 400.0 * 0.4).abs() < 5.0, "240 of 600 GB");
        let (left, right) = (games.iter().map(|b| b.x).fold(f32::MAX, f32::min), games.iter().map(|b| b.right()).fold(0.0, f32::max));
        let (top, bottom) = (games.iter().map(|b| b.y).fold(f32::MAX, f32::min), games.iter().map(|b| b.bottom()).fold(0.0, f32::max));
        assert!(((right - left) * (bottom - top) - area).abs() < 5.0, "one block of games");
    }

    #[test]
    fn names_fit_their_box() {
        let w = |t: &str| t.chars().count() as f32 * 10.0;
        assert_eq!(wrap("Red Dead Redemption 2", 120.0, 4, w).unwrap(), ["Red Dead", "Redemption 2"]);
        assert_eq!(wrap("Red Dead Redemption 2", 90.0, 4, w), None, "Redemption is wider");
        assert_eq!(wrap("a b c", 10.0, 2, w), None, "three lines");
        assert_eq!(wrap("", 10.0, 2, w), None);
        assert_eq!((short_name("Boss fight 4K.mp4"), short_name("Program Files (x86)"), short_name("v1.2 build"), short_name(".cache")), ("Boss fight 4K", "Program Files (x86)", "v1.2 build", ".cache"));
        let t = |rel: &str| Thing { drive: "C:\\".into(), rel: rel.into(), is: Is::Folder, name: "x".into(), size: 0, kind: Kind::Other, date: 0, items: 0 };
        assert_eq!((home_of(&t("Steam\\steamapps\\common\\Game")), home_of(&t("Users\\me\\Videos")), home_of(&t("Games"))), ("Steam", "me", ""));
        assert_eq!(title(&Thing { is: Is::Small, ..t("Users\\me") }), "me");
    }
}
