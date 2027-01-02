//! The skin editor's mouse and keyboard.
//!
//! Keyboard: Tab and Shift+Tab go from one setting to the next, the arrows between things that go
//! together (choices, parts, cards, a slider's values); Space or Enter presses, flips or opens; Delete
//! puts a slider back, or deletes a skin of one's own; F2 renames it; Ctrl+F searches; Ctrl+Z and
//! Ctrl+Y undo and redo; Ctrl+Shift+L switches light / dark as in the main window; Esc closes the
//! colour picker, empties the search, then closes the window (as Ctrl+W).

use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END,
    VK_ESCAPE, VK_F2, VK_F4, VK_HOME, VK_LEFT, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};

use super::picker::Pick;
use super::rows::{self, At, Kind};
use super::{values, Act, Ask, Grab, Hot, Job, SkinWindow};
use crate::app::AppState;
use crate::kit::ask::Answer;
use crate::ui::{Command, Point, Rect};

/// One notch of the mouse wheel scrolls this far.
const WHEEL_STEP: f32 = 96.0;
/// A press this near a slider's knob takes it where it is; elsewhere the knob jumps to the mouse.
const KNOB_GRAB: f32 = 8.0;

pub(super) fn shift_down() -> bool {
    // SAFETY: a plain key-state query.
    unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 }
}

/// Things side by side that Tab takes as one, and the arrows go between.
fn group(hot: Hot) -> Option<(u8, At)> {
    let none = (0, 0);
    Some(match hot {
        Hot::View(_) => (1, none),
        Hot::All(_) => (2, none),
        Hot::Part(_) => (3, none),
        Hot::Choice(at, _) => (4, at),
        Hot::Thumb(at, _) | Hot::Browse(at) => (5, at),
        Hot::Grid(at, _) => (6, at),
        Hot::Pick(Pick::Used(_)) => (7, none),
        Hot::Pick(Pick::Stop(_)) => (8, none),
        Hot::Pick(Pick::Follow(_)) => (9, none),
        Hot::Card(_) => (10, none),
        _ => return None,
    })
}

/// Whether going there with an arrow picks it at once.
fn picks(hot: Hot) -> bool {
    matches!(hot, Hot::View(_) | Hot::All(_) | Hot::Part(_) | Hot::Choice(..))
}

/// What follows the mouse while it's held.
fn drags(hot: Hot) -> bool {
    matches!(hot, Hot::Slide(_) | Hot::Pad(_) | Hot::Pick(Pick::Shade | Pick::Hue | Pick::SeeThrough))
}

impl SkinWindow {
    // ------------------------------------------------------------ the mouse

    pub(super) fn mouse_move(&mut self, p: Point, app: &mut AppState) -> Vec<Ask> {
        self.mouse = Some(p);
        // (Hidden for a test driver, the real mouse is never here: Windows would say it left.)
        if !self.tracking && !crate::frame::testhide::on() {
            let mut tme = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: self.hwnd, dwHoverTime: 0 };
            // SAFETY: a valid struct for our own window.
            self.tracking = unsafe { TrackMouseEvent(&mut tme) }.is_ok();
        }
        if self.asking.is_some() {
            if self.ask.mouse_move(p) == Answer::Redraw {
                self.invalidate();
            }
            return Vec::new();
        }
        if self.holding.active() {
            self.holding.at = p;
            return Vec::new();
        }
        if self.dragging.is_some() {
            return self.drag_to(p, app);
        }
        if let Some(grab) = self.thumb {
            let track = self.bar.track(self.page.view);
            if let Some(thumb) = self.scroller.thumb(track) {
                let to = self.scroller.offset_for_thumb(track, thumb.h, p.y - grab);
                self.scroller.jump_to(to);
                self.invalidate();
            }
            return Vec::new();
        }
        let hover = self.target_at(p);
        // (The tip on the picture goes with the mouse, and the line at the bottom has one when it's cut.)
        if hover != self.hover || matches!(hover, Some(Hot::Picture(_))) || (hover.is_none() && self.page.says.contains(p)) {
            self.hover = hover;
            self.invalidate();
        }
        Vec::new()
    }

    pub(super) fn mouse_down(&mut self, p: Point, double: bool, app: &mut AppState) -> Vec<Ask> {
        self.cues = false;
        self.act_on_char = None;
        if let Some(id) = self.asking.as_ref().map(|q| q.0) {
            // (Not before the question is drawn: a click meant for something else mustn't answer it.)
            let a = if self.ask.shown(id) { self.ask.mouse_down(p) } else { Answer::Nothing };
            return self.answer(a, app);
        }
        let (now, place) = (self.now(), self.bar.place(self.page.view));
        if self.holding.press(self.hwnd, place, &mut self.scroller, 0, p, now) {
            self.invalidate();
            return Vec::new();
        }
        let mut asks = self.end_before(app);
        // A click anywhere ends typing (what was typed is kept).
        if self.typing.is_some() {
            asks.extend(self.end_typing(app, true));
            if self.layout_dirty {
                self.layout(app);
            }
        }
        // SAFETY: focus and capture on our own window.
        unsafe {
            if GetFocus() != self.hwnd {
                crate::frame::testhide::focus(self.hwnd);
            }
            SetCapture(self.hwnd);
        }
        let Some(hot) = self.target_at(p) else { return asks };
        self.pressed = Some(hot);
        self.invalidate();
        if hot == Hot::Bar {
            self.thumb = self.scroller.thumb(self.bar.track(self.page.view)).map(|t| p.y - t.y);
            return asks;
        }
        if !matches!(hot, Hot::Close | Hot::Picture(_)) {
            self.focus = Some(hot);
        }
        if !self.enabled(hot, app) {
            return asks;
        }
        match hot {
            Hot::Before => asks.extend(self.show_before(app)),
            // A double-click puts it back; the first click may have moved the knob, and one undo puts
            // back what was there before it.
            Hot::Slide(at) if double => {
                self.edit_group = self.press_group.take();
                asks.extend(self.reset(at, app));
                self.edit_group = None;
            }
            Hot::Pad(_) if double => asks.extend(self.change_text(app, |t| crate::skin::without_value(t, "wallpaper-position"))),
            _ if drags(hot) => asks.extend(self.grab(hot, p, app)),
            _ => {}
        }
        asks
    }

    /// Takes hold of a slider, the wallpaper or the colour picker at `p`.
    fn grab(&mut self, hot: Hot, p: Point, app: &mut AppState) -> Vec<Ask> {
        let Some(b) = self.on_screen(hot) else { return Vec::new() };
        let (grab, go) = match hot {
            Hot::Slide(at) => {
                let knob = knob_x(at, b, &app.theme).filter(|x| (p.x - x).abs() <= KNOB_GRAB);
                (Grab::Slide(at, knob.map_or(0.0, |x| p.x - x)), knob.is_none())
            }
            Hot::Pad(_) => {
                // Grabbed where it is: it moves with the mouse from there (nothing jumps).
                let theme = app.theme.clone();
                let room = self.wall_in(&theme, b).map_or((0.0, 0.0), |(_, _, (w, h))| (b.w - w, b.h - h));
                (Grab::Pad { from: p, place: (values::number_of("across", &theme), values::number_of("down", &theme)), room }, false)
            }
            Hot::Pick(pick) => (Grab::Pick(pick), true),
            _ => return Vec::new(),
        };
        self.start_dragging(grab);
        if go { self.drag_to(p, app) } else { Vec::new() }
    }

    /// What is held follows the mouse to `p`.
    fn drag_to(&mut self, p: Point, app: &mut AppState) -> Vec<Ask> {
        let Some(grab) = self.dragging.as_ref().map(|d| d.grab) else { return Vec::new() };
        match grab {
            Grab::Slide(at, dx) => {
                let (row, Some(b)) = (rows::get(at), self.on_screen(Hot::Slide(at))) else { return Vec::new() };
                let Kind::Slider(min, max, step) = row.kind else { return Vec::new() };
                let theme = app.theme.clone();
                let standard = self.standard(row.key, &theme);
                let (x0, w, x) = (b.x + 7.0, b.w - 14.0, p.x - dx);
                let v = if row.key == "wallpaper-zoom" { values::zoom_at(x0, w, x, (min, max)) } else { values::slide_at(x0, w, x, (min, max, step), standard) };
                self.slide_to(at, v, app)
            }
            Grab::Pad { from, place, room } => self.place_to(values::pan_place(place, (p.x - from.x, p.y - from.y), room), app),
            Grab::Pick(pick) => {
                let (Some(b), Some(mut picker)) = (self.on_screen(Hot::Pick(pick)), self.picker.clone()) else { return Vec::new() };
                // (The slider's knob runs a little inside its room.)
                let b = if pick == Pick::SeeThrough { b.inset(7.0, 0.0) } else { b };
                let c = picker.drag(pick, b, p, &self.shown(picker.key));
                self.picker = Some(picker);
                self.invalidate();
                self.paint_it(c, app)
            }
        }
    }

    pub(super) fn mouse_up(&mut self, p: Point, app: &mut AppState) -> Vec<Ask> {
        if let Some(id) = self.asking.as_ref().map(|q| q.0) {
            let a = if self.ask.shown(id) { self.ask.mouse_up(p) } else { Answer::Nothing };
            return self.answer(a, app);
        }
        let held = self.holding.release(self.hwnd);
        let was = self.pressed.take();
        self.thumb = None;
        self.end_dragging();
        let mut asks = self.end_before(app);
        release();
        self.invalidate();
        let Some(hot) = was.filter(|h| !held && Some(*h) == self.target_at(p) && self.enabled(*h, app)) else { return asks };
        if hot != Hot::Before && hot != Hot::Bar && !drags(hot) {
            asks.extend(self.activate(hot, app));
        }
        self.hover = if self.layout_dirty { None } else { self.target_at(p) };
        asks
    }

    pub(super) fn wheel(&mut self, p: Point, notches: f32) {
        let now = self.now();
        let over = !self.edit || p.x >= self.page.panel.x;
        if over && self.asking.is_none() && self.scroller.scroll_by(-notches * WHEEL_STEP, now) {
            self.hover = None;
            self.invalidate();
        }
    }

    // ------------------------------------------------------------ the keyboard

    /// What Tab goes to, in order: of things that go together only the one that's picked (or has the
    /// keyboard, or the first).
    fn stops(&self, app: &AppState) -> Vec<Hot> {
        let mut out: Vec<Hot> = Vec::new();
        let all: Vec<Hot> = self.page.spots.iter().map(|s| s.hot).filter(|h| *h != Hot::SearchClear && self.enabled(*h, app)).collect();
        let card = match self.focus {
            Some(Hot::Card(i) | Hot::CardEdit(i) | Hot::CardMore(i)) => i,
            _ => self.cards.iter().position(|c| c.id.eq_ignore_ascii_case(&app.settings.skin)).unwrap_or(0),
        };
        for &hot in &all {
            match hot {
                Hot::Card(i) | Hot::CardEdit(i) | Hot::CardMore(i) => {
                    if i == card {
                        out.push(hot);
                    }
                }
                _ => match group(hot) {
                    None => out.push(hot),
                    Some(g) if out.iter().any(|o| group(*o) == Some(g)) => {}
                    Some(g) => {
                        let mine = || all.iter().copied().filter(|h| group(*h) == Some(g));
                        let here = self.focus.filter(|f| mine().any(|m| m == *f));
                        out.push(here.or_else(|| mine().find(|h| self.is_on(*h, app))).unwrap_or(hot));
                    }
                },
            }
        }
        out
    }

    /// The keyboard goes to the next stop (or the one before).
    pub(super) fn move_focus(&mut self, by: isize, app: &AppState) {
        if self.layout_dirty {
            self.layout(app);
        }
        let stops = self.stops(app);
        if stops.is_empty() {
            return;
        }
        let n = stops.len() as isize;
        let at = self.focus.and_then(|f| stops.iter().position(|s| *s == f));
        let next = match at {
            Some(a) => (a as isize + by).rem_euclid(n),
            None if by < 0 => n - 1,
            // (From the window itself: the first setting, or the skins.)
            None => stops.iter().position(|s| self.page.at(*s).is_some_and(|s| s.scrolls)).unwrap_or(0) as isize,
        };
        self.set_focus(stops[next as usize]);
    }

    fn set_focus(&mut self, hot: Hot) {
        self.focus = Some(hot);
        self.cues = true;
        let now = self.now();
        if let Some(s) = self.page.at(hot).filter(|s| s.scrolls) {
            self.scroller.reveal(s.rect.y - 26.0, s.rect.bottom() + 12.0, 8.0, now);
        }
        self.invalidate();
    }

    /// An arrow among things that go together. Whether it was used.
    fn step_in_group(&mut self, vk: u16, app: &mut AppState, asks: &mut Vec<Ask>) -> bool {
        let Some((hot, g)) = self.focus.and_then(|h| Some((h, group(h)?))) else { return false };
        let all: Vec<Hot> = self.page.spots.iter().map(|s| s.hot).filter(|h| group(*h) == Some(g) && self.enabled(*h, app)).collect();
        let Some(at) = all.iter().position(|h| *h == hot) else { return false };
        // Up and down go a line in the squares and the cards; among the others they go to the next
        // setting.
        let line = match hot {
            Hot::Grid(..) => Some(3),
            Hot::Card(_) => Some(self.page.across),
            _ => None,
        };
        let step: isize = match vk {
            k if k == VK_LEFT.0 => -1,
            k if k == VK_RIGHT.0 => 1,
            k if k == VK_UP.0 && line.is_some() => -(line.unwrap_or(1) as isize),
            k if k == VK_DOWN.0 && line.is_some() => line.unwrap_or(1) as isize,
            k if k == VK_HOME.0 => -(at as isize),
            k if k == VK_END.0 => (all.len() - 1 - at) as isize,
            _ => return false,
        };
        let next = at as isize + step;
        if next >= 0 && next < all.len() as isize && step != 0 {
            let to = all[next as usize];
            if picks(to) {
                asks.extend(self.activate(to, app));
                if self.layout_dirty {
                    self.layout(app);
                }
            }
            self.set_focus(to);
        }
        self.cues = true;
        true
    }

    /// An arrow, Home, End, PageUp or PageDown on a slider, the wallpaper's place or the picker; Delete
    /// puts it back. Whether it was used.
    fn nudge(&mut self, vk: u16, repeat: bool, app: &mut AppState, asks: &mut Vec<Ask>) -> bool {
        let is = |k: VIRTUAL_KEY| vk == k.0;
        let (dx, dy) = match () {
            _ if is(VK_LEFT) => (-1.0, 0.0),
            _ if is(VK_RIGHT) => (1.0, 0.0),
            _ if is(VK_UP) => (0.0, -1.0),
            _ if is(VK_DOWN) => (0.0, 1.0),
            _ => (0.0, 0.0),
        };
        let page = if is(VK_PRIOR) { 10.0 } else if is(VK_NEXT) { -10.0 } else { 0.0 };
        let back = is(VK_DELETE) || is(VK_BACK);
        let moved = dx != 0.0 || dy != 0.0 || page != 0.0;
        let Some(hot) = self.focus.filter(|h| self.enabled(*h, app)) else { return false };
        // Held down, a key is one undo step; the next change is another.
        let group = match self.key_group.filter(|_| repeat) {
            Some(g) => g,
            None => self.new_group(),
        };
        self.edit_group = Some(group);
        let done = match hot {
            Hot::Slide(at) => {
                let Kind::Slider(min, max, step) = rows::get(at).kind else { return false };
                let v = values::number_of(rows::get(at).key, &app.theme);
                let to = match () {
                    _ if is(VK_HOME) => Some(min),
                    _ if is(VK_END) => Some(max),
                    _ if dx != 0.0 || page != 0.0 => Some(((v + (dx + page) * step) / step).round() * step),
                    _ => None,
                };
                match to {
                    Some(to) => asks.extend(self.slide_to(at, to, app)),
                    None if back => asks.extend(self.reset(at, app)),
                    None => {}
                }
                to.is_some() || back
            }
            Hot::Pad(_) if moved || is(VK_HOME) || is(VK_END) => {
                let (x, y) = (values::number_of("across", &app.theme), values::number_of("down", &app.theme));
                let x = if is(VK_HOME) { 0.0 } else if is(VK_END) { 100.0 } else { x + dx };
                asks.extend(self.place_to((x, y + dy - page), app));
                true
            }
            Hot::Pad(_) if back => {
                asks.extend(self.change_text(app, |t| crate::skin::without_value(t, "wallpaper-position")));
                true
            }
            Hot::Pick(pick @ (Pick::Shade | Pick::Hue | Pick::SeeThrough)) if moved && (pick == Pick::Shade || dx != 0.0 || page != 0.0) => {
                if let Some(mut picker) = self.picker.clone() {
                    let by = if pick == Pick::Shade { (dx, dy - page) } else { (dx + page, 0.0) };
                    let c = picker.step(pick, by, &self.shown(picker.key));
                    self.picker = Some(picker);
                    asks.extend(self.paint_it(c, app));
                }
                true
            }
            _ => false,
        };
        self.edit_group = None;
        if done {
            self.key_group = Some(group);
            self.cues = true;
            self.invalidate();
        }
        done
    }

    /// A key, when the window (not the text box) has the keyboard. Returns whether it was used.
    /// `repeat`: the key is held down and this is Windows repeating it.
    pub(super) fn key(&mut self, vk: u16, repeat: bool, app: &mut AppState, asks: &mut Vec<Ask>) -> bool {
        // SAFETY: plain key-state queries.
        let (ctrl, alt) = unsafe { (GetKeyState(VK_CONTROL.0 as i32) < 0, GetKeyState(VK_MENU.0 as i32) < 0) };
        let shift = shift_down();
        let is = |k: VIRTUAL_KEY| vk == k.0;
        self.act_on_char = None;
        if let Some(id) = self.asking.as_ref().map(|q| q.0) {
            // Enter held a moment too long on Delete, or a key pressed before the question was even
            // drawn, must not answer it.
            if !repeat && self.ask.shown(id) {
                let a = self.ask.key(vk);
                asks.extend(self.answer(a, app));
            }
            return true;
        }
        if self.before.is_some() {
            return true;
        }
        if self.dragging.is_some() {
            if is(VK_ESCAPE) {
                asks.extend(self.cancel_dragging(app));
                release();
            }
            return true;
        }
        if alt && !is(VK_DOWN) {
            return false;
        }
        if self.layout_dirty {
            self.layout(app);
        }
        if !ctrl && !alt && (self.nudge(vk, repeat, app, asks) || self.step_in_group(vk, app, asks)) {
            return true;
        }
        let card = match self.focus {
            Some(Hot::Card(i) | Hot::CardEdit(i) | Hot::CardMore(i)) if !self.edit => self.cards.get(i).map(|c| c.id.clone()),
            _ => None,
        };
        let now = self.now();
        match () {
            _ if is(VK_ESCAPE) && self.picker.is_some() => {
                let p = self.picker.take();
                self.focus = p.and_then(|p| Some(Hot::Colour(p.at, values::colours_in(rows::get(p.at)).iter().position(|c| c.0 == p.key)?)));
                self.lay_out_again();
            }
            _ if is(VK_ESCAPE) && self.edit && !self.query.is_empty() => self.search(String::new()),
            _ if is(VK_ESCAPE) || (ctrl && vk == 'W' as u16) => asks.push(Ask::Job(Job::Close)),
            // Light or dark, as in the main window: switches to the skin's other half (if it has one).
            _ if ctrl && shift && vk == 'L' as u16 => asks.push(Ask::Command(Command::ToggleTheme)),
            _ if ctrl && vk == 'Z' as u16 => asks.extend(self.undo_step(app, shift)),
            _ if ctrl && vk == 'Y' as u16 => asks.extend(self.undo_step(app, true)),
            _ if ctrl && vk == 'F' as u16 => asks.extend(self.activate(Hot::Search, app)),
            _ if is(VK_TAB) => self.move_focus(if shift { -1 } else { 1 }, app),
            _ if is(VK_F2) && card.is_some() => asks.extend(self.act(Act::Rename, &card.unwrap_or_default(), app)),
            _ if is(VK_DELETE) && card.is_some() => asks.extend(self.act(Act::Delete, &card.unwrap_or_default(), app)),
            // (Alt+Down opens a drop-down, below.)
            _ if !alt && !ctrl && (is(VK_UP) || is(VK_DOWN)) => self.move_focus(if is(VK_UP) { -1 } else { 1 }, app),
            _ if is(VK_SPACE) || is(VK_RETURN) || is(VK_F4) || is(VK_DOWN) => {
                self.cues = true;
                let Some(hot) = self.focus.filter(|h| self.page.at(*h).is_some() && self.enabled(*h, app)) else { return true };
                let opens = matches!(hot, Hot::Drop(_) | Hot::CardMore(_));
                let press = is(VK_SPACE) || is(VK_RETURN);
                match hot {
                    Hot::Before if press && !repeat => asks.extend(self.show_before(app)),
                    // Typing starts, and lists open, when the key's character has come (it would go in
                    // the box, or close the list again).
                    _ if press && !repeat && (opens || matches!(hot, Hot::Number(_) | Hot::Text(_) | Hot::Search | Hot::Pick(Pick::Code))) => self.act_on_char = Some(hot),
                    _ if (press && !repeat) || (!press && opens) => asks.extend(self.activate(hot, app)),
                    _ => {}
                }
                self.invalidate();
            }
            _ if is(VK_NEXT) || is(VK_PRIOR) => {
                let step = (self.page.view.h - 40.0).max(40.0);
                if self.scroller.scroll_by(if is(VK_NEXT) { step } else { -step }, now) {
                    self.invalidate();
                }
            }
            _ => return false,
        }
        true
    }
}

/// Where slider `at`'s knob is across, in its place `b`.
fn knob_x(at: At, b: Rect, t: &crate::theme::Theme) -> Option<f32> {
    let row = rows::get(at);
    let Kind::Slider(min, max, _) = row.kind else { return None };
    let share = values::share_of(row.key, values::number_of(row.key, t), (min, max));
    Some(b.x + 7.0 + (b.w - 14.0).max(1.0) * share)
}

fn release() {
    // SAFETY: releasing our own capture.
    unsafe {
        let _ = ReleaseCapture();
    }
}
