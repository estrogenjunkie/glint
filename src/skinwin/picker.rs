//! Glint's own colour picker: it opens right under a colour's row, in the skin's look. A square with
//! every shade of a hue, the hues under it, the colour's code, how see-through it is, the colours the
//! skin has already, and another colour to follow.

use super::rows;
use super::values::{self, Shown};
use crate::kit::{self, options, Look};
use crate::render::{Renderer, TextStyle};
use crate::theme::{Color, Paint, Theme};
use crate::ui::{Point, Rect};

/// A colour as the picker's square and bar have it: hue (0 to 360), how strong and how light (0 to 1).
/// Kept apart from the colour itself, so a grey or a black keeps its hue.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Hsv {
    pub h: f32,
    pub s: f32,
    pub v: f32,
}

impl Hsv {
    pub fn of(c: Color) -> Hsv {
        let (max, min) = (c.r.max(c.g).max(c.b), c.r.min(c.g).min(c.b));
        let d = max - min;
        let h = if d <= 0.0 {
            0.0
        } else if max == c.r {
            60.0 * ((c.g - c.b) / d).rem_euclid(6.0)
        } else if max == c.g {
            60.0 * ((c.b - c.r) / d + 2.0)
        } else {
            60.0 * ((c.r - c.g) / d + 4.0)
        };
        Hsv { h, s: if max > 0.0 { d / max } else { 0.0 }, v: max }
    }

    /// `c`'s, with this one's hue where `c` has none of its own (and its strength in black).
    pub fn towards(self, c: Color) -> Hsv {
        let new = Hsv::of(c);
        match () {
            _ if new.v <= 0.0 => Hsv { v: 0.0, ..self },
            _ if new.s <= 0.0 => Hsv { h: self.h, ..new },
            _ => new,
        }
    }

    pub fn color(self, alpha: f32) -> Color {
        let (s, v) = (self.s.clamp(0.0, 1.0), self.v.clamp(0.0, 1.0));
        let one = |n: f32| {
            let k = (n + self.h / 60.0).rem_euclid(6.0);
            v - v * s * k.min(4.0 - k).clamp(0.0, 1.0)
        };
        Color { r: one(5.0), g: one(3.0), b: one(1.0), a: alpha }
    }
}

/// What can be clicked in the picker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    /// The square of shades.
    Shade,
    Hue,
    Code,
    SeeThrough,
    /// One of the skin's colours.
    Used(usize),
    /// One of a gradient's colours.
    Stop(usize),
    /// FOLLOW[n].
    Follow(usize),
}

/// The colours another one can follow here, and "No colour".
pub const FOLLOW: [(&str, &str); 5] = [("accent", "Accent"), ("background", "Window"), ("text", "Text"), ("muted", "Quiet"), ("none", "No colour")];

/// The open picker.
#[derive(Clone, Debug)]
pub struct Picker {
    pub at: rows::At,
    /// Which colour: its name in the skin.
    pub key: &'static str,
    /// Which of a gradient's colours.
    pub stop: usize,
    pub hsv: Hsv,
    /// The colour `hsv` was last worked out for.
    pub seen: Option<Color>,
}

const PAD: f32 = 12.0;
const SQUARE_H: f32 = 140.0;
const HUE_H: f32 = 14.0;
const LINE: f32 = 34.0;
const CHIP: f32 = 26.0;
const GAP: f32 = 6.0;
/// As many of the skin's colours as it offers.
pub const USED: usize = 12;

/// Where everything in the picker is, and its words.
#[derive(Clone, Debug, Default)]
pub struct Layout {
    pub rect: Rect,
    pub spots: Vec<(Pick, Rect)>,
    words: Vec<(String, Rect)>,
}

/// The colour's see-through as a whole percentage.
pub fn see_through(c: Color) -> f32 {
    ((1.0 - c.a) * 100.0).round()
}

/// The choices of FOLLOW colour `key` has: not itself, the quiet grey only for an icon, and no
/// colour only where a skin may say so (an icon always has one).
pub fn follows(key: &str) -> impl Iterator<Item = usize> + '_ {
    (0..FOLLOW.len()).filter(move |&i| match FOLLOW[i].0 {
        "muted" => key.ends_with("-icon"),
        "none" => !key.ends_with("-icon") && values::typed_value(key, "none").is_some(),
        other => other != key,
    })
}

impl Picker {
    pub fn new(at: rows::At, key: &'static str, now: &Shown) -> Picker {
        let mut p = Picker { at, key, stop: 0, hsv: Hsv::default(), seen: None };
        p.follow(now);
        p
    }

    /// The colour it changes now.
    pub fn colour(&self, now: &Shown) -> Color {
        let stops = values::stops_of(&now.paint);
        stops.get(self.stop).or(stops.first()).copied().unwrap_or(Color::hex(0))
    }

    /// The colour changed from elsewhere (undone, typed, another one of the gradient's): the square and
    /// bar go there.
    pub fn follow(&mut self, now: &Shown) {
        let stops = values::stops_of(&now.paint).len();
        self.stop = self.stop.min(stops.saturating_sub(1));
        let c = self.colour(now);
        if self.seen != Some(c) {
            self.hsv = self.hsv.towards(c);
            self.seen = Some(c);
        }
    }

    /// Lays it out at (`x`, `y`), `w` wide.
    pub fn layout(&self, r: &mut Renderer, theme: &Theme, x: f32, y: f32, w: f32, now: &Shown, used: &[Color]) -> Layout {
        let mut l = Layout::default();
        let inner = (w - 2.0 * PAD).max(160.0);
        let wide = inner >= 400.0;
        let left_w = if wide { (inner * 0.48).floor() } else { inner };
        let (x0, mut y0) = (x + PAD, y + PAD);
        l.spots.push((Pick::Shade, Rect::new(x0, y0, left_w, SQUARE_H)));
        l.spots.push((Pick::Hue, Rect::new(x0, y0 + SQUARE_H + 10.0, left_w, HUE_H)));
        let left_end = y0 + SQUARE_H + 10.0 + HUE_H;
        let (rx, rw) = if wide { (x0 + left_w + 16.0, inner - left_w - 16.0) } else { (x0, inner) };
        if !wide {
            y0 = left_end + 10.0;
        }
        let style = TextStyle::new(Color::hex(0));
        let label_w = r.measure("See-through", &style).ceil() + 12.0;
        let stops = values::stops_of(&now.paint);
        if stops.len() > 1 {
            l.words.push(("Gradient colours".into(), Rect::new(rx, y0, rw, 20.0)));
            y0 = chips(&mut l, rx, y0 + 22.0, rw, stops.len(), Pick::Stop) + 8.0;
        }
        l.words.push(("Colour code".into(), Rect::new(rx, y0, label_w, 28.0)));
        let box_w = (rw - label_w).clamp(60.0, 130.0);
        l.spots.push((Pick::Code, Rect::new(rx + rw - box_w, y0, box_w, 28.0)));
        y0 += LINE;
        l.words.push(("See-through".into(), Rect::new(rx, y0, label_w, 28.0)));
        let value_w = 42.0;
        l.spots.push((Pick::SeeThrough, Rect::new(rx + label_w, y0 + 4.0, (rw - label_w - value_w).max(40.0), 20.0)));
        y0 += LINE;
        l.words.push(("Colours in this skin".into(), Rect::new(rx, y0, rw, 20.0)));
        y0 = chips(&mut l, rx, y0 + 22.0, rw, used.len(), Pick::Used) + 8.0;
        l.words.push(("Follow another colour".into(), Rect::new(rx, y0, rw, 20.0)));
        y0 += 22.0;
        let (mut cx, right) = (rx, rx + rw);
        for i in follows(self.key) {
            let bw = options::button_width(r, theme, FOLLOW[i].1).ceil().min(rw);
            if cx > rx && cx + bw > right {
                cx = rx;
                y0 += 28.0 + GAP;
            }
            l.spots.push((Pick::Follow(i), Rect::new(cx, y0, bw, 28.0)));
            cx += bw + GAP;
        }
        y0 += 28.0;
        if let Some(what) = now.follows.as_deref() {
            y0 += 4.0;
            l.words.push((format!("Now: {}", lower_first(&values::follows_words(what))), Rect::new(rx, y0, rw, 20.0)));
            y0 += 20.0;
        }
        l.rect = Rect::new(x, y, w, left_end.max(y0) + PAD - y);
        l
    }

    /// Draws it, laid out as `l` (moved by `dy`).
    #[allow(clippy::too_many_arguments)]
    pub fn paint(&self, r: &mut Renderer, theme: &Theme, l: &Layout, dy: f32, now: &Shown, used: &[Color], typing: bool, look: &dyn Fn(Pick) -> Look) {
        let on = |b: Rect| Rect::new(b.x, b.y + dy, b.w, b.h);
        let radius = options::corner(theme, 9.0);
        let all = on(l.rect);
        r.fill_round_rect(all, radius, super::ground(theme).with_alpha(0.55));
        r.stroke_round_rect(all.inset(0.5, 0.5), (radius - 0.5).max(0.0), 1.0, theme.line);
        for (words, rect) in &l.words {
            r.text(words, on(*rect), &TextStyle::new(options::quiet(theme)));
        }
        let here = self.colour(now);
        for (pick, rect) in &l.spots {
            let (b, look) = (on(*rect), look(*pick));
            match *pick {
                Pick::Shade => {
                    let hue = Hsv { s: 1.0, v: 1.0, ..self.hsv }.color(1.0);
                    r.fill_rect_toward(b, 0.0, &Paint::even(&[Color::hex(0xffffff), hue]), Point::new(b.x, b.y), Point::new(b.right(), b.y));
                    r.fill_rect_toward(b, 0.0, &Paint::even(&[Color::rgba(0, 0, 0, 0.0), Color::hex(0)]), Point::new(b.x, b.y), Point::new(b.x, b.bottom()));
                    r.stroke_rect(b, 1.0, theme.line);
                    let c = Point::new(b.x + b.w * self.hsv.s, b.y + b.h * (1.0 - self.hsv.v));
                    ring(r, c, 7.0, here.with_alpha(1.0));
                    if look.focused {
                        kit::focus_ring_round(r, theme, b, 0.0, 0.0);
                    }
                }
                Pick::Hue => {
                    // (Six pieces: a paint has only so many colours.)
                    let piece = b.w / 6.0;
                    for i in 0..6 {
                        let at = |n: i32| Hsv { h: n as f32 * 60.0, s: 1.0, v: 1.0 }.color(1.0);
                        let p = Rect::new(b.x + i as f32 * piece, b.y, piece + if i < 5 { 0.6 } else { 0.0 }, b.h);
                        r.fill_rect_toward(p, 0.0, &Paint::even(&[at(i), at(i + 1)]), Point::new(p.x, p.y), Point::new(p.right(), p.y));
                    }
                    r.stroke_rect(b, 1.0, theme.line);
                    ring(r, Point::new(b.x + b.w * (self.hsv.h / 360.0).clamp(0.0, 1.0), b.y + b.h / 2.0), 8.0, Hsv { s: 1.0, v: 1.0, ..self.hsv }.color(1.0));
                    if look.focused {
                        kit::focus_ring_round(r, theme, b.inset(-2.0, -2.0), 2.0, 0.0);
                    }
                }
                Pick::Code => {
                    // (Typed in, a text box lies over it.)
                    let code = if here.a <= 0.0 { "none".to_string() } else { crate::skin::hex_of(here) };
                    super::draw::field(r, theme, b, (!typing).then_some(code.as_str()), look);
                }
                Pick::SeeThrough => {
                    let v = see_through(here);
                    super::slider(r, theme, b, v / 100.0, None, look);
                    r.text(&format!("{}%", v as i32), Rect::new(b.right() + 2.0, b.y - 4.0, 40.0, 28.0), &TextStyle::new(options::quiet(theme)).align(crate::render::Align::Right));
                }
                Pick::Used(i) => {
                    let Some(c) = used.get(i) else { continue };
                    super::swatch(r, theme, b, &(*c).into(), look);
                }
                Pick::Stop(i) => {
                    let stops = values::stops_of(&now.paint);
                    let Some(c) = stops.get(i) else { continue };
                    super::swatch(r, theme, b, &(*c).into(), look);
                    if i == self.stop {
                        r.stroke_round_rect(b.inset(-2.0, -2.0), options::corner(theme, 7.0), 2.0, theme.accent);
                    }
                }
                Pick::Follow(i) => {
                    let (key, name) = FOLLOW[i];
                    let on = match key {
                        "none" => now.text == "none" && now.follows.is_none(),
                        _ => now.follows.as_deref() == Some(key),
                    };
                    options::pick(r, theme, b, name, on, look);
                }
            }
        }
    }

    /// The square or the bar held at `p`: the new colour.
    pub fn drag(&mut self, pick: Pick, b: Rect, p: Point, now: &Shown) -> Color {
        let across = ((p.x - b.x) / b.w.max(1.0)).clamp(0.0, 1.0);
        let old = self.colour(now);
        // (A colour there was nothing of is solid once one is picked.)
        let mut alpha = if old.a > 0.0 { old.a } else { 1.0 };
        match pick {
            Pick::Shade => {
                self.hsv.s = across;
                self.hsv.v = 1.0 - ((p.y - b.y) / b.h.max(1.0)).clamp(0.0, 1.0);
            }
            Pick::Hue => self.hsv.h = across * 359.9,
            Pick::SeeThrough => alpha = 1.0 - (across * 100.0).round() / 100.0,
            _ => {}
        }
        self.settle(alpha)
    }

    /// An arrow key on the square, the bar or the slider.
    pub fn step(&mut self, pick: Pick, (dx, dy): (f32, f32), now: &Shown) -> Color {
        let old = self.colour(now);
        let mut alpha = if old.a > 0.0 { old.a } else { 1.0 };
        match pick {
            Pick::Shade => {
                self.hsv.s = (self.hsv.s + dx / 100.0).clamp(0.0, 1.0);
                self.hsv.v = (self.hsv.v - dy / 100.0).clamp(0.0, 1.0);
            }
            Pick::Hue => self.hsv.h = (self.hsv.h + 2.0 * (dx - dy)).clamp(0.0, 359.9),
            Pick::SeeThrough => alpha = (old.a - (dx - dy) / 100.0).clamp(0.0, 1.0),
            _ => {}
        }
        self.settle(alpha)
    }

    /// The colour as it'll be read back from the skin, so the square doesn't jump to its own answer.
    fn settle(&mut self, alpha: f32) -> Color {
        let c = self.hsv.color(alpha);
        let c = crate::skin::parse_hex(&crate::skin::hex_of(c)).unwrap_or(c);
        self.seen = Some(c);
        c
    }
}

/// `n` small squares from (`x`, `y`), as many to a line as fit in `w`; returns where they end.
fn chips(l: &mut Layout, x: f32, mut y: f32, w: f32, n: usize, pick: fn(usize) -> Pick) -> f32 {
    let mut cx = x;
    for i in 0..n {
        if cx > x && cx + CHIP > x + w {
            cx = x;
            y += CHIP + GAP;
        }
        l.spots.push((pick(i), Rect::new(cx, y, CHIP, CHIP)));
        cx += CHIP + GAP;
    }
    y + CHIP
}

fn ring(r: &mut Renderer, c: Point, rad: f32, fill: Color) {
    r.fill_ellipse(c, rad, rad, fill);
    r.stroke_ellipse(c, rad, rad, 3.0, Color::hex(0x202020));
    r.stroke_ellipse(c, rad, rad, 2.0, Color::hex(0xffffff));
}

fn lower_first(t: &str) -> String {
    match t.strip_prefix("Same as ") {
        Some(rest) => format!("same as {rest}"),
        None => t.to_string(),
    }
}
