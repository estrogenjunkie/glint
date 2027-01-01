//! The row of file buttons over the file list (Settings > Appearance, "File buttons", off by
//! default): New, then cut, copy, paste, rename, share and delete, as signs with their word under the
//! mouse. They do what the right-click menu's items of the same names do, for what's selected in the
//! tab on screen (in split view, the half Glint works in); one with nothing to do is grey.
//!
//! New drops a menu (New folder, New text file), drawn by Glint as SORT's.

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

use crate::app::AppState;
use crate::folder::EntryKind;
use crate::menu::lucide;
use crate::render::{Renderer, TextStyle};
use crate::theme::{size, Theme};
use crate::toolbar::pathbar;
use crate::ui::{Command, Component, Ctx, Effect, Menu, MenuItem, MouseButton, MouseEvent, Point, Rect};

/// How tall the row is.
pub const ROW_H: f32 = 42.0;
/// The window timer that shows a button's word once the mouse has rested on it; window.rs hands it
/// to [`FileButtons::tip_due`].
pub const TIP_TIMER: usize = 16;

const PAD: f32 = 8.0;
const BUTTON: f32 = 32.0;
const NEW_W: f32 = 82.0;
const GAP: f32 = 4.0;
/// Between New and the rest: a line in the middle.
const PARTING: f32 = 13.0;

const MENU_NEW: u32 = 1;
const NEW_FOLDER: u32 = 1;
const NEW_TEXT: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Button {
    New,
    Cut,
    Copy,
    Paste,
    Rename,
    Share,
    Delete,
}

const BUTTONS: [Button; 7] = [Button::New, Button::Cut, Button::Copy, Button::Paste, Button::Rename, Button::Share, Button::Delete];

impl Button {
    fn word(self) -> &'static str {
        match self {
            Button::New => "New",
            Button::Cut => "Cut",
            Button::Copy => "Copy",
            Button::Paste => "Paste",
            Button::Rename => "Rename",
            Button::Share => "Share",
            Button::Delete => "Delete",
        }
    }

    fn icon(self) -> lucide::Icon {
        match self {
            Button::New => lucide::CIRCLE_PLUS,
            Button::Cut => lucide::SCISSORS,
            Button::Copy => lucide::COPY,
            Button::Paste => lucide::CLIPBOARD_PASTE,
            Button::Rename => lucide::TEXT_CURSOR_INPUT,
            Button::Share => lucide::SHARE,
            Button::Delete => lucide::TRASH,
        }
    }

    /// Where it is in the row at `row`; None where the row is too narrow for it.
    fn rect(self, row: Rect) -> Option<Rect> {
        let y = row.y + (row.h - 1.0 - BUTTON) / 2.0;
        let r = match self {
            Button::New => Rect::new(row.x + PAD, y, NEW_W, BUTTON),
            other => {
                let i = BUTTONS.iter().position(|&b| b == other).unwrap_or(1) - 1;
                Rect::new(row.x + PAD + NEW_W + PARTING + i as f32 * (BUTTON + GAP), y, BUTTON, BUTTON)
            }
        };
        (r.right() <= row.right()).then_some(r)
    }
}

/// Which buttons have something to do now, in the order of [`BUTTONS`]: as the right-click menu has
/// their items (menu.rs), greyed or not.
fn enabled(app: &AppState) -> [bool; 7] {
    let t = app.tab();
    if app.on_settings() || t.waiting_long() {
        return [false; 7];
    }
    let chosen = t.selected_entries();
    let any = !chosen.is_empty();
    if crate::fileops::recycle::is_bin(&t.folder.path) {
        // Deleted items: only deleted for good here (Restore is in their menu).
        return BUTTONS.map(|b| b == Button::Delete && any);
    }
    let inside = crate::archive::split(&t.path).is_some();
    let changeable = !inside || app.archive_cant_change().is_none();
    // A folder's own page (not This PC, Home, Network or a tag's page), or an archive's.
    let here = !t.path.is_empty() && !crate::folder::is_place(&t.path) && changeable;
    let drives = chosen.iter().any(|&i| t.folder.entries[i].kind == EntryKind::Drive);
    let files = any && !drives && (!t.folder.path.is_empty() || t.is_searching());
    let home = crate::home::recent::is_recent(&t.folder.path);
    let one = chosen.len() == 1;
    let sharable = files && !inside && chosen.iter().all(|&i| t.folder.entries[i].kind == EntryKind::File);
    BUTTONS.map(|b| match b {
        Button::New => here,
        Button::Cut => files && changeable,
        Button::Copy => files,
        Button::Paste => here && app.can_paste(),
        Button::Rename => files && changeable && !home && (one || !inside),
        Button::Share => sharable,
        Button::Delete => files && changeable,
    })
}

pub struct FileButtons {
    rect: Rect,
    hover: Option<Button>,
    pressed: Option<Button>,
    tip_shown: bool,
    hwnd: HWND,
}

impl FileButtons {
    pub fn new(hwnd: HWND) -> FileButtons {
        FileButtons { rect: Rect::default(), hover: None, pressed: None, tip_shown: false, hwnd }
    }

    fn at(&self, p: Point) -> Option<Button> {
        BUTTONS.into_iter().find(|b| b.rect(self.rect).is_some_and(|r| r.contains(p)))
    }

    /// Rests on another button (or none): a shown word goes, and the wait for the next starts.
    fn set_hover(&mut self, hover: Option<Button>) -> Effect {
        if hover == self.hover {
            return Effect::None;
        }
        self.hover = hover;
        self.wait_for_tip(hover.is_some_and(|b| b != Button::New));
        Effect::Redraw
    }

    fn wait_for_tip(&mut self, wait: bool) {
        self.tip_shown = false;
        if self.hwnd.is_invalid() {
            return;
        }
        // SAFETY: a one-off timer on our own window.
        unsafe {
            if wait {
                SetTimer(Some(self.hwnd), TIP_TIMER, crate::list::TIP_WAIT_MS, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TIP_TIMER);
            }
        }
    }

    /// TIP_TIMER ran out (window.rs): the button under the mouse shows its word.
    pub fn tip_due(&mut self) -> Effect {
        if self.tip_shown || self.pressed.is_some() || self.hover.is_none_or(|b| b == Button::New) {
            return Effect::None;
        }
        self.tip_shown = true;
        Effect::Redraw
    }

    /// Draws that word under the button, over the list (`inside`: the window inside its border).
    pub fn paint_tip(&self, r: &mut Renderer, theme: &Theme, inside: Rect) {
        let Some(b) = self.hover.filter(|_| self.tip_shown) else { return };
        if let Some(at) = b.rect(self.rect) {
            crate::list::paint_tip(r, theme, b.word(), at, inside, size::FONT);
        }
    }
}

impl Component for FileButtons {
    fn layout(&mut self, rect: Rect, _ctx: &Ctx, _app: &AppState) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn paint(&mut self, r: &mut Renderer, theme: &Theme, app: &AppState, _ctx: &Ctx) {
        let row = self.rect;
        if row.is_empty() {
            return;
        }
        let era = theme.era.old();
        r.fill_paint(row, 0.0, &theme.through(if era { &theme.toolbar_paint } else { &theme.panel_paint }));
        r.fill_rect(Rect::new(row.x, row.bottom() - 1.0, row.w, 1.0), theme.line);
        let on = enabled(app);
        for (b, on) in BUTTONS.into_iter().zip(on) {
            let Some(at) = b.rect(row) else { continue };
            let hot = on && self.hover == Some(b);
            if hot {
                let fill = if self.pressed == Some(b) { theme.button_pressed } else { theme.button_hover };
                pathbar::fill_solid(r, theme, at, theme.corner(at.h), &fill.into());
            }
            let ink = if !on {
                theme.disabled
            } else if era {
                theme.button_text
            } else if hot {
                theme.text
            } else {
                theme.muted
            };
            let mid = at.y + at.h / 2.0;
            if b == Button::New {
                lucide::draw_at(r, b.icon(), Point::new(at.x + 17.0, mid), 16.0, ink);
                r.text(b.word(), Rect::new(at.x + 32.0, at.y, 30.0, at.h), &TextStyle::new(if on && !era { theme.text } else { ink }));
                lucide::draw_at(r, lucide::CHEVRON_DOWN, Point::new(at.right() - 13.0, mid), 12.0, ink);
                r.fill_rect(Rect::new(r.snap(at.right() + PARTING / 2.0), mid - 9.0, 1.0, 18.0), theme.line);
            } else {
                lucide::draw_at(r, b.icon(), Point::new(at.x + at.w / 2.0, mid), 16.0, ink);
            }
        }
    }

    fn mouse_move(&mut self, _ctx: &Ctx, e: &MouseEvent, _app: &mut AppState) -> Effect {
        self.set_hover(self.at(e.pos))
    }

    fn mouse_leave(&mut self, _ctx: &Ctx, _app: &mut AppState) -> Effect {
        self.set_hover(None)
    }

    fn mouse_down(&mut self, _ctx: &Ctx, e: &MouseEvent, app: &mut AppState) -> Effect {
        self.wait_for_tip(false);
        self.pressed = None;
        let Some(b) = self.at(e.pos).filter(|_| e.button == MouseButton::Left) else { return Effect::None };
        if !BUTTONS.into_iter().zip(enabled(app)).any(|(x, on)| x == b && on) {
            return Effect::None;
        }
        if b == Button::New {
            let at = b.rect(self.rect).unwrap_or_default();
            let mut items = vec![MenuItem::new(NEW_FOLDER, "New folder\tCtrl+Shift+N"), MenuItem::new(NEW_TEXT, "New text file")];
            crate::menu::menuicons::dress(&mut items);
            return Effect::Menu(Menu { tag: MENU_NEW, at: Point::new(at.x, at.bottom() + 2.0), items, right_aligned: false });
        }
        self.pressed = Some(b);
        Effect::Redraw
    }

    fn mouse_up(&mut self, _ctx: &Ctx, e: &MouseEvent, app: &mut AppState) -> Effect {
        let Some(b) = self.pressed.take() else { return Effect::None };
        // (Let go somewhere else, or nothing left to do: nothing happens.)
        if self.at(e.pos) != Some(b) || !BUTTONS.into_iter().zip(enabled(app)).any(|(x, on)| x == b && on) {
            return Effect::Redraw;
        }
        Effect::Command(match b {
            Button::New => return Effect::Redraw,
            Button::Cut => Command::CutFiles,
            Button::Copy => Command::CopyFiles,
            Button::Paste => Command::Paste,
            Button::Rename => Command::BeginRename,
            Button::Share => Command::Share,
            Button::Delete => Command::Delete { permanent: false },
        })
    }

    fn menu_pick(&mut self, _ctx: &Ctx, tag: u32, item: u32, _app: &mut AppState) -> Effect {
        match (tag, item) {
            (MENU_NEW, NEW_FOLDER) => Effect::Command(Command::NewFolder),
            (MENU_NEW, NEW_TEXT) => Effect::Command(Command::NewTextFile),
            _ => Effect::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    fn on(app: &AppState) -> Vec<Button> {
        BUTTONS.into_iter().zip(enabled(app)).filter(|(b, on)| *on && *b != Button::Paste).map(|(b, _)| b).collect()
    }

    /// The buttons sit side by side in the row; a narrow row leaves out the last ones.
    #[test]
    fn the_buttons_fit_their_row() {
        let row = Rect::new(200.0, 80.0, 700.0, ROW_H);
        let at: Vec<Rect> = BUTTONS.iter().map(|b| b.rect(row).unwrap()).collect();
        assert!(at.windows(2).all(|w| w[1].x > w[0].right()));
        assert!(at.iter().all(|r| r.y > row.y && r.bottom() < row.bottom()));
        let narrow = Rect::new(200.0, 80.0, 180.0, ROW_H);
        assert!(Button::New.rect(narrow).is_some() && Button::Cut.rect(narrow).is_some());
        assert_eq!(Button::Delete.rect(narrow), None);
    }

    /// What each has to do: nothing on This PC, New in a folder, the rest once files are selected.
    #[test]
    fn a_button_with_nothing_to_do_is_grey() {
        let mut app = AppState::for_tests(Settings::default());
        app.tab_mut().path = String::new();
        app.tab_mut().folder.path = String::new();
        assert_eq!(on(&app), []);
        app.tab_mut().path = "C:\\x".into();
        app.tab_mut().folder.path = "C:\\x".into();
        assert_eq!(on(&app), [Button::New]);
    }

    /// Every button does something when pressed and let go on it, and nothing when let go elsewhere.
    #[test]
    fn new_makes_folders_and_text_files() {
        let mut b = FileButtons::new(HWND::default());
        let mut app = AppState::for_tests(Settings::default());
        let ctx = Ctx { hwnd: HWND::default(), scale: 1.0, now: 0.0, maximized: false, active: true };
        assert!(matches!(b.menu_pick(&ctx, MENU_NEW, NEW_FOLDER, &mut app), Effect::Command(Command::NewFolder)));
        assert!(matches!(b.menu_pick(&ctx, MENU_NEW, NEW_TEXT, &mut app), Effect::Command(Command::NewTextFile)));
    }
}
