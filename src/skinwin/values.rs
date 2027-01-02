//! What the skin editor's settings are in a skin, and what changing one writes in the skin's text:
//! numbers, words, switches and colours, all by the setting's name in the skin.

use super::rows::{Kind, Row};
use crate::render::Renderer;
use crate::settings::LogoStyle;
use crate::skin::parts::{self, P};
use crate::skin;
use crate::theme::{size, ButtonStyle, CaptionStyle, Color, Era, IconSet, Paint, Shape, SidebarStyle, Stop, TabStyle, Theme, WallpaperArea, WallpaperFit, WaveMode};

const PT: f32 = 96.0 / 72.0;

/// The line in the skin that holds setting `key`: some of the editor's settings are half of one.
pub fn written_key(key: &str) -> &str {
    match key {
        "across" | "down" => "wallpaper-position",
        "move-across" | "move-down" => "wallpaper-offset",
        "where" | "side-panel" => "wallpaper-area",
        _ => key,
    }
}

/// A number as a skin writes it: "8", "8.5".
pub fn number(x: f32) -> String {
    if (x - x.round()).abs() < 0.01 {
        format!("{}", x.round() as i32)
    } else {
        format!("{x:.1}")
    }
}

fn part(key: &str) -> Option<P> {
    parts::ALL.iter().copied().find(|p| parts::SPECS[*p as usize].key == key)
}

// ---------------------------------------------------------------- numbers

/// What number `key` is in skin `t` - for one the skin leaves to Glint (`unset`), what Glint makes of
/// it.
pub fn number_of(key: &str, t: &Theme) -> f32 {
    match key {
        "font-size" => t.font_size / PT,
        "radius" => t.radius,
        "slant" => t.slant,
        "row-height" => t.row_h,
        "sidebar-row-height" => t.sidebar_row_h,
        "tab-line-width" => t.tab_line_w,
        "toolbar-line-width" => t.toolbar_line_w,
        "selection-edge-width" => t.select_edge_w,
        "sidebar-selection-edge-width" => t.sidebar_select_edge_w,
        "scrollbar-width" => t.scrollbar_w,
        "see-through" => (t.see_through * 100.0).round(),
        "wallpaper-opacity" => (t.wallpaper_opacity * 100.0).round(),
        // In percent of its usual size (the skin writes it another way, see `number_changes`).
        "wallpaper-zoom" => (t.wallpaper_zoom * 100.0).round(),
        "wallpaper-blur" => t.wallpaper_blur as f32,
        "wallpaper-fade" => (t.wallpaper_fade * 100.0).round(),
        "wallpaper-panels" => (t.wallpaper_panels * 100.0).round(),
        "wallpaper-size" => (t.wallpaper_size.unwrap_or(1.0) * 100.0).round(),
        "across" => (t.wallpaper_at * 100.0).round(),
        "down" => (t.wallpaper_at_y.unwrap_or(0.5) * 100.0).round(),
        "move-across" => t.wallpaper_offset.0.round(),
        "move-down" => t.wallpaper_offset.1.round(),
        _ => match part(key) {
            Some(p) if t.parts.get(p).is_none() => standing_in(p, t),
            Some(p) => t.parts.num(p),
            None => 0.0,
        },
    }
}

/// What a number the skin doesn't say comes out as.
fn standing_in(p: P, t: &Theme) -> f32 {
    let shape = if t.shape == Shape::Rounded { t.radius } else { 0.0 };
    match p {
        P::Gap => t.gap(),
        P::ButtonRadius | P::BoxRadius | P::RowRadius | P::PanelRadius => shape,
        P::MenuRadius => crate::kit::options::corner(t, 9.0).round(),
        P::TabGap if t.tabs == TabStyle::Pills => 4.0,
        P::TabGap => 2.0,
        P::ScrollGap => t.scrollbar_margin().min(8.0),
        P::SeeTitle | P::SeeToolbar | P::SeeSidebar | P::SeeList | P::SeeDetails | P::SeeStatus => (t.wallpaper_panels * 100.0).round(),
        _ => t.parts.num(p),
    }
}

/// Whether number `key` can be left to Glint ("Auto"), and whether skin `t` does.
pub fn auto(key: &str, t: &Theme) -> Option<bool> {
    if key == "wallpaper-size" {
        return Some(t.wallpaper_size.is_none());
    }
    let p = part(key)?;
    matches!(parts::SPECS[p as usize].kind, parts::Kind::Num { auto: true, .. }).then(|| t.parts.get(p).is_none())
}

/// The smallest and biggest a skin may say for `key` (a slider can stop sooner; a typed number goes
/// this far).
pub fn ends(key: &str) -> (f32, f32) {
    match key {
        "across" | "down" => (0.0, 100.0),
        "wallpaper-zoom" => (1.0, 600.0),
        "move-across" | "move-down" => (-2000.0, 2000.0),
        _ => match parts::spec(key).map(|s| s.kind) {
            Some(parts::Kind::Num { min, max, .. }) => (min, max),
            _ => skin::number_range(key).unwrap_or((0.0, 100.0)),
        },
    }
}

/// Number `key` at `v` as the editor shows it.
pub fn label(key: &str, v: f32) -> String {
    match key {
        "tab-text-size" | "sidebar-text-size" | "list-text-size" if v == 0.0 => "Same".into(),
        "tab-text-size" | "sidebar-text-size" | "list-text-size" if v > 0.0 => format!("+{}", number(v)),
        "across" | "down" | "wallpaper-zoom" | "wallpaper-size" | "wallpaper-opacity" => format!("{}%", number(v)),
        k if k.starts_with("see-through") || k == "wallpaper-panels" => format!("{}%", number(v)),
        _ => number(v),
    }
}

/// A number typed for `key`: "40", "-50", "+20", "30%", " 7,5 ", "Same"
/// - as `label` shows it. None while it isn't one yet ("", "-",
/// "abc"). Past either end it's that end; in the slider's steps (`step`).
pub fn typed_number(key: &str, typed: &str, step: f32) -> Option<f32> {
    let t = typed.trim().trim_end_matches('%').trim();
    if t.eq_ignore_ascii_case("same") {
        return Some(0.0);
    }
    let t = t.strip_prefix('+').unwrap_or(t).replace(',', ".");
    let v: f32 = t.parse().ok().filter(|v: &f32| v.is_finite())?;
    let (min, max) = ends(key);
    let fine = step.min(1.0);
    Some(((v / fine).round() * fine).clamp(min, max))
}

/// What number `key` at `v` writes in skin `t`.
pub fn number_changes(key: &'static str, v: f32, t: &Theme) -> Vec<(&'static str, String)> {
    if !v.is_finite() {
        return Vec::new();
    }
    let (min, max) = ends(key);
    let v = v.clamp(min, max);
    match key {
        "across" => vec![("wallpaper-position", position_text(v / 100.0, t.wallpaper_at_y))],
        "down" => vec![("wallpaper-position", position_text(t.wallpaper_at, Some(v / 100.0)))],
        "move-across" => vec![("wallpaper-offset", format!("{} {}", number(v), number(t.wallpaper_offset.1)))],
        "move-down" => vec![("wallpaper-offset", format!("{} {}", number(t.wallpaper_offset.0), number(v)))],
        // (Skins write 100 for twice as big and -100 for half as big.)
        "wallpaper-zoom" if v >= 100.0 => vec![(key, number(v - 100.0))],
        "wallpaper-zoom" => {
            let exact = format!("{:.2}", 100.0 * (1.0 - 100.0 / v));
            vec![(key, exact.trim_end_matches('0').trim_end_matches('.').to_string())]
        }
        "font-size" => vec![("font-size", format!("{}pt", number(v)))],
        // (The address bar's folders lean in proportion.)
        "slant" => vec![("slant", number(v)), ("path-slant", number((v * 0.75 * 2.0).round() / 2.0))],
        _ => vec![(key, number(v))],
    }
}

/// Skin text `text` with setting `key` back to what it is when the skin doesn't say: its line goes
/// (of two that share a line, the other stays).
pub fn reset(text: &str, key: &str, t: &Theme) -> String {
    let line = written_key(key);
    match key {
        "across" if t.wallpaper_at_y.is_some() => skin::with_value(text, line, &position_text(0.5, t.wallpaper_at_y)),
        "down" if (t.wallpaper_at - 0.5).abs() > 0.001 => skin::with_value(text, line, &position_text(t.wallpaper_at, None)),
        "move-across" if t.wallpaper_offset.1 != 0.0 => skin::with_value(text, line, &format!("0 {}", number(t.wallpaper_offset.1))),
        "move-down" if t.wallpaper_offset.0 != 0.0 => skin::with_value(text, line, &format!("{} 0", number(t.wallpaper_offset.0))),
        "slant" => skin::without_value(&skin::without_value(text, "slant"), "path-slant"),
        _ => skin::without_value(text, line),
    }
}

/// What number `key` would be without the skin (with text `text`) saying it.
pub fn standard(text: &str, key: &str, t: &Theme) -> f32 {
    number_of(key, &skin::parse(&reset(text, key, t), "x").theme)
}

/// `wallpaper-position` for `across` and `down` (0 to 1; down None: not said). Words where they say it
/// exactly ("left", "right bottom", "middle top"), else two percentages ("30% 70%").
pub fn position_text(across: f32, down: Option<f32>) -> String {
    let word = |v: f32, ends: [&'static str; 2]| [(0.0, ends[0]), (0.5, "middle"), (1.0, ends[1])].iter().find(|(at, _)| (v - at).abs() < 0.001).map(|(_, w)| *w);
    match (word(across, ["left", "right"]), down.map(|y| (y, word(y, ["top", "bottom"])))) {
        (Some(x), None) => x.to_string(),
        (Some(x), Some((_, Some(y)))) => format!("{x} {y}"),
        (_, y) => format!("{}% {}%", number(across * 100.0), number(y.map_or(0.5, |y| y.0) * 100.0)),
    }
}

// ---------------------------------------------------------------- choices and switches

/// What choice or switch `key` is in skin `t`, as the skin writes it.
pub fn word_of(key: &str, t: &Theme) -> String {
    let word = match key {
        "dark" => return t.dark.to_string(),
        "title-bar-across" => return t.title_across.to_string(),
        "bevels" => return t.bevels.to_string(),
        "scrollbar-grip" => return t.scrollbar_grip.to_string(),
        "shape" => match t.shape {
            Shape::Slanted => "slanted",
            Shape::Straight => "straight",
            Shape::Rounded => "rounded",
        },
        "icons" => match t.icons {
            IconSet::Windows => "windows",
            IconSet::Classic => "classic",
            IconSet::Xp => "xp",
            IconSet::Aero => "aero",
        },
        "where" if t.wallpaper_area != WallpaperArea::Window => "middle",
        "where" | "side-panel" => match t.wallpaper_area {
            WallpaperArea::Window => "window",
            WallpaperArea::Middle => "middle",
            WallpaperArea::Shrinks => "middle-shrinks",
            WallpaperArea::WindowSized => "window-sized",
        },
        "wallpaper-fit" => match t.wallpaper_fit {
            WallpaperFit::Fill => "fill",
            WallpaperFit::Whole => "whole",
            WallpaperFit::Stretch => "stretch",
            WallpaperFit::Tile => "tile",
            WallpaperFit::Actual => "actual",
        },
        "waves" => match t.waves.mode {
            WaveMode::None => "none",
            WaveMode::Still => "still",
            WaveMode::Moving => "moving",
        },
        "logo-style" => match t.logo_style {
            LogoStyle::None => "none",
            LogoStyle::Caps => "caps",
            LogoStyle::Chrome => "chrome",
            LogoStyle::Box => "box",
        },
        "caption-buttons" => match t.caption_buttons {
            CaptionStyle::Symbols => "symbols",
            CaptionStyle::Marbles => "marbles",
            CaptionStyle::Tiles => "tiles",
        },
        "tabs" => match t.tabs {
            TabStyle::Attached => "attached",
            TabStyle::Pills => "pills",
        },
        "sidebar-style" => match t.sidebar_style {
            SidebarStyle::Plain => "plain",
            SidebarStyle::Panels => "panels",
        },
        // (A menu with a colour of its own is picked solid, unless the skin says how.)
        "menu-pick" if t.menu.a > 0.0 && t.parts.get(P::MenuPick).is_none() => "accent",
        "menus" => if t.menus_dark { "dark" } else { "light" },
        "era" => match t.era {
            Era::None => "none",
            Era::Win98 => "98",
            Era::Win2000 => "2000",
            Era::Xp => "xp",
            Era::Win7 => "7",
        },
        "buttons" => match t.buttons {
            ButtonStyle::Flat => "flat",
            ButtonStyle::Liquid => "liquid",
        },
        _ => return part(key).map(|p| t.parts.written(p)).unwrap_or_default(),
    };
    word.to_string()
}

/// What choice or switch `key` set to `word` writes in skin `t`.
pub fn word_changes(key: &'static str, word: &str, t: &Theme) -> Vec<(&'static str, String)> {
    let mut c: Vec<(&'static str, String)> = vec![(if matches!(key, "where" | "side-panel") { "wallpaper-area" } else { key }, word.to_string())];
    match (key, word) {
        // A slant or a corner that would show nothing gets one that does.
        ("shape", "slanted") if t.slant < 1.0 => c.extend([("slant", "8".into()), ("path-slant", "6".into())]),
        ("shape", "rounded") if t.radius < 4.0 => c.push(("radius", "6".into())),
        // The same for the line beside a selected file.
        ("selection-lines", "true") if t.select_edge_w < 1.0 => c.push(("selection-edge-width", "3".into())),
        // The sidebar's scroll bar still goes by the file list's: it stays as it is.
        ("scrollbar-show", _) if t.parts.get(P::SideScrollShow).is_none() => c.push(("sidebar-scrollbar-show", t.parts.written(P::SideScrollShow))),
        _ => {}
    }
    c
}

// ---------------------------------------------------------------- which rows show

/// Whether `row` shows in skin `t` (some belong to a choice that isn't picked).
pub fn shows(row: &Row, t: &Theme) -> bool {
    row.when.is_none_or(|(key, is)| match is.strip_prefix('!') {
        Some(not) => word_of(key, t) != not,
        None => word_of(key, t) == is,
    })
}

/// Whether changing `row` does anything in skin `t` (else it's greyed out).
pub fn works(row: &Row, t: &Theme) -> bool {
    let pictured = !t.wallpaper.is_empty();
    match row.key {
        "wallpaper" => true,
        // (A stretched picture is as wide as the list, whatever this says.)
        "wallpaper-size" => pictured && t.wallpaper_fit != WallpaperFit::Stretch,
        "across" | "down" | "move-across" | "move-down" | "where" | "side-panel" => pictured,
        k if k.starts_with("wallpaper") || k.starts_with("see-through-") => pictured,
        "drive-bar-height" => t.parts.drive_bars() != parts::DriveBars::Never,
        _ => true,
    }
}

// ---------------------------------------------------------------- colours

/// One colour of a skin, as the editor shows it.
#[derive(Clone, Debug, Default)]
pub struct Shown {
    pub paint: Paint,
    /// The paint as a skin writes it (`paint_text`).
    pub text: String,
    /// Another colour's name, when it follows that one ("accent", "accent 16%").
    pub follows: Option<String>,
}

/// Every colour of the skin with `text`, in `skin::COLOURS`' order.
pub fn colours(text: &str) -> Vec<Shown> {
    skin::colours_of(text).into_iter().map(|(paint, follows)| Shown { paint, text: paint_text(&paint), follows }).collect()
}

pub fn colour_at(key: &str) -> usize {
    skin::COLOURS.iter().position(|(k, _)| *k == key).unwrap_or(0)
}

/// What a colour written as another's name follows, in the editor's words: "Same as Accent colour",
/// "Accent colour: Colour at 16%".
pub fn follows_words(written: &str) -> String {
    let (name, strength) = match written.rsplit_once(char::is_whitespace) {
        Some((n, pct)) if pct.ends_with('%') => (n.trim(), Some(pct)),
        _ => (written.trim(), None),
    };
    let key = skin::normalize_key(name);
    let title = super::rows::colour_name(&key).unwrap_or_else(|| name.to_string());
    match strength {
        Some(pct) => format!("{title} at {pct}"),
        None => format!("Same as {title}"),
    }
}

/// A paint as a skin writes it: "#e3262d", "none", or a gradient's colours with where each sits
/// ("#fdfdfd, #c3cddb 45%, #dfe6f0"; the first is at the start and the last at the end, so they
/// go without).
pub fn paint_text(p: &Paint) -> String {
    let Some(g) = p.gradient() else {
        return if p.is_clear() { "none".into() } else { skin::hex_of(p.base()) };
    };
    let stops = g.stops();
    let mut text = String::new();
    for (i, s) in stops.iter().enumerate() {
        if i > 0 {
            text.push_str(", ");
        }
        text.push_str(&skin::hex_of(s.color));
        let ends = (i == 0 && s.at <= 0.0) || (i == stops.len() - 1 && s.at >= 1.0);
        if !ends {
            text.push_str(&format!(" {}%", number(s.at * 100.0)));
        }
    }
    text
}

/// What colour `key` set to `value` writes in skin `t`. A menu's colours count only once it has a
/// background of its own: it gets the one it shows, and keeps how its items are highlighted.
pub fn colour_changes(key: &'static str, value: String, t: &Theme) -> Vec<(&'static str, String)> {
    let menus = ["menu", "menu-text", "menu-border", "menu-selection", "menu-selection-text"].contains(&key);
    let mut c = Vec::new();
    if menus && t.menu.a <= 0.0 && value != "none" {
        if key != "menu" {
            c.push(("menu", skin::hex_of(crate::kit::droplist::DropLook::menu(t).back)));
        }
        if t.parts.get(P::MenuPick).is_none() {
            c.push(("menu-pick", word_of("menu-pick", t)));
        }
    }
    c.push((key, value));
    c
}

/// Every colour the skin with `text` and `colours` says itself, turned light or dark with the skin:
/// dark greys become light ones and the other way round, and strong colours (the accent, a red close
/// button) stay. Nothing when its window background is that way already.
pub fn turned(text: &str, colours: &[Shown], dark: bool) -> Vec<(&'static str, String)> {
    let light = |c: Color| (c.r.max(c.g).max(c.b) + c.r.min(c.g).min(c.b)) / 2.0;
    if (light(colours[colour_at("background")].paint.base()) < 0.5) == dark {
        return Vec::new();
    }
    let turn = |c: Color| {
        let (high, low, l) = (c.r.max(c.g).max(c.b), c.r.min(c.g).min(c.b), light(c));
        if high - low > 0.45 {
            return c;
        }
        // (The same hue at the other end: every channel moves as far. The darkest quarter of a dark skin
        // is the lightest eighth of a light one, so a light window isn't grey.)
        let other = match dark {
            false if l < 0.25 => 1.0 - l / 2.0,
            false => 0.875 * (1.0 - l) / 0.75,
            true if l > 0.875 => 2.0 * (1.0 - l),
            true => 1.0 - l * 0.75 / 0.875,
        };
        let by = other - l;
        let to = |v: f32| (v + by).clamp(0.0, 1.0);
        Color { r: to(c.r), g: to(c.g), b: to(c.b), a: c.a }
    };
    let mut out: Vec<(&'static str, String)> = Vec::new();
    for ((key, _), s) in skin::COLOURS.iter().zip(colours) {
        // (One that follows another turns with that one.)
        if s.follows.is_some() || s.paint.is_clear() || key.starts_with("accent") || skin::value_in(text, key).is_none() {
            continue;
        }
        let n = stops_of(&s.paint).len();
        let paint = (0..n).fold(s.paint.clone(), |p, i| with_stop(&p, i, turn(stops_of(&p)[i])));
        out.push((key, paint_text(&paint)));
    }
    if skin::value_in(text, "menus").is_some() {
        out.push(("menus", if dark { "dark" } else { "light" }.into()));
    }
    out
}

/// The text of a skin turned light or dark with the switch.
pub fn turned_text(text: &str, dark: bool) -> String {
    let flag = ("dark", if dark { "true" } else { "false" }.to_string());
    std::iter::once(flag).chain(turned(text, &colours(text), dark)).fold(text.to_string(), |t, (key, value)| skin::with_value(&t, key, &value))
}

/// What was typed for colour `key`, tidied ("#E3262D " is "#e3262d"), if a skin may write it there and
/// Glint understands all of it: a colour, "none", another colour's name ("accent 16%") or a gradient.
/// None otherwise (half typed, say).
pub fn typed_value(key: &str, typed: &str) -> Option<String> {
    let typed = typed.trim().trim_end_matches(';').trim().to_lowercase();
    if typed.is_empty() || typed.contains(['\n', '\r']) || typed.contains("//") {
        return None;
    }
    // (A code pasted without its #.)
    let bare = matches!(typed.len(), 6 | 8) && typed.chars().all(|c| c.is_ascii_hexdigit());
    let typed = if bare { format!("#{typed}") } else { typed };
    let line = format!("{key}: {typed}");
    let parsed = skin::parse(&line, "x");
    (parsed.notes.is_empty() && skin::value_in(&line, key).as_deref() == Some(typed.as_str())).then_some(typed)
}

/// A gradient's colours (one for a flat paint).
pub fn stops_of(p: &Paint) -> Vec<Color> {
    p.gradient().map_or_else(|| vec![p.base()], |g| g.stops().iter().map(|s| s.color).collect())
}

/// `p` with its colour number `n` changed to `c` (a flat paint has only one).
pub fn with_stop(p: &Paint, n: usize, c: Color) -> Paint {
    let Some(g) = p.gradient() else { return c.into() };
    let stops: Vec<Stop> = g.stops().iter().enumerate().map(|(i, s)| if i == n { Stop { at: s.at, color: c } } else { *s }).collect();
    Paint::from_stops(&stops)
}

/// Words, and what they lie on.
pub const TEXT_ON: [(&str, &str); 14] = [
    ("text", "panel"),
    ("muted", "panel"),
    ("text-bright", "panel"),
    ("accent-text", "accent"),
    ("selection-text", "selection"),
    ("sidebar-text", "sidebar"),
    ("sidebar-selection-text", "sidebar-selection"),
    ("menu-text", "menu"),
    ("menu-selection-text", "menu-selection"),
    ("status-text", "status-bar"),
    ("button-text", "button"),
    ("tab-active-text", "tab-active"),
    ("tab-text", "title-bar"),
    ("list-header-text", "list-header"),
];

/// Under this much contrast words are hard to read, and "Make it readable" goes to the second (the
/// W3C's least for text).
const HARD: f32 = 3.0;
const EASY: f32 = 4.5;

fn over(below: Color, c: Color) -> Color {
    below.mix(c.with_alpha(1.0), c.a)
}

/// What the words `key` lie on in a skin with `colours`, see-through layers laid on each other.
fn behind(key: &str, colours: &[Shown]) -> Option<Color> {
    let under = TEXT_ON.iter().find(|(t, _)| *t == key)?.1;
    let of = |k: &str| colours.get(colour_at(k)).map_or(Color::hex(0), |s| s.paint.base());
    let window = over(Color::hex(0), of("background"));
    let layers: &[&str] = match under {
        "sidebar-selection" => &["sidebar"],
        "title-bar" => &[],
        "tab-active" => &["title-bar"],
        "button" => &["toolbar"],
        "status-bar" | "sidebar" | "panel" => &[],
        _ => &["panel"],
    };
    Some(layers.iter().chain(std::iter::once(&under)).fold(window, |b, k| over(b, of(k))))
}

/// Whether the words in colour `key` are hard to read where they are.
pub fn hard_to_read(key: &str, colours: &[Shown]) -> bool {
    let Some(back) = behind(key, colours) else { return false };
    let ink = colours[colour_at(key)].paint.base();
    crate::tags::contrast(over(back, ink), back) < HARD
}

/// Colour `key` made lighter or darker, just as far as it takes to read.
pub fn readable(key: &str, colours: &[Shown]) -> Option<Color> {
    let back = behind(key, colours)?;
    let ink = over(back, colours[colour_at(key)].paint.base()).with_alpha(1.0);
    let (black, white) = (Color::hex(0), Color::hex(0xffffff));
    let contrast = crate::tags::contrast;
    let to = if contrast(white, back) >= contrast(black, back) { white } else { black };
    (1..=50).map(|n| ink.mix(to, n as f32 / 50.0)).find(|c| contrast(*c, back) >= EASY).or(Some(to))
}

/// The keys of a row's colours (none for other rows).
pub fn colours_in(row: &Row) -> &'static [(&'static str, &'static str, &'static str)] {
    match row.kind {
        Kind::Colours(list) => list,
        _ => &[],
    }
}

/// The colours the skin uses most, each once, for picking one of them again: at most `most`.
pub fn palette(colours: &[Shown], most: usize) -> Vec<Color> {
    let first = ["accent", "background", "panel", "sidebar", "button", "text", "muted", "selection", "close-hover", "title-bar", "line", "hover"];
    let mut out: Vec<Color> = Vec::new();
    let all = first.iter().map(|k| colour_at(k)).chain(0..colours.len());
    for i in all {
        let Some(c) = colours.get(i).map(|s| s.paint.first()).filter(|c| c.a > 0.0).map(|c| c.with_alpha(1.0)) else { continue };
        if out.len() < most && !out.iter().any(|o| skin::hex_of(*o) == skin::hex_of(c)) {
            out.push(c);
        }
    }
    out
}

// ---------------------------------------------------------------- the rest

/// Where square `i` of the nine puts the wallpaper: across and down, 0, 50 or 100.
pub fn grid_place(i: usize) -> (f32, f32) {
    ((i % 3) as f32 * 50.0, (i / 3 % 3) as f32 * 50.0)
}

/// The place (0 to 100 across and down) after the picture was grabbed at `from` and dragged by
/// `delta`: it moves with the mouse, as far as its `room` goes (negative room: the picture is bigger
/// than its frame, and its other side shows). No room: it stays. Very near the middle it lands on it,
/// like a notch.
pub fn pan_place(from: (f32, f32), delta: (f32, f32), room: (f32, f32)) -> (f32, f32) {
    let one = |at: f32, d: f32, room: f32| {
        if room.abs() < 1.0 || !d.is_finite() {
            return at;
        }
        let v = (at + d / room * 100.0).clamp(0.0, 100.0);
        if (v - 50.0).abs() <= 1.0 { 50.0 } else { v.round() }
    };
    (one(from.0, delta.0, room.0), one(from.1, delta.1, room.1))
}

/// How far along its slider (0 to 1) `v` is. The zoom has its usual size in the middle: smaller on
/// the left, bigger on the right.
pub fn share_of(key: &str, v: f32, (min, max): (f32, f32)) -> f32 {
    let share = match key {
        "wallpaper-zoom" if v <= 100.0 => (v - min) / (100.0 - min) / 2.0,
        "wallpaper-zoom" => 0.5 + (v - 100.0) / (max - 100.0) / 2.0,
        _ => (v - min) / (max - min),
    };
    share.clamp(0.0, 1.0)
}

/// The zoom at `x` along its slider's track (see [`share_of`]; `slide_at` for the rest): in steps of
/// 1% up to its usual size and 5% past it, and that size itself when it's very near.
pub fn zoom_at(x0: f32, w: f32, x: f32, (min, max): (f32, f32)) -> f32 {
    let share = ((x - x0) / w.max(1.0)).clamp(0.0, 1.0);
    if (share - 0.5).abs() <= 0.01 {
        100.0
    } else if share < 0.5 {
        (min + share * 2.0 * (100.0 - min)).round()
    } else {
        ((100.0 + (share - 0.5) * 2.0 * (max - 100.0)) / 5.0).round() * 5.0
    }
}

/// The value at `x` along a slider's track (`min` to `max`, in steps of `step`) - or `standard` when
/// that's very near, like a notch (within 1% of the slider, or 4 DIPs, whichever is less).
pub fn slide_at(x0: f32, w: f32, x: f32, (min, max, step): (f32, f32, f32), standard: f32) -> f32 {
    let share = ((x - x0) / w.max(1.0)).clamp(0.0, 1.0);
    let v = min + share * (max - min);
    let notch = ((max - min) * 0.01).min(4.0 / w.max(1.0) * (max - min));
    if (v - standard).abs() <= notch { standard } else { ((v / step).round() * step).clamp(min, max) }
}

/// The widest any value of number `key` is, so its box never jumps.
pub fn value_width(r: &mut Renderer, key: &str, min: f32, max: f32) -> f32 {
    let style = crate::render::TextStyle::new(Color::hex(0)).size(size::FONT);
    [min, max, 0.0].iter().map(|v| r.measure(&label(key, v.clamp(min, max)), &style)).fold(24.0, f32::max).ceil()
}

