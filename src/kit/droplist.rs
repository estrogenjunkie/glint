//! A drop-down list that really drops down: the open part of a drop-down box, drawn by Glint right
//! under the box (above it when the screen ends below), as wide as the box, the way Windows' own
//! drop-down lists open. The Settings window's drop-downs use it instead of a right-click style
//! menu.
//!
//! It works like a menu: [`show`] keeps the mouse and the keyboard until a choice is clicked or
//! the list is closed (Esc, a click anywhere else, Glint losing the front), and returns the pick.
//! The arrows move the highlight, Enter picks it, the first letter jumps to a choice.

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{ClientToScreen, GetMonitorInfoW, MonitorFromRect, ValidateRect, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB, VK_UP};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetCursorPos, GetForegroundWindow, GetMessageW, KillTimer, LoadCursorW, PostQuitMessage, RegisterClassExW, SetTimer, ShowWindow, TranslateMessage, IDC_ARROW,
    MSG, SW_SHOWNOACTIVATE, WM_CHAR, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCLBUTTONDOWN, WM_NCRBUTTONDOWN,
    WM_PAINT, WM_RBUTTONDOWN, WM_SYSKEYDOWN, WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::log;
use crate::skin::parts::{MenuPick, P};
use crate::render::{Align, Renderer, TextStyle};
use crate::theme::{Color, Theme};
use crate::menu::lucide;
use crate::ui::{MenuItem, MenuSlider, Point, Rect, WM_APP_MENU_SLIDER};

/// One choice's row in the tests, in DIPs.
#[cfg(test)]
const ROW_H: f32 = 22.0;
/// A separator's row (with the skin's `menu-groups: space`, this much space and no line), and in an
/// older Windows' skin.
const LINE_H: f32 = 9.0;
const SPACE_H: f32 = 8.0;
const OLD_LINE_H: f32 = 7.0;
/// Space between the list's edge and its rows, all round, and inside a row at either end; how
/// round a row's box is at most. (Popup menus have the same: retro/skinmenu.rs.)
pub const EDGE: f32 = 5.0;
pub const SIDE: f32 = 10.0;
pub const ROW_RADIUS: f32 = 6.0;
/// The icon before a choice's words, the gap after it, and the room at the right for a tick or a
/// side list's arrow.
pub const ICON: f32 = 16.0;
pub const ICON_GAP: f32 = 10.0;
pub const END_W: f32 = 20.0;
/// The gap between a menu's words and its shortcut.
pub const KEYS_GAP: f32 = 26.0;
/// The narrowest menu.
const MENU_W: f32 = 170.0;
/// With `menu-pick: tint-line`, the line on the picked row's left is this thick.
pub const PICK_LINE_W: f32 = 3.0;
/// In an older Windows' skin: room left of a choice's words, the same for a menu's (its ticks and
/// icons go there), and a menu's keys and arrow at the right.
const OLD_PAD: f32 = 8.0;
const OLD_TICK_W: f32 = 24.0;
/// A slider row (`MenuItem::slider`): room for its words on the left, for its value on the right,
/// and its knob's size.
const SLIDER_WORDS_W: f32 = 40.0;
const SLIDER_VALUE_W: f32 = 52.0;
const KNOB_R: f32 = 6.0;
/// At most this many rows show; the rest scroll (the wheel, or the arrows).
const MOST: usize = 12;
const WHEEL_ROWS: f32 = 3.0;

/// How the list looks: the skin's colours and font, taken when it opens.
#[derive(Clone, Debug)]
pub struct DropLook {
    pub back: Color,
    pub line: Color,
    pub text: Color,
    pub muted: Color,
    pub pick: Color,
    pub on_pick: Color,
    /// The ticks and sliders.
    pub accent: Color,
    pub font: String,
    /// The skin's menu settings (parts.rs): a choice's row and a group gap's height, a line in
    /// that gap or only space, how the picked row looks (and its tint), the corners and a shadow.
    pub row_h: f32,
    pub line_h: f32,
    pub gap_line: bool,
    pub pick_look: MenuPick,
    pub tint: Color,
    pub radius: f32,
    pub shadow: bool,
    /// As an older Windows had them: rows from edge to edge, ticks on the left.
    pub old: bool,
}

impl DropLook {
    /// A drop-down box's list.
    pub fn of(theme: &Theme) -> DropLook {
        let old = theme.era.old();
        let parts = &theme.parts;
        DropLook {
            back: if old && theme.input.a > 0.5 { theme.input } else { theme.panel }.with_alpha(1.0),
            line: if old { theme.text } else { theme.muted.with_alpha(0.45) },
            text: theme.text,
            muted: theme.muted,
            pick: theme.accent,
            on_pick: theme.on_accent,
            accent: theme.accent,
            font: theme.font.clone(),
            row_h: parts.num(P::MenuRowH),
            line_h: if parts.menu_space() { SPACE_H } else if old { OLD_LINE_H } else { LINE_H },
            gap_line: !parts.menu_space(),
            // (Tint and line is just the tint while the skin has no selection lines.)
            pick_look: match parts.menu_pick() {
                MenuPick::TintLine if !theme.select_lines() => MenuPick::Tint,
                look => look,
            },
            tint: theme.accent_tint.with_alpha(theme.accent_tint.a.max(0.35)),
            radius: parts.get(P::MenuRadius).unwrap_or_else(|| crate::kit::options::corner(theme, 9.0)),
            shadow: parts.on(P::MenuShadow),
            old,
        }
    }

    /// A menu: the same, in the skin's menu colours when it has them (`menu`, `menu-text`...).
    pub fn menu(theme: &Theme) -> DropLook {
        let look = DropLook::of(theme);
        if theme.menu.a <= 0.0 {
            return look;
        }
        DropLook {
            back: theme.menu.with_alpha(1.0),
            line: theme.menu_border,
            text: theme.menu_text,
            muted: theme.menu_text.with_alpha(0.65),
            pick: theme.menu_selection,
            on_pick: theme.menu_selection_text,
            // (Solid, as those skins were made, unless the skin says how.)
            pick_look: if theme.parts.get(P::MenuPick).is_some() { look.pick_look } else { MenuPick::Accent },
            tint: theme.menu_selection.with_alpha(theme.menu_selection.a * 0.35),
            ..look
        }
    }

    /// The space between the list's edge and its rows, its frame included.
    fn edge(&self) -> f32 {
        if self.old { 1.0 } else { EDGE }
    }

    /// How round the picked row's box is.
    pub fn row_radius(&self) -> f32 {
        if self.old { 0.0 } else { (self.radius - 3.0).clamp(0.0, ROW_RADIUS) }
    }
}

/// A list to open under a box.
#[derive(Clone, Debug)]
pub struct DropList {
    /// The choices: an empty label is a line between groups, a disabled item a group's title.
    pub items: Vec<MenuItem>,
    /// The closed box, in screen pixels - for a menu, the corner it hangs from (top-left, or
    /// top-right when `right`).
    pub under: RECT,
    pub look: DropLook,
    /// A button's menu (SORT, VIEW...) rather than a drop-down box's list: as wide as its words,
    /// ticks beside what's on, shortcuts on the right, nothing lit until the mouse comes.
    pub menu: bool,
    pub right: bool,
    /// Opened from the keyboard (a side list then lights its first choice).
    pub keyboard: bool,
}

/// A menu's words and its shortcut (after a tab), with "&&" back to "&".
fn split(label: &str) -> (String, Option<String>) {
    let mut parts = label.splitn(2, '\t');
    let words = parts.next().unwrap_or("").replace("&&", "&");
    (words, parts.next().map(str::to_string))
}

/// Where things are across a list's rows, in DIPs from the list's left (and right) edge.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Across {
    /// A row's box starts here, and ends as far from the right.
    row: f32,
    /// The icon's middle, when some choice has one.
    icon: Option<f32>,
    words: f32,
    /// From the right edge: where the words or the shortcut end, and the middle of the tick or the
    /// side list's arrow.
    end: f32,
    mark: f32,
}

fn across(items: &[MenuItem], look: &DropLook, menu: bool) -> Across {
    let icons = items.iter().any(|it| it.icon.is_some() || it.dot.is_some());
    let marks = items.iter().any(|it| it.checked || !it.submenu.is_empty());
    if look.old {
        let words = 1.0 + if menu { OLD_TICK_W } else { OLD_PAD };
        let end = OLD_PAD + if items.iter().any(|it| !it.submenu.is_empty()) { 10.0 } else { 0.0 };
        return Across { row: 1.0, icon: (menu && icons).then_some(1.0 + OLD_TICK_W / 2.0), words, end, mark: OLD_PAD + 4.0 };
    }
    let first = EDGE + SIDE;
    Across {
        row: EDGE,
        icon: icons.then_some(first + ICON / 2.0),
        words: first + if icons { ICON + ICON_GAP } else { 0.0 },
        end: first + if marks { END_W } else { 0.0 },
        mark: first + 5.0,
    }
}

/// Where each row is, top to bottom, in DIPs from the list's top (inside its frame).
fn rows(items: &[MenuItem], row_h: f32, line_h: f32) -> Vec<(f32, f32)> {
    let mut y = 0.0;
    items
        .iter()
        .map(|it| {
            let h = if it.label.is_empty() { line_h } else { row_h };
            let r = (y, h);
            y += h;
            r
        })
        .collect()
}

fn pickable(it: &MenuItem) -> bool {
    selectable(it) && it.submenu.is_empty()
}

/// A choice the highlight can go to: one to pick, or one that opens a side list ("Group by ›").
fn selectable(it: &MenuItem) -> bool {
    !it.label.is_empty() && !it.disabled
}

/// How a list closed without a pick.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Closed {
    /// Esc, Tab, Left in a side list, Glint losing the front...
    Gone,
    /// A side list: the mouse went back over the list it came from (screen pixels).
    Back,
    /// A press outside the list, at this point (screen pixels).
    Pressed(POINT),
}

/// A side list's place: the list it came from and the row that opened it (screen pixels).
#[derive(Clone, Copy)]
struct Parent {
    list: RECT,
    row: RECT,
}

fn in_rect(r: &RECT, p: POINT) -> bool {
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}

/// How long a side list stays while the mouse crosses the list it came from (on its way over,
/// often), in ms; and how far back the other way (pixels) closes it at once.
const BACK_WAIT_MS: u32 = 350;
const BACK_AWAY: i32 = 4;
const BACK_TIMER: usize = 1;

/// The next choice the highlight can go to from `from` going `step` (1 or -1), or `from` itself at
/// either end.
fn next_pick(items: &[MenuItem], from: Option<usize>, step: i32) -> Option<usize> {
    let n = items.len() as i32;
    let mut at = from.map_or(if step > 0 { -1 } else { n }, |f| f as i32);
    loop {
        at += step;
        if at < 0 || at >= n {
            return from.or_else(|| items.iter().position(pickable));
        }
        if selectable(&items[at as usize]) {
            return Some(at as usize);
        }
    }
}

/// The first choice after `from` (round the end) whose words start with `c`.
fn by_letter(items: &[MenuItem], from: Option<usize>, c: char) -> Option<usize> {
    let n = items.len();
    let c = c.to_lowercase().next()?;
    (1..=n).map(|k| (from.unwrap_or(n - 1) + k) % n).find(|&i| selectable(&items[i]) && items[i].label.chars().next().and_then(|f| f.to_lowercase().next()) == Some(c))
}

fn register_class() {
    use windows::Win32::UI::WindowsAndMessaging::{CS_DROPSHADOW, WNDCLASS_STYLES};
    // SAFETY: plain class registration with static names; Windows' default procedure. The second
    // class is the same with Windows' shadow under it (the skin's `menu-shadow`).
    unsafe {
        let Ok(instance) = GetModuleHandleW(None) else { return };
        for (name, style) in [(w!("GlintDropList"), WNDCLASS_STYLES(0)), (w!("GlintDropListShadow"), CS_DROPSHADOW)] {
            let class = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style,
                lpfnWndProc: Some(wndproc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: name,
                ..Default::default()
            };
            RegisterClassExW(&class);
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: Windows' default handling for our own window.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// The open list's state while it shows.
struct Open {
    hwnd: HWND,
    renderer: Renderer,
    /// The list's size in DIPs (frame included).
    size: (f32, f32),
    rows: Vec<(f32, f32)>,
    top: f32,
    hot: Option<usize>,
    /// The space over the first row and under the last, and where things are across.
    edge: f32,
    across: Across,
    /// The sliders' values as they are now (`MenuItem::slider`), and the one being dragged.
    sliders: Vec<Option<MenuSlider>>,
    dragging: Option<usize>,
}

impl Open {
    fn inner_h(&self) -> f32 {
        self.size.1 - 2.0 * self.edge
    }

    fn extent(&self) -> f32 {
        self.rows.last().map_or(0.0, |(y, h)| y + h)
    }

    fn scroll_to_show(&mut self, i: usize) {
        let (y, h) = self.rows[i];
        if y < self.top {
            self.top = y;
        } else if y + h > self.top + self.inner_h() {
            self.top = y + h - self.inner_h();
        }
    }

    fn scroll_by(&mut self, dy: f32) {
        self.top = (self.top + dy).clamp(0.0, (self.extent() - self.inner_h()).max(0.0));
    }

    /// The row at `p` (client DIPs), if it's inside the list.
    fn row_at(&self, p: Point) -> Option<usize> {
        if p.x < 0.0 || p.y < self.edge || p.x >= self.size.0 || p.y >= self.size.1 - self.edge {
            return None;
        }
        let y = p.y - self.edge + self.top;
        self.rows.iter().position(|(top, h)| y >= *top && y < top + h)
    }

    /// Where a slider row's track runs across, in client DIPs.
    fn track(&self) -> (f32, f32) {
        let x0 = self.across.words + SLIDER_WORDS_W + KNOB_R;
        let x1 = (self.size.0 - self.across.end - SLIDER_VALUE_W - KNOB_R).max(x0 + 1.0);
        (x0, x1)
    }

    /// Slider `i` set to the value under `x`, or a step either way; whether it changed.
    fn slide(&mut self, i: usize, x: Option<f32>, steps: f32) -> bool {
        let (x0, x1) = self.track();
        let Some(s) = self.sliders.get_mut(i).and_then(Option::as_mut) else { return false };
        let v = match x {
            Some(x) => s.at((x - x0) / (x1 - x0)),
            None => (s.value + steps * s.step).clamp(s.min, s.max),
        };
        if v == s.value {
            return false;
        }
        s.value = v;
        true
    }

    fn inside(&self, p: Point) -> bool {
        p.x >= 0.0 && p.y >= 0.0 && p.x < self.size.0 && p.y < self.size.1
    }

    fn paint(&mut self, items: &[MenuItem], look: &DropLook) {
        if !self.renderer.begin() {
            return;
        }
        let (x0, x1) = self.track();
        let at = self.across;
        let r = &mut self.renderer;
        let (w, h) = self.size;
        r.clear(look.back);
        r.push_clip(Rect::new(1.0, self.edge, w - 2.0, h - 2.0 * self.edge));
        // The skin's menu-pick: a tint (with a line), or the accent behind the words.
        let accent = look.pick_look == MenuPick::Accent;
        for (i, it) in items.iter().enumerate() {
            let (top, rh) = self.rows[i];
            let y = top - self.top + self.edge;
            if y + rh < 0.0 || y > h {
                continue;
            }
            if it.label.is_empty() {
                if look.gap_line {
                    let x = at.row + if look.old { 7.0 } else { 8.0 };
                    r.fill_rect(Rect::new(x, (y + rh / 2.0).floor(), w - 2.0 * x, 1.0), look.line.with_alpha(look.line.a * if look.old { 0.5 } else { 0.7 }));
                }
                continue;
            }
            let mid = y + rh / 2.0;
            let hot = self.hot == Some(i);
            // The words on the picked row: the accent's own colour on the accent.
            let lit = hot && accent;
            let ink = |on: Color| if lit { look.on_pick } else if it.disabled { look.muted } else { on };
            if let Some(Some(s)) = self.sliders.get(i) {
                let mid = mid.round();
                if let (Some(x), Some(icon)) = (at.icon, it.icon) {
                    lucide::draw_at(r, icon.lines(), Point::new(x, mid), ICON, look.muted);
                }
                r.text(&it.label, Rect::new(at.words, y, SLIDER_WORDS_W, rh), &TextStyle::new(look.text));
                r.fill_round_rect(Rect::new(x0, mid - 1.5, x1 - x0, 3.0), 1.5, look.muted.with_alpha(0.45));
                let knob = x0 + s.spot(s.value) * (x1 - x0);
                r.fill_round_rect(Rect::new(x0, mid - 1.5, knob - x0, 3.0), 1.5, look.accent);
                for m in &s.marks {
                    let mx = (x0 + s.spot(*m) * (x1 - x0)).round();
                    r.fill_rect(Rect::new(mx - 0.5, mid + 4.0, 1.0, 4.0), look.muted);
                }
                let big = if hot || self.dragging == Some(i) { 1.0 } else { 0.0 };
                r.fill_ellipse(Point::new(knob, mid), KNOB_R + big, KNOB_R + big, look.accent);
                let value = format!("{} px", s.value.round() as i32);
                r.text(&value, Rect::new(x1 + KNOB_R, y, (w - at.end - x1 - KNOB_R).max(0.0), rh), &TextStyle::new(look.muted).align(Align::Right));
                continue;
            }
            if hot {
                let row = Rect::new(at.row, y, w - 2.0 * at.row, rh);
                r.fill_round_rect(row, look.row_radius(), if accent { look.pick } else { look.tint });
                if look.pick_look == MenuPick::TintLine {
                    r.fill_rect(Rect::new(row.x, row.y, PICK_LINE_W, row.h), look.pick);
                }
            }
            // An older Windows ticks a choice on the left (in its icon's place), today's on the right.
            if it.checked {
                let c = Point::new(if look.old { 1.0 + OLD_TICK_W / 2.0 } else { w - at.mark }, mid);
                if !look.old || at.words > OLD_TICK_W {
                    r.polyline(&[Point::new(c.x - 4.0, c.y), Point::new(c.x - 1.0, c.y + 3.0), Point::new(c.x + 4.5, c.y - 3.5)], 1.6, ink(if look.old { look.text } else { look.accent }));
                }
            }
            if let Some(x) = at.icon.filter(|_| !(look.old && it.checked)) {
                let faint = if it.disabled { 0.5 } else { 1.0 };
                match (it.dot, it.icon) {
                    (Some(color), _) => r.fill_ellipse(Point::new(x, mid), 5.0, 5.0, color.with_alpha(color.a * faint)),
                    (None, Some(icon)) => {
                        let c = if look.old { ink(look.text) } else if hot && !accent { look.pick } else { ink(look.muted) };
                        lucide::draw_at(r, icon.lines(), Point::new(x, mid), ICON, c.with_alpha(c.a * faint));
                    }
                    (None, None) => {}
                }
            }
            let style = TextStyle::new(ink(look.text));
            let title = it.disabled && it.id == 0;
            let style = if title || it.bold { style.semibold() } else { style };
            let (words, keys) = split(&it.label);
            let room = Rect::new(at.words, y, (w - at.words - at.end).max(0.0), rh);
            // A font's name in that font (only the rows that show are drawn, so only their fonts
            // are loaded).
            match &it.font {
                Some(family) => r.text_in_font(&words, family, room, &style),
                None => r.text(&words, room, &style),
            }
            // A side list's arrow, at the right.
            if !it.submenu.is_empty() {
                crate::toolbar::pathbar::chevron_right(r, Point::new(w - at.mark, mid), 4.0, ink(look.muted));
            }
            if let Some(keys) = keys {
                r.text(&keys, room, &TextStyle::new(ink(look.muted)).align(Align::Right));
            }
        }
        r.pop_clip();
        // (Round corners: the window itself is cut round, in `show`.)
        if look.radius > 0.0 {
            r.stroke_round_rect(Rect::new(0.5, 0.5, w - 1.0, h - 1.0), look.radius, 1.0, look.line);
        } else {
            r.stroke_rect(Rect::new(0.5, 0.5, w - 1.0, h - 1.0), 1.0, look.line);
        }
        let _ = r.end();
    }
}

/// Opens `list` for the window `owner` and waits: the id of the item picked, or 0 when the list was
/// closed without a pick.
pub fn show(owner: HWND, list: &DropList) -> u32 {
    run(owner, list, None).0
}

/// `show`, for a list or a side list (`parent`: where the list it came from is): the pick, and
/// how it closed without one.
fn run(owner: HWND, list: &DropList, parent: Option<Parent>) -> (u32, Closed) {
    register_class();
    let items = &list.items;
    if items.iter().all(|it| !selectable(it)) {
        return (0, Closed::Gone);
    }
    // SAFETY: a popup of our own, its renderer and the mouse capture, all let go before returning;
    // the structs passed live across each call.
    unsafe {
        let dpi = GetDpiForWindow(owner).max(96);
        let scale = dpi as f32 / 96.0;
        let Ok(instance) = GetModuleHandleW(None) else { return (0, Closed::Gone) };
        let class = if list.look.shadow { w!("GlintDropListShadow") } else { w!("GlintDropList") };
        let Ok(hwnd) = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE, class, w!(""), WS_POPUP, 0, 0, 1, 1, Some(owner), None, Some(instance.into()), None) else {
            return (0, Closed::Gone);
        };
        let mut renderer = match Renderer::new(hwnd, dpi) {
            Ok(r) => r,
            Err(e) => {
                log::error(&format!("Failed to draw a drop-down list: {e}"));
                let _ = DestroyWindow(hwnd);
                return (0, Closed::Gone);
            }
        };
        renderer.set_font(&list.look.font, 1.0);
        let across = across(items, &list.look, list.menu);
        // As wide as the box, wider only when a choice wouldn't fit.
        let style = TextStyle::new(list.look.text).semibold();
        let words = items
            .iter()
            .map(|it| {
                let (words, keys) = split(&it.label);
                renderer.measure(&words, &style) + keys.map_or(0.0, |k| KEYS_GAP + renderer.measure(&k, &style))
            })
            .fold(0.0_f32, f32::max);
        // (A slider wants a track of some length.)
        let words = if items.iter().any(|it| it.slider.is_some()) { words.max(SLIDER_WORDS_W + SLIDER_VALUE_W + 160.0) } else { words };
        let words = across.words + words + across.end;
        let box_w = (list.under.right - list.under.left) as f32 / scale;
        let box_w = if list.menu && !list.look.old { box_w.max(MENU_W) } else { box_w };
        let rows = rows(items, list.look.row_h, list.look.line_h);
        let extent = rows.last().map_or(0.0, |(y, h)| y + h);
        // (A button's menu shows whole; long lists scroll.)
        let most = if list.menu { extent.max(MOST as f32 * list.look.row_h) } else { MOST as f32 * list.look.row_h };
        let w = box_w.max((words + if extent > most { 12.0 } else { 0.0 }).ceil());
        let edge = list.look.edge();
        let h = extent.min(most) + 2.0 * edge;
        let (pw, ph) = ((w * scale).round() as i32, (h * scale).round() as i32);
        // Under the box, its top on the box's bottom line - or above it when the screen ends.
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let monitor = MonitorFromRect(&list.under, MONITOR_DEFAULTTONEAREST);
        let work = if GetMonitorInfoW(monitor, &mut info).as_bool() { info.rcWork } else { RECT { left: 0, top: 0, right: 1 << 15, bottom: 1 << 15 } };
        let one = scale.round().max(1.0) as i32;
        let y = if list.under.bottom - one + ph <= work.bottom || list.under.top - work.top < ph { list.under.bottom - one } else { list.under.top - ph + one };
        let x = if list.right { list.under.right - pw } else { list.under.left };
        // A side list with no room on the right opens on the left of its list, as Windows' do.
        let x = match parent {
            Some(p) if x + pw > work.right => p.list.left - pw + one,
            _ => x,
        };
        // A button's menu keeps inside its window where there's room for it.
        let (mut window, mut corner) = (RECT::default(), POINT::default());
        // (By what it draws: the window's own place has an edge nobody sees.)
        let inside = list.menu && parent.is_none() && GetClientRect(owner, &mut window).is_ok() && ClientToScreen(owner, &mut corner).as_bool();
        (window.left, window.right) = (window.left + corner.x, window.right + corner.x);
        let x = if inside { x.min(window.right - pw - (EDGE * scale).round() as i32).max(window.left.min(x)) } else { x };
        let x = x.min(work.right - pw).max(work.left);
        use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER};
        let _ = SetWindowPos(hwnd, None, x, y, pw, ph, SWP_NOZORDER | SWP_NOACTIVATE);
        // The skin's menu-radius: the window cut to a rounded shape (Windows keeps the region).
        if list.look.radius > 0.0 {
            use windows::Win32::Graphics::Gdi::{CreateRoundRectRgn, SetWindowRgn};
            let d = (2.0 * list.look.radius * scale).round() as i32;
            let _ = SetWindowRgn(hwnd, Some(CreateRoundRectRgn(0, 0, pw + 1, ph + 1, d, d)), false);
        }
        renderer.resize(pw as u32, ph as u32);
        let current = if list.menu { None } else { items.iter().position(|it| it.checked && pickable(it)) };
        // (A side list opened from the keyboard lights its first choice.)
        let current = current.or_else(|| parent.is_some().then(|| next_pick(items, None, 1)).flatten().filter(|_| list.keyboard));
        let place = RECT { left: x, top: y, right: x + pw, bottom: y + ph };
        let sliders = items.iter().map(|it| it.slider.clone()).collect();
        let mut open = Open { hwnd, renderer, size: (w, h), rows, top: 0.0, hot: current, edge, across, sliders, dragging: None };
        if let Some(c) = current {
            open.scroll_to_show(c);
        }
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        open.paint(items, &list.look);
        // Whoever had the mouse (the window whose button was pressed) lets it go first: it finishes
        // its press then, and its ReleaseCapture can't take the mouse from the list later.
        if !GetCapture().is_invalid() {
            let _ = ReleaseCapture();
        }
        let _ = SetCapture(hwnd);
        let point = |lparam: LPARAM| {
            let x = (lparam.0 & 0xffff) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xffff) as i16 as f32;
            Point::new(x / scale, y / scale)
        };
        // A press inside the list picks on release (as Windows' lists do); a press outside closes it.
        let mut picked = 0u32;
        let mut closed = Closed::Gone;
        let mut msg = MSG::default();
        // Opens row `i`'s side list beside it and waits for it: Some(id) when something in it was
        // picked; None when it closed, after which this list goes on (or closes too: `closed`).
        let side = |open: &Open, i: usize, keyboard: bool, closed: &mut Closed| -> Option<u32> {
            let (top, rh) = open.rows[i];
            let row_top = y + ((top - open.top + open.edge) * scale).round() as i32;
            let row = RECT { left: x, top: row_top, right: x + pw, bottom: row_top + (rh * scale).round() as i32 };
            let at = x + pw - one;
            // (Its first row level with this one.)
            let up = ((open.edge - 1.0) * scale).round() as i32;
            let sub = DropList { items: items[i].submenu.clone(), under: RECT { left: at, top: row_top - one, right: at, bottom: row_top + one - up }, look: list.look.clone(), menu: true, right: false, keyboard };
            let (id, how) = run(owner, &sub, Some(Parent { list: place, row }));
            if id != 0 {
                return Some(id);
            }
            // The mouse is this list's again.
            let _ = SetCapture(open.hwnd);
            if let Closed::Pressed(p) = how {
                if !in_rect(&place, p) {
                    *closed = how;
                }
            }
            None
        };
        // After a side list closed without a pick: the choice under the mouse is lit, or the one
        // that opened it (which then opens again only once the mouse has left it, or on a click).
        let relight = |open: &mut Open, i: usize| {
            let mut c = POINT::default();
            let _ = GetCursorPos(&mut c);
            let p = Point::new((c.x - x) as f32 / scale, (c.y - y) as f32 / scale);
            open.hot = if open.inside(p) { open.row_at(p).filter(|r| selectable(&items[*r])) } else { Some(i) };
        };
        // A side list, while the mouse is over the list it came from: since when (the message's
        // time), and the nearest it came to this list (screen x).
        let mut back: Option<(u32, i32)> = None;
        // A slider's new value goes to the window at once, so it shows while the menu stays open.
        let tell = |open: &Open, i: usize| {
            if let Some(Some(s)) = open.sliders.get(i) {
                use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
                let _ = PostMessageW(Some(owner), WM_APP_MENU_SLIDER, WPARAM(items[i].id as usize), LPARAM(s.value.round() as isize));
            }
        };
        let is_slider = |open: &Open, i: usize| open.sliders.get(i).is_some_and(Option::is_some);
        loop {
            // (A hidden test copy is never in front, testhide.rs: there only the capture counts.)
            let front = crate::frame::testhide::on() || GetForegroundWindow() == owner || GetForegroundWindow() == owner_of(owner);
            if GetCapture() != hwnd || !front {
                break;
            }
            if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                PostQuitMessage(msg.wParam.0 as i32);
                break;
            }
            let mut repaint = false;
            match msg.message {
                WM_PAINT if msg.hwnd == hwnd => {
                    // (Validated first: a paint that asks for one more isn't swallowed.)
                    let _ = ValidateRect(Some(hwnd), None);
                    open.paint(items, &list.look);
                    continue;
                }
                WM_MOUSEMOVE if msg.hwnd == hwnd && open.dragging.is_some() => {
                    let i = open.dragging.unwrap_or(0);
                    if open.slide(i, Some(point(msg.lParam).x), 0.0) {
                        tell(&open, i);
                        repaint = true;
                    }
                }
                WM_MOUSEMOVE if msg.hwnd == hwnd => {
                    let p = point(msg.lParam);
                    // A side list: back over the list it came from (not its own row), it closes -
                    // after a moment, or at once when the mouse heads away: on its way here from
                    // the row, the mouse often cuts across the rows below.
                    if let Some(par) = parent {
                        let sp = POINT { x: x + (p.x * scale).round() as i32, y: y + (p.y * scale).round() as i32 };
                        if !open.inside(p) && in_rect(&par.list, sp) && !in_rect(&par.row, sp) {
                            // (How far `a` is nearer this list than `b`: it can be on either side.)
                            let nearer = |a: i32, b: i32| if x >= par.list.left { a - b } else { b - a };
                            let (since, best) = match back {
                                Some(b) => b,
                                None => {
                                    SetTimer(Some(hwnd), BACK_TIMER, BACK_WAIT_MS, None);
                                    (msg.time, sp.x)
                                }
                            };
                            let best = if nearer(sp.x, best) > 0 { sp.x } else { best };
                            back = Some((since, best));
                            if msg.time.wrapping_sub(since) >= BACK_WAIT_MS || nearer(best, sp.x) >= BACK_AWAY {
                                closed = Closed::Back;
                                break;
                            }
                        } else if back.take().is_some() {
                            let _ = KillTimer(Some(hwnd), BACK_TIMER);
                        }
                    }
                    let at = open.row_at(p).filter(|i| selectable(&items[*i]));
                    if (at.is_some() || list.menu) && at != open.hot {
                        open.hot = at;
                        repaint = true;
                        // Over a choice with a side list: it opens.
                        if let Some(i) = at.filter(|i| !items[*i].submenu.is_empty()) {
                            open.paint(items, &list.look);
                            if let Some(id) = side(&open, i, false, &mut closed) {
                                picked = id;
                                break;
                            }
                            if closed != Closed::Gone {
                                break;
                            }
                            relight(&mut open, i);
                        }
                    }
                }
                WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN | WM_MBUTTONDOWN if msg.hwnd == hwnd => {
                    let p = point(msg.lParam);
                    if !open.inside(p) {
                        closed = Closed::Pressed(POINT { x: x + (p.x * scale).round() as i32, y: y + (p.y * scale).round() as i32 });
                        break;
                    }
                    if let Some(i) = open.row_at(p).filter(|i| msg.message == WM_LBUTTONDOWN && is_slider(&open, *i)) {
                        open.dragging = Some(i);
                        open.hot = Some(i);
                        if open.slide(i, Some(p.x), 0.0) {
                            tell(&open, i);
                        }
                        repaint = true;
                    }
                }
                // Letting go of a slider: the menu stays open for more.
                WM_LBUTTONUP if msg.hwnd == hwnd && open.dragging.is_some() => {
                    open.dragging = None;
                    repaint = true;
                }
                WM_LBUTTONUP if msg.hwnd == hwnd => {
                    let at = open.row_at(point(msg.lParam));
                    if let Some(i) = at.filter(|i| pickable(&items[*i]) && !is_slider(&open, *i)) {
                        picked = items[i].id;
                        break;
                    }
                    // A click on a choice with a side list opens it (again).
                    if let Some(i) = at.filter(|i| selectable(&items[*i]) && !items[*i].submenu.is_empty()) {
                        open.hot = Some(i);
                        open.paint(items, &list.look);
                        if let Some(id) = side(&open, i, false, &mut closed) {
                            picked = id;
                            break;
                        }
                        if closed != Closed::Gone {
                            break;
                        }
                        relight(&mut open, i);
                        repaint = true;
                    }
                }
                // A side list the mouse left for the list it came from, and stayed there.
                WM_TIMER if msg.hwnd == hwnd && msg.wParam.0 == BACK_TIMER => {
                    if back.is_some() {
                        closed = Closed::Back;
                        break;
                    }
                    let _ = KillTimer(Some(hwnd), BACK_TIMER);
                }
                WM_NCLBUTTONDOWN | WM_NCRBUTTONDOWN => break,
                WM_MOUSEWHEEL => {
                    let notches = ((msg.wParam.0 >> 16) & 0xffff) as i16 as f32 / 120.0;
                    // Over a slider: a step per notch.
                    match open.hot.filter(|i| is_slider(&open, *i)) {
                        Some(i) => {
                            if open.slide(i, None, notches.signum()) {
                                tell(&open, i);
                            }
                        }
                        None => open.scroll_by(-notches * WHEEL_ROWS * list.look.row_h),
                    }
                    repaint = true;
                }
                WM_KEYDOWN | WM_SYSKEYDOWN => {
                    let vk = msg.wParam.0 as u16;
                    let move_to = |open: &mut Open, to: Option<usize>| {
                        if let Some(t) = to {
                            open.hot = Some(t);
                            open.scroll_to_show(t);
                        }
                    };
                    match vk {
                        k if k == VK_ESCAPE.0 || k == VK_TAB.0 => break,
                        // Enter, Space or Right on a choice with a side list opens it.
                        k if (k == VK_RETURN.0 || k == VK_SPACE.0 || k == VK_RIGHT.0) && open.hot.is_some_and(|i| !items[i].submenu.is_empty()) => {
                            let i = open.hot.unwrap_or(0);
                            if let Some(id) = side(&open, i, true, &mut closed) {
                                picked = id;
                                break;
                            }
                            if closed != Closed::Gone {
                                break;
                            }
                        }
                        // Left in a side list goes back to the list it came from.
                        k if k == VK_LEFT.0 && parent.is_some() && !open.hot.is_some_and(|i| is_slider(&open, i)) => break,
                        k if k == VK_RETURN.0 || k == VK_SPACE.0 => {
                            if let Some(i) = open.hot.filter(|i| !is_slider(&open, *i) && pickable(&items[*i])) {
                                picked = items[i].id;
                            }
                            break;
                        }
                        // Left and Right move a slider a step.
                        k if (k == VK_LEFT.0 || k == VK_RIGHT.0) && open.hot.is_some_and(|i| is_slider(&open, i)) => {
                            let i = open.hot.unwrap_or(0);
                            if open.slide(i, None, if k == VK_RIGHT.0 { 1.0 } else { -1.0 }) {
                                tell(&open, i);
                            }
                        }
                        k if k == VK_DOWN.0 => { let to = next_pick(items, open.hot, 1); move_to(&mut open, to) },
                        k if k == VK_UP.0 => { let to = next_pick(items, open.hot, -1); move_to(&mut open, to) },
                        k if k == VK_HOME.0 => { let to = next_pick(items, None, 1); move_to(&mut open, to) },
                        k if k == VK_END.0 => { let to = next_pick(items, None, -1); move_to(&mut open, to) },
                        k if k == VK_NEXT.0 || k == VK_PRIOR.0 => {
                            let step = if k == VK_NEXT.0 { 1 } else { -1 };
                            let mut to = open.hot;
                            for _ in 0..MOST - 1 {
                                to = next_pick(items, to, step);
                            }
                            move_to(&mut open, to);
                        }
                        // Alt+Down / Alt+Up / F4 close it again, as in Windows.
                        0x73 => break,
                        _ => {
                            let _ = TranslateMessage(&msg);
                        }
                    }
                    repaint = true;
                }
                WM_CHAR => {
                    if let Some(c) = char::from_u32(msg.wParam.0 as u32) {
                        if let Some(t) = by_letter(items, open.hot, c) {
                            open.hot = Some(t);
                            open.scroll_to_show(t);
                            repaint = true;
                        }
                    }
                }
                _ => {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            if repaint {
                open.paint(items, &list.look);
            }
        }
        if GetCapture() == hwnd {
            let _ = ReleaseCapture();
        }
        let _ = DestroyWindow(open.hwnd);
        (picked, closed)
    }
}

/// The window that owns `hwnd` (the main window, for the Settings window), or the one it's a part of
/// (the main window, for Settings as a tab), or `hwnd` itself.
fn owner_of(hwnd: HWND) -> HWND {
    use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, GetWindow, GA_ROOT, GW_OWNER};
    // SAFETY: plain queries.
    unsafe { GetWindow(hwnd, GW_OWNER).unwrap_or_else(|_| GetAncestor(hwnd, GA_ROOT)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items() -> Vec<MenuItem> {
        vec![MenuItem::new(0, "Default").disabled(true), MenuItem::new(1, "AMD Radeon"), MenuItem::new(2, "Chrome"), MenuItem::separator(), MenuItem::new(0, "Your skins").disabled(true), MenuItem::new(3, "Classic")]
    }

    #[test]
    fn the_arrows_skip_titles_and_lines() {
        let it = items();
        assert_eq!(next_pick(&it, None, 1), Some(1));
        assert_eq!(next_pick(&it, Some(2), 1), Some(5));
        assert_eq!(next_pick(&it, Some(5), 1), Some(5), "stays at the end");
        assert_eq!(next_pick(&it, Some(1), -1), Some(1), "stays at the top");
        assert_eq!(next_pick(&it, None, -1), Some(5));
    }

    #[test]
    fn a_letter_jumps_to_the_next_choice_with_it() {
        let it = items();
        assert_eq!(by_letter(&it, None, 'c'), Some(2));
        assert_eq!(by_letter(&it, Some(2), 'C'), Some(5));
        assert_eq!(by_letter(&it, Some(5), 'c'), Some(2), "round the end");
        assert_eq!(by_letter(&it, None, 'd'), None, "a group's title isn't a choice");
    }

    #[test]
    fn rows_stack_with_thin_lines() {
        let r = rows(&items(), ROW_H, LINE_H);
        assert_eq!(r[3], (3.0 * ROW_H, LINE_H));
        assert_eq!(r[4].0, 3.0 * ROW_H + LINE_H);
    }
}
