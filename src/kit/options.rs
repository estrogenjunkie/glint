//! The controls of a page of settings, for every window that has one: Settings, and the skin editor.
//!
//! - **A few short choices side by side** ([`place`], [`strip`], [`choice`]), one click each. When a
//!   list of choices is short enough for that is [`side_by_side`]'s to say, and whether they're wanted
//!   at all is the setting "Option style" (`settings::OptionStyle`).
//! - **Several to pick from** ([`place_picks`], [`pick`]): a button for each, any number of them on.
//! - The [`card`] a group of settings sits on, and its [`switch`], [`dropdown`] and [`button`].
//!
//! Glint's own skins get these shapes, with corners that follow the skin's; glass skins and the ones
//! that look like an older Windows keep their own buttons, switches and drop-downs (kit.rs).

use crate::kit::{self, Look};
use crate::menu::lucide;
use crate::render::{Align, Renderer, TextStyle};
use crate::theme::{Color, Era, Paint, Shape, Theme};
use crate::ui::{Point, Rect};

/// How tall a drop-down, a button and a row of choices are.
pub const H: f32 = 28.0;
/// A switch.
pub const SWITCH_W: f32 = 34.0;
pub const SWITCH_H: f32 = 18.0;
/// Choices side by side: the room round them all, and each side of a word.
const AROUND: f32 = 2.0;
const WORD_PAD: f32 = 11.0;
/// More letters than this in all, and they go in a drop-down.
const LETTERS: usize = 40;
/// Several to pick from: how tall a button is, the room each side of its words, and between two.
pub const PICK_H: f32 = 24.0;
const PICK_PAD: f32 = 10.0;
const PICK_GAP: f32 = 6.0;
const BUTTON_PAD: f32 = 13.0;
/// An icon in a button, and the room after it.
const ICON: f32 = 15.0;
const ICON_GAP: f32 = 7.0;
const DROP_PAD: f32 = 9.0;

/// Whether Glint's own shapes are used in `theme`; the others have controls of their own.
pub fn plain(theme: &Theme) -> bool {
    theme.era == Era::None && !kit::glass(theme) && !theme.bevels && !kit::old_windows(theme)
}

/// Corners `want` round in a rounded skin, less in one that is only a little rounded; hardly any in
/// the others.
pub fn corner(theme: &Theme, want: f32) -> f32 {
    if theme.shape == Shape::Rounded {
        want.min(theme.radius * 1.5).max(0.0)
    } else {
        want.min(2.0)
    }
}

fn faded(c: Color, look: Look) -> Color {
    if look.enabled {
        c
    } else {
        c.with_alpha(c.a * 0.38)
    }
}

fn faded_paint(p: &Paint, look: Look) -> Paint {
    if look.enabled {
        *p
    } else {
        p.with_strength(0.38)
    }
}

/// Whether a wallpaper lies behind the page.
fn pictured(theme: &Theme) -> bool {
    !theme.wallpaper.is_empty() && theme.wallpaper_opacity > 0.0
}

/// The quieter words: the skin's own - nearly the text's where those get lost: over a wallpaper, and
/// in a skin that chose them for its files and not for its window's colour.
pub fn quiet(theme: &Theme) -> Color {
    if pictured(theme) || crate::tags::contrast(theme.muted, theme.window) < 3.0 {
        theme.text.with_alpha(theme.text.a * 0.78)
    } else {
        theme.muted
    }
}

/// `theme` for a window's own words on `ground`: where the skin's text would be lost there, in white
/// or black instead - a window that edits skins must be readable with any of them.
pub fn readable(theme: &Theme, ground: Color) -> Theme {
    let mut t = theme.clone();
    let apart = |c: Color| crate::tags::contrast(ground.mix(c.with_alpha(1.0), c.a), ground);
    let (white, black) = (Color::hex(0xffffff), Color::hex(0x000000));
    let best = if apart(white) > apart(black) { white } else { black };
    for ink in [&mut t.text, &mut t.text_strong] {
        if apart(*ink) < 3.0 {
            *ink = best;
        }
    }
    t.muted = quiet(&t);
    t
}

/// The words of a choice that isn't picked. In 98 and 2000, grey words are for what can't be clicked.
fn unpicked(theme: &Theme) -> Color {
    if theme.era.classic() {
        theme.text
    } else {
        quiet(theme)
    }
}

/// 98's and 2000's buttons have the window's own grey: a thin line shows where they are.
fn outline(r: &mut Renderer, theme: &Theme, rect: Rect, look: Look) {
    if theme.era.classic() {
        r.stroke_rect(rect, 1.0, faded(theme.line, look));
    }
}

/// What a see-through control or selection is laid on over a wallpaper, so it's as easy to see as
/// without one.
pub fn under(r: &mut Renderer, theme: &Theme, rect: Rect, radius: f32) {
    if pictured(theme) {
        r.fill_round_rect(rect, radius, theme.panel_paint.base().with_alpha(0.85));
    }
}

/// A button's fill as it is now.
fn chip(theme: &Theme, look: Look) -> Color {
    faded(
        match (look.enabled, look.pressed, look.hover) {
            (true, true, true) => theme.button_pressed,
            (true, _, true) => theme.chip_hover,
            _ => theme.chip,
        },
        look,
    )
}

/// The words on a button that are `rest` while nothing touches it. Under the mouse they're the skin's
/// text - or the words on its accent, where the skin lights its buttons with that (`button-hover:
/// accent`) and its text would get lost.
pub fn words_on(theme: &Theme, look: Look, rest: Color) -> Color {
    if !(look.enabled && look.hover) {
        return rest;
    }
    let fill = chip(theme, look);
    let fill = theme.window.mix(Color { a: 1.0, ..fill }, fill.a);
    let apart = |c: Color| crate::tags::contrast(c, fill);
    if apart(theme.text) < 3.0 && apart(theme.on_accent) > apart(theme.text) {
        theme.on_accent
    } else {
        theme.text
    }
}

// ---------------------------------------------------------------- choices side by side

/// Whether choices of these names go side by side: two to `most` of them, and short.
pub fn side_by_side<'a>(labels: impl IntoIterator<Item = &'a str>, most: usize) -> bool {
    let (mut n, mut letters) = (0, 0);
    for l in labels {
        n += 1;
        letters += short(l).chars().count();
    }
    (2..=most).contains(&n) && letters <= LETTERS
}

/// A choice's name without the example after it: "Year first (2026-10-06 14:32)" as "Year first".
pub fn short(label: &str) -> &str {
    label.split_once(" (").map_or(label, |(name, _)| name)
}

/// Where each choice goes, side by side in a strip that ends at `right`, `y` its top; and the strip.
pub fn place(r: &mut Renderer, labels: &[&str], right: f32, y: f32) -> (Rect, Vec<Rect>) {
    // (As wide as in bold, so picking another moves nothing.)
    let style = TextStyle::new(Color::hex(0)).semibold();
    let widths: Vec<f32> = labels.iter().map(|l| r.measure(short(l), &style).ceil() + 2.0 * WORD_PAD).collect();
    let w = widths.iter().sum::<f32>() + 2.0 * AROUND;
    let strip = Rect::new(right - w, y, w, H);
    let mut x = strip.x + AROUND;
    let each = widths
        .into_iter()
        .map(|w| {
            x += w;
            Rect::new(x - w, y + AROUND, w, H - 2.0 * AROUND)
        })
        .collect();
    (strip, each)
}

/// What the choices lie on.
pub fn strip(r: &mut Renderer, theme: &Theme, rect: Rect, enabled: bool) {
    let look = Look { enabled, ..Look::default() };
    if kit::glass(theme) {
        r.fill_paint(rect, corner(theme, 7.0), &faded_paint(&theme.input_paint, look));
        r.stroke_round_rect(rect.inset(0.5, 0.5), corner(theme, 7.0), 1.0, faded(theme.line, look));
    } else {
        under(r, theme, rect, corner(theme, 7.0));
        r.fill_round_rect(rect, corner(theme, 7.0), faded(theme.chip, look));
        outline(r, theme, rect, look);
    }
}

/// One of the choices, the one in use (`on`) in the accent.
pub fn choice(r: &mut Renderer, theme: &Theme, rect: Rect, label: &str, on: bool, look: Look) {
    let radius = corner(theme, 5.0);
    let lit = look.enabled && look.hover;
    let color = if on {
        r.fill_paint(rect, radius, &faded_paint(&theme.accent_paint, look));
        theme.on_accent
    } else {
        if lit {
            r.fill_round_rect(rect, radius, if look.pressed { theme.button_pressed } else { theme.chip_hover });
        }
        words_on(theme, look, unpicked(theme))
    };
    let style = TextStyle::new(faded(color, look)).align(Align::Center);
    r.text(short(label), rect, &if on { style.semibold() } else { style });
    if look.focused {
        kit::focus_ring_round(r, theme, rect, radius, 0.0);
    }
}

// ---------------------------------------------------------------- several to pick from

/// Where the buttons of `labels` go, as many to a line as fit between `left` and `right`, each line
/// ending at `right`; `y` is the first line's top.
pub fn place_picks(r: &mut Renderer, labels: &[&str], left: f32, right: f32, y: f32) -> Vec<Rect> {
    let style = TextStyle::new(Color::hex(0)).semibold();
    let room = (right - left).max(40.0);
    let widths: Vec<f32> = labels.iter().map(|l| (r.measure(l, &style).ceil() + 2.0 * PICK_PAD).min(room)).collect();
    lines_of(&widths, room)
        .into_iter()
        .enumerate()
        .flat_map(|(n, line)| {
            let w = widths[line.clone()].iter().sum::<f32>() + PICK_GAP * (line.len() as f32 - 1.0);
            let mut x = right - w;
            widths[line]
                .iter()
                .map(|w| {
                    x += w + PICK_GAP;
                    Rect::new(x - w - PICK_GAP, y + n as f32 * (PICK_H + PICK_GAP), *w, PICK_H)
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Which of the buttons go on each line.
fn lines_of(widths: &[f32], room: f32) -> Vec<std::ops::Range<usize>> {
    let mut lines: Vec<std::ops::Range<usize>> = Vec::new();
    let mut used = 0.0;
    for (i, w) in widths.iter().enumerate() {
        match lines.last_mut() {
            Some(line) if used + PICK_GAP + w <= room => {
                line.end = i + 1;
                used += PICK_GAP + w;
            }
            _ => {
                lines.push(i..i + 1);
                used = *w;
            }
        }
    }
    lines
}

/// One of several: in the accent while it's on.
pub fn pick(r: &mut Renderer, theme: &Theme, rect: Rect, label: &str, on: bool, look: Look) {
    pick_icon(r, theme, rect, None, label, on, look);
}

/// How wide a button with an icon and `label` is (`pick_icon`); "" is the icon alone.
pub fn pick_icon_width(r: &mut Renderer, label: &str) -> f32 {
    if label.is_empty() {
        return H;
    }
    r.measure(label, &TextStyle::new(Color::hex(0)).semibold()).ceil() + 2.0 * PICK_PAD + ICON + ICON_GAP
}

/// [`pick`] with an icon before its words.
pub fn pick_icon(r: &mut Renderer, theme: &Theme, rect: Rect, icon: Option<lucide::Icon>, label: &str, on: bool, look: Look) {
    let radius = corner(theme, 7.0);
    let lit = look.enabled && look.hover;
    let color = if on {
        let accent = if lit { theme.accent_paint.with_strength(0.88) } else { theme.accent_paint };
        r.fill_paint(rect, radius, &faded_paint(&accent, look));
        theme.on_accent
    } else {
        under(r, theme, rect, radius);
        r.fill_round_rect(rect, radius, chip(theme, look));
        outline(r, theme, rect, look);
        words_on(theme, look, unpicked(theme))
    };
    let style = TextStyle::new(faded(color, look)).align(Align::Center);
    let style = if on { style.semibold() } else { style };
    match icon {
        Some(icon) if label.is_empty() => lucide::draw_at(r, icon, Point::new(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0), ICON, faded(color, look)),
        Some(icon) => {
            lucide::draw_at(r, icon, Point::new(rect.x + PICK_PAD + ICON / 2.0, rect.y + rect.h / 2.0), ICON, faded(color, look));
            let x = PICK_PAD + ICON + ICON_GAP;
            r.text(label, Rect::new(rect.x + x, rect.y, (rect.w - x - PICK_PAD + 1.0).max(0.0), rect.h), &style.align(Align::Left));
        }
        None => r.text(label, rect, &style),
    }
    if look.focused {
        kit::focus_ring_round(r, theme, rect, radius, 0.0);
    }
}

// ---------------------------------------------------------------- the card and the rest

/// What a group of settings sits on: a little lighter than the page in a dark skin, a little darker in
/// a light one, and as see-through as the page.
pub fn card(r: &mut Renderer, theme: &Theme, rect: Rect) {
    if !plain(theme) {
        return kit::card(r, theme, rect);
    }
    let radius = corner(theme, 9.0);
    r.fill_round_rect(rect, radius, theme.text.with_alpha(0.03));
    r.stroke_round_rect(rect.inset(0.5, 0.5), (radius - 0.5).max(0.0), 1.0, theme.line);
}

/// A switch in `rect` (SWITCH_W x SWITCH_H); `on` is how far it is from off (0.0) to on (1.0).
pub fn switch(r: &mut Renderer, theme: &Theme, rect: Rect, on: f32, look: Look) {
    if !plain(theme) {
        return kit::toggle(r, theme, rect, on, look);
    }
    let t = on.clamp(0.0, 1.0);
    let radius = corner(theme, rect.h / 2.0);
    let lit = look.enabled && (look.hover || look.pressed);
    if t < 1.0 {
        under(r, theme, rect, radius);
        let off = theme.muted.with_alpha(theme.muted.a * if lit { 0.45 } else { 0.32 });
        r.fill_round_rect(rect, radius, faded(off.with_alpha(off.a * (1.0 - t)), look));
    }
    if t > 0.0 {
        let accent = theme.accent.with_alpha(theme.accent.a * t * if lit { 0.88 } else { 1.0 });
        r.fill_round_rect(rect, radius, faded(accent, look));
    }
    let side = rect.h - 6.0;
    let x = rect.x + 3.0 + (rect.w - 6.0 - side) * t;
    let knob = if lit { theme.text } else { theme.muted }.mix(theme.on_accent, t);
    r.fill_round_rect(Rect::new(x, rect.y + 3.0, side, side), corner(theme, side / 2.0), faded(knob, look));
    if look.focused {
        kit::focus_ring_round(r, theme, rect.inset(-2.0, -2.0), radius + 2.0, 0.0);
    }
}

/// How wide a drop-down is for the longest of `labels`, between `min` and `max`.
pub fn dropdown_width<'a>(r: &mut Renderer, theme: &Theme, labels: impl IntoIterator<Item = &'a str>, min: f32, max: f32) -> f32 {
    if !plain(theme) {
        return kit::dropdown_width(r, labels, min, max);
    }
    let style = TextStyle::new(Color::hex(0));
    let longest = labels.into_iter().map(|l| r.measure(l, &style)).fold(0.0_f32, f32::max);
    (longest + 2.0 * DROP_PAD + 10.0 + 13.0).ceil().clamp(min, max)
}

/// A closed drop-down with the choice in it.
pub fn dropdown(r: &mut Renderer, theme: &Theme, rect: Rect, text: &str, look: Look) {
    if !plain(theme) {
        return kit::dropdown(r, theme, rect, text, look);
    }
    let radius = corner(theme, 7.0);
    under(r, theme, rect, radius);
    r.fill_round_rect(rect, radius, chip(theme, look));
    r.text(text, Rect::new(rect.x + DROP_PAD, rect.y, (rect.w - 2.0 * DROP_PAD - 19.0).max(0.0), rect.h), &TextStyle::new(faded(words_on(theme, look, theme.text), look)));
    lucide::draw_at(r, lucide::CHEVRON_DOWN, Point::new(rect.right() - DROP_PAD - 6.5, rect.y + rect.h / 2.0), 13.0, faded(words_on(theme, look, theme.muted), look));
    if look.focused {
        kit::focus_ring_round(r, theme, rect, radius, 0.0);
    }
}

pub fn button_width(r: &mut Renderer, theme: &Theme, label: &str) -> f32 {
    if !plain(theme) {
        return kit::button_width(r, label);
    }
    r.measure(&kit::sentence_case(label), &TextStyle::new(Color::hex(0))).ceil() + 2.0 * BUTTON_PAD
}

/// A button, its words in sentence case ("RESET" as "Reset").
pub fn button(r: &mut Renderer, theme: &Theme, rect: Rect, label: &str, look: Look) {
    if !plain(theme) {
        return kit::button(r, theme, rect, label, look);
    }
    let radius = corner(theme, 7.0);
    under(r, theme, rect, radius);
    r.fill_round_rect(rect, radius, chip(theme, look));
    r.text(&kit::sentence_case(label), rect, &TextStyle::new(faded(words_on(theme, look, theme.text), look)).align(Align::Center));
    if look.focused {
        kit::focus_ring_round(r, theme, rect, radius, 0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_choices_go_side_by_side() {
        assert!(side_by_side(["Tab", "Floating"], 3));
        assert!(side_by_side(["Current folder", "Home", "This PC"], 3));
        assert!(!side_by_side(["Only when deleting permanently", "Always", "Never"], 3), "too long");
        assert!(!side_by_side(["Small", "Medium", "Large", "Huge"], 3), "too many");
        assert!(side_by_side(["Small", "Medium", "Large", "Huge"], 5), "the skin editor has room for more");
        assert!(!side_by_side(["Lilac"], 5), "one is no choice");
        // The examples don't count: they only show in a drop-down.
        assert!(side_by_side(["System (06/10/2026 14:32)", "Relative (2 hours ago)", "Year first (2026-10-06 14:32)"], 3));
        assert_eq!((short("Year first (2026-10-06)"), short("Tab")), ("Year first", "Tab"));
    }

    #[test]
    fn buttons_wrap_onto_lines() {
        assert_eq!(lines_of(&[50.0, 50.0, 50.0], 170.0), [0..3]);
        assert_eq!(lines_of(&[50.0, 50.0, 50.0], 120.0), [0..2, 2..3]);
        assert_eq!(lines_of(&[200.0, 50.0], 120.0), [0..1, 1..2], "one that's too wide has a line of its own");
        assert!(lines_of(&[], 100.0).is_empty());
    }

    #[test]
    fn corners_follow_the_skin() {
        let mut t = Theme::dark();
        t.shape = Shape::Rounded;
        t.radius = 6.0;
        assert_eq!((corner(&t, 9.0), corner(&t, 5.0)), (9.0, 5.0));
        t.radius = 2.0;
        assert_eq!(corner(&t, 9.0), 3.0);
        t.shape = Shape::Straight;
        assert_eq!(corner(&t, 9.0), 2.0);
    }
}
