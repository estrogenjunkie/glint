//! Git's states in the file list (app/git.rs): their colours, readable in any skin, and the small
//! letter after a name where there's no "Git status" column.

use crate::folder::gitstatus::State;
use crate::render::{Align, Renderer, TextStyle};
use crate::theme::{Color, Theme};
use crate::ui::Rect;

/// Space between a name (or its tag dot) and the letter.
const GAP: f32 = 6.0;
/// How much a letter or a state's word stands out from its row, at least (WCAG's contrast ratio).
const CONTRAST: f32 = 3.0;

/// Rusty Files' colours (MIT, res/licenses/rustyfiles.txt): Modified orange, Added green,
/// Untracked grey...
fn base(state: State) -> Color {
    Color::hex(match state {
        State::Modified => 0xFF9F0A,
        State::Added => 0x30D158,
        State::Deleted | State::Conflict => 0xFF453A,
        State::Renamed => 0x0A84FF,
        State::Untracked => 0x8E8E93,
        State::Ignored => 0x636366,
    })
}

/// How bright a colour is to the eye, 0 to 1 (WCAG's relative luminance).
fn luminance(c: Color) -> f32 {
    let linear = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
}

fn contrast(a: Color, b: Color) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `ink`, darkened or lightened just as far as it takes to read on `back` (both opaque).
fn readable(ink: Color, back: Color) -> Color {
    let black = Color::hex(0);
    let white = Color::hex(0xffffff);
    let towards = if contrast(black, back) >= contrast(white, back) { black } else { white };
    (0..=20).map(|step| ink.mix(towards, step as f32 / 20.0)).find(|&c| contrast(c, back) >= CONTRAST).unwrap_or(towards)
}

/// The colour of `state` on a row, `selected` when the row is drawn selected.
pub fn color(theme: &Theme, state: State, selected: bool) -> Color {
    let over = |under: Color, top: Color| under.mix(top.with_alpha(1.0), top.a);
    let mut back = over(theme.window.with_alpha(1.0), theme.panel);
    if selected {
        back = over(back, theme.accent_tint_paint.base());
    }
    readable(base(state), back)
}

/// The room a name leaves for its letter (nothing without one).
pub fn room(letter: Option<State>, font: f32) -> f32 {
    if letter.is_some() {
        GAP + font
    } else {
        0.0
    }
}

/// Draws the letter after a name that ends at `x`, in the line `y` to `y + h`.
#[allow(clippy::too_many_arguments)]
pub fn letter(r: &mut Renderer, theme: &Theme, state: State, x: f32, y: f32, h: f32, font: f32, selected: bool) {
    let style = TextStyle::new(color(theme, state, selected)).size(font - 1.0).bold().align(Align::Center);
    r.text(state.letter().encode_utf8(&mut [0; 4]), Rect::new(x + GAP, y, font, h), &style);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_state_reads_on_light_dark_and_selected_rows() {
        let states = [State::Modified, State::Added, State::Deleted, State::Renamed, State::Untracked, State::Ignored, State::Conflict];
        for back in [0xffffff, 0xf3f3f3, 0x000000, 0x1e1e1e, 0x2d2d30, 0x000080, 0x0078d7, 0xcce8ff, 0x808080, 0xe3262d] {
            let back = Color::hex(back);
            for state in states {
                let ink = readable(base(state), back);
                assert!(contrast(ink, back) >= CONTRAST, "{state:?} on {back:?}: {}", contrast(ink, back));
            }
        }
        // where Rusty Files' colour reads already, it stays
        assert_eq!(readable(base(State::Modified), Color::hex(0)), base(State::Modified));
        assert_ne!(readable(base(State::Modified), Color::hex(0xffffff)), base(State::Modified));
    }

    #[test]
    fn a_letter_takes_room_only_when_there_is_one() {
        assert_eq!(room(None, 13.0), 0.0);
        assert_eq!(room(Some(State::Added), 13.0), GAP + 13.0);
    }
}
