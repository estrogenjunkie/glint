//! Changing skins: every setting's change, undo, what is typed, the lists' picks, making, renaming and
//! deleting skins, and what comes back from the background.

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{GetWindow, PostMessageW, GW_OWNER};

use super::jobs::{self, Ask, Bg, Job, JobDone};
use super::picker::{Pick, Picker, FOLLOW};
use super::rows::{self, At, Kind, Row, PARTS};
use super::{pictures, values, Act, Card, Grab, Hot, MenuFor, Partner, SkinWindow, Typing};
use crate::app::AppState;
use crate::kit::ask::Answer;
use crate::kit::droplist::{DropList, DropLook};
use crate::kit::textbox::{TextEvent, TextEventKind};
use crate::kit::{self, options};
use crate::settings::OptionStyle;
use crate::shell;
use crate::skin;
use crate::theme::{Color, Theme};
use crate::ui::{Command, Menu, MenuItem, Point, Rect};

/// How many changes can be undone.
const UNDO_STEPS: usize = 200;
/// The longest name of who made a skin.
const MAX_AUTHOR: usize = 80;
/// How long a wallpaper's longest side is when it's read small: for the picture of Glint, and a card.
pub(super) const SIDE: u32 = 640;
pub(super) const CARD_SIDE: u32 = 320;
const SAME_FONT: &str = "Same as the rest";
const AUTO_PARTNER: &str = "Auto";

/// A card's menu: its items, and which only the person's own skins have.
pub(super) const MENU: [(Act, &str, bool); 5] =
    [(Act::Copy, "Copy", false), (Act::Rename, "Rename", true), (Act::Author, "Made by", true), (Act::Export, "Export\u{2026}", false), (Act::Delete, "Delete", true)];

/// Who made the skin with `text` ("" when it doesn't say).
pub(super) fn author_of(text: &str) -> String {
    skin::value_in(text, "author").map(|v| v.trim().to_string()).unwrap_or_default()
}

/// The skins that can be `id`'s other half: every light one for a dark skin, every dark one for a light
/// one.
pub(super) fn partners(lib: &skin::Library, id: &str) -> Vec<Partner> {
    let Some(me) = lib.find(id) else { return Vec::new() };
    let called = |name: &str| lib.entries().iter().filter(|o| o.name.trim().to_lowercase() == name.trim().to_lowercase()).count();
    lib.entries()
        .iter()
        .filter(|o| o.dark != me.dark)
        .map(|o| Partner { id: o.id.clone(), name: o.name.clone(), written: if called(&o.name) > 1 { o.id.clone() } else { o.name.clone() } })
        .collect()
}

/// The name of `id`'s other half now ("None" when it has none).
pub(super) fn partner_name(lib: &skin::Library, id: &str) -> String {
    let Some(me) = lib.find(id) else { return String::new() };
    let twin = lib.twin(id, !me.dark);
    lib.find(&twin).filter(|o| o.id != me.id).map_or_else(|| "None".to_string(), |o| o.name.clone())
}

/// The choices of a row that has some.
pub(super) fn choices(row: &Row) -> &'static [(&'static str, &'static str, &'static str)] {
    match row.kind {
        Kind::Choice(l) | Kind::List(l) => l,
        _ => &[],
    }
}

/// Whether a row's choices are side by side (else they're in a drop-down).
pub(super) fn in_a_strip(row: &Row, style: OptionStyle) -> bool {
    matches!(row.kind, Kind::Choice(l) if style == OptionStyle::Buttons && options::side_by_side(l.iter().map(|c| c.1), 5))
}

impl SkinWindow {
    // ------------------------------------------------------------ what the skin is

    /// The text of the skin in use, its colours and the ones it uses most, read again when it changed.
    pub(super) fn refresh(&mut self, app: &AppState) {
        let now = (app.skins.generation, app.theme_generation, app.settings.skin.clone());
        if now == self.colours_for && !self.colours.is_empty() {
            return;
        }
        // A skin whose file is gone shows as Lilac, light or dark (as it looks).
        self.text = app
            .skins
            .find(&app.settings.skin)
            .or_else(|| app.skins.find(if app.dark { skin::DEFAULT } else { skin::DEFAULT_LIGHT }))
            .map_or_else(|| format!("dark: {}", app.dark), |e| e.text.clone());
        self.colours = values::colours(&self.text);
        self.used = values::palette(&self.colours, super::picker::USED);
        self.standards.clear();
        self.colours_for = now;
        if let Some(mut p) = self.picker.take() {
            p.follow(&self.shown(p.key));
            self.picker = Some(p);
        }
    }

    /// Colour `key` as the skin in use has it.
    pub(super) fn shown(&self, key: &str) -> values::Shown {
        self.colours.get(values::colour_at(key)).cloned().unwrap_or_default()
    }

    /// What slider `key` would be without the skin saying it.
    pub(super) fn standard(&mut self, key: &'static str, t: &Theme) -> f32 {
        if let Some(s) = self.standards.iter().find(|s| s.0 == key) {
            return s.1;
        }
        let v = values::standard(&self.text, key, t);
        self.standards.push((key, v));
        v
    }

    /// Whether the skin in use can be changed now.
    pub(super) fn can_change(&self, app: &AppState) -> bool {
        self.before.is_none() && app.skins.find(&app.settings.skin).is_some()
    }

    /// Whether row `at` can be changed now.
    pub(super) fn works(&self, at: At, app: &AppState) -> bool {
        let row = rows::get(at);
        self.can_change(app) && values::shows(row, &app.theme) && values::works(row, &app.theme)
    }

    // ------------------------------------------------------------ changing the skin

    /// Uses skin `id`.
    pub(super) fn pick(&mut self, app: &mut AppState, id: &str) -> Vec<Ask> {
        let mut asks = self.end_before(app);
        if app.settings.skin.eq_ignore_ascii_case(id) {
            return asks;
        }
        asks.extend(self.end_typing(app, true));
        app.pick_skin(id);
        self.status = None;
        self.status_mine = false;
        self.picker = None;
        self.lay_out_again();
        asks.push(Ask::RedrawMain);
        asks
    }

    /// The skin to change: the one in use, or when that came with Glint, a copy of it made now ("My
    /// skin"), which is used from now on. None when there is nothing to change (its file is gone).
    fn editable(&mut self, app: &mut AppState) -> Option<String> {
        let id = app.settings.skin.clone();
        let e = app.skins.find(&id)?;
        if !e.built_in() {
            return Some(e.id.clone());
        }
        let (from_name, from_text) = (e.name.clone(), e.text.clone());
        let name = app.skins.free_name("My skin");
        let text = skin::copy_text(&from_text, &name, &from_name);
        let new = app.skins.add(&name, &text);
        self.forget_steps(&new);
        app.pick_skin(&new);
        // A box open for the first one types on into the copy (its next letters too).
        if self.typing_for.as_ref().is_some_and(|(for_id, _)| *for_id == id) {
            self.typing_for = Some((new.clone(), text));
        }
        self.say(format!("Made {name}, your copy of {from_name}."), false);
        self.layout_dirty = true;
        Some(new)
    }

    /// Changes the skin in use: these settings get these values in its text, the look follows at once
    /// and the file is saved a moment later.
    fn change(&mut self, app: &mut AppState, changes: &[(&str, String)]) -> Vec<Ask> {
        if changes.is_empty() {
            return Vec::new();
        }
        self.change_text(app, |text| changes.iter().fold(text.to_string(), |t, (key, value)| skin::with_value(&t, key, value)))
    }

    /// [`SkinWindow::change`] with the skin's new text made by `edit` from its text now.
    pub(super) fn change_text(&mut self, app: &mut AppState, edit: impl Fn(&str) -> String) -> Vec<Ask> {
        // (Nothing to change, and a skin that came with Glint needs no copy.)
        if self.before.is_some() || app.skins.find(&app.settings.skin).is_none_or(|e| edit(&e.text) == e.text) {
            return Vec::new();
        }
        // The next "Saved…" may show again (unless this change makes a copy, which says so).
        self.status_mine = false;
        let Some(id) = self.editable(app) else { return Vec::new() };
        let Some(text) = app.skins.find(&id).map(|e| e.text.clone()) else { return Vec::new() };
        let new = edit(&text);
        if new != text {
            self.remember(&id, text, self.edit_group);
        }
        self.put_text(app, &id, &new);
        self.save_soon(&id);
        self.invalidate();
        vec![Ask::RedrawMain]
    }

    /// Skin `id` gets `text`, and Glint shows it. ("Light or dark" follows a skin that turned light.)
    fn put_text(&mut self, app: &mut AppState, id: &str, text: &str) {
        let was = app.dark;
        app.skins.set_text(id, text);
        app.apply_skin();
        if app.dark != was && app.settings.skin == id {
            app.pick_skin(id);
        }
    }

    /// Keeps `before` (skin `id`'s text before a change) as an undo step, unless the change is part of
    /// the same `group` as the last step, which already has it.
    fn remember(&mut self, id: &str, before: String, group: Option<u64>) {
        let joins = group.is_some() && group == self.undo_group;
        self.undo_group = group;
        self.redo.retain(|s| s.0 != id);
        if !self.firsts.iter().any(|f| f.0 == id) {
            self.firsts.push((id.to_string(), before.clone()));
        }
        if joins && self.undo.last().is_some_and(|s| s.0 == id) {
            return;
        }
        self.undo.push((id.to_string(), before));
        if self.undo.len() > UNDO_STEPS {
            self.undo.remove(0);
        }
    }

    /// Forgets what was changed in skin `id`: the id is a new skin's now, and undoing in it mustn't
    /// bring an older one's text.
    fn forget_steps(&mut self, id: &str) {
        self.undo.retain(|s| s.0 != id);
        self.redo.retain(|s| s.0 != id);
        self.firsts.retain(|s| s.0 != id);
    }

    /// Whether the skin in use has a step to undo (or to redo).
    pub(super) fn can_undo(&self, app: &AppState, redo: bool) -> bool {
        let steps = if redo { &self.redo } else { &self.undo };
        self.before.is_none() && app.skins.find(&app.settings.skin).is_some_and(|e| !e.built_in() && steps.iter().any(|s| s.0 == e.id))
    }

    /// Undoes the last change to the skin in use (or redoes the last one undone).
    pub(super) fn undo_step(&mut self, app: &mut AppState, redo: bool) -> Vec<Ask> {
        let asks = self.end_typing(app, true);
        if !self.can_undo(app, redo) {
            return asks;
        }
        let id = app.settings.skin.clone();
        let Some(now) = app.skins.find(&id).map(|e| e.text.clone()) else { return asks };
        let (from, to) = if redo { (&mut self.redo, &mut self.undo) } else { (&mut self.undo, &mut self.redo) };
        // (A step that wouldn't change anything, like a box put back with Esc, is passed over.)
        let text = loop {
            let Some(at) = from.iter().rposition(|s| s.0 == id) else { return asks };
            let (_, text) = from.remove(at);
            if text != now {
                break text;
            }
        };
        to.push((id.clone(), now));
        self.undo_group = None;
        self.put_text(app, &id, &text);
        self.save_soon(&id);
        self.lay_out_again();
        vec![Ask::RedrawMain]
    }

    /// The skin's text before its first change in this window, if it's another one now.
    pub(super) fn first(&self, app: &AppState) -> Option<&str> {
        let e = app.skins.find(&app.settings.skin)?;
        self.firsts.iter().find(|f| f.0 == e.id).map(|f| f.1.as_str()).filter(|f| *f != e.text)
    }

    /// "Hold to see before": Glint as the skin was when it was opened here, while it's held. Nothing is
    /// saved.
    pub(super) fn show_before(&mut self, app: &mut AppState) -> Vec<Ask> {
        let mut asks = self.end_typing(app, true);
        if self.before.is_some() {
            return asks;
        }
        let id = app.settings.skin.clone();
        let Some(first) = self.first(app).map(str::to_string) else { return asks };
        let Some(now) = app.skins.find(&id).map(|e| e.text.clone()) else { return asks };
        self.before = Some((id.clone(), now));
        self.put_text(app, &id, &first);
        self.lay_out_again();
        asks.push(Ask::RedrawMain);
        asks
    }

    /// It was let go: the skin as it is now.
    pub(super) fn end_before(&mut self, app: &mut AppState) -> Vec<Ask> {
        let Some((id, now)) = self.before.take() else { return Vec::new() };
        self.put_text(app, &id, &now);
        // (It counts as changed again, though it's what the file has: written once more.)
        if app.skins.unsaved(&id) {
            self.save_soon(&id);
        }
        self.lay_out_again();
        vec![Ask::RedrawMain]
    }

    /// Esc in a box: the skin's text as it was when the box opened, exactly as written, and no undo
    /// step left for what was typed.
    fn put_text_back(&mut self, app: &mut AppState, before: Option<String>) -> Vec<Ask> {
        let Some(before) = before else { return Vec::new() };
        let asks = self.change_text(app, |_| before.clone());
        if self.undo.last().is_some_and(|s| s.0 == app.settings.skin && s.1 == before) {
            self.undo.pop();
        }
        asks
    }

    // ------------------------------------------------------------ one setting

    /// A change from something the mouse or a key moves (kept for Esc while it's dragged).
    fn drag_change(&mut self, app: &mut AppState, changes: &[(&str, String)]) -> Vec<Ask> {
        if self.dragging.is_some() && !changes.is_empty() {
            // (A skin that came with Glint gets its copy first: what Esc puts back is the copy's text.)
            let Some(id) = self.editable(app) else { return Vec::new() };
            let text = app.skins.find(&id).map(|e| e.text.clone()).unwrap_or_default();
            if let Some(d) = self.dragging.as_mut() {
                d.changing(&id, &text);
            }
        }
        self.change(app, changes)
    }

    /// Slider `at` set to `v`.
    pub(super) fn slide_to(&mut self, at: At, v: f32, app: &mut AppState) -> Vec<Ask> {
        let key = rows::get(at).key;
        if !self.works(at, app) || !v.is_finite() {
            return Vec::new();
        }
        let (min, max) = values::ends(key);
        // (A number left to Glint isn't the skin's own, even when it's the same.)
        let unset = values::auto(key, &app.theme) == Some(true);
        if !unset && (v.clamp(min, max) - values::number_of(key, &app.theme)).abs() < 0.01 {
            return Vec::new();
        }
        if key == "sidebar-width" {
            // (Shows at once, also over a width the person dragged the sidebar to.)
            app.settings.sidebar_own_width = 0.0;
        }
        let changes = values::number_changes(key, v, &app.theme);
        self.drag_change(app, &changes)
    }

    /// Slider `at` back to what it is when the skin doesn't say.
    pub(super) fn reset(&mut self, at: At, app: &mut AppState) -> Vec<Ask> {
        if !self.works(at, app) {
            return Vec::new();
        }
        let (key, t) = (rows::get(at).key, app.theme.clone());
        if key == "sidebar-width" {
            app.settings.sidebar_own_width = 0.0;
        }
        self.change_text(app, |text| values::reset(text, key, &t))
    }

    /// The wallpaper at `x` across and `y` down (0 to 100): one line for both.
    pub(super) fn place_to(&mut self, (x, y): (f32, f32), app: &mut AppState) -> Vec<Ask> {
        if !self.can_change(app) || app.theme.wallpaper.is_empty() || !x.is_finite() || !y.is_finite() {
            return Vec::new();
        }
        let (x, y) = (x.round().clamp(0.0, 100.0), y.round().clamp(0.0, 100.0));
        if (x - values::number_of("across", &app.theme)).abs() < 0.5 && (y - values::number_of("down", &app.theme)).abs() < 0.5 {
            return Vec::new();
        }
        self.drag_change(app, &[("wallpaper-position", values::position_text(x / 100.0, Some(y / 100.0)))])
    }

    /// Choice `n` of row `at`.
    pub(super) fn choose(&mut self, at: At, n: usize, app: &mut AppState) -> Vec<Ask> {
        let row = rows::get(at);
        let Some((word, ..)) = choices(row).get(n) else { return Vec::new() };
        if !self.works(at, app) || values::word_of(row.key, &app.theme) == *word {
            return Vec::new();
        }
        let mut changes = values::word_changes(row.key, word, &app.theme);
        if row.key == "dark" {
            // (Turned and turned straight back: exactly the colours from before.)
            let id = &app.settings.skin;
            let before = self.undo.iter().rev().find(|s| s.0 == *id).map(|s| s.1.clone());
            if let Some(before) = before.filter(|t| values::turned_text(t, *word != "true") == self.text) {
                return self.change_text(app, |_| before.clone());
            }
            changes.extend(values::turned(&self.text, &self.colours, *word == "true"));
        }
        self.change(app, &changes)
    }

    /// Colour `key` of the open picker becomes `c` (one of its gradient's, if it's one).
    pub(super) fn paint_it(&mut self, c: Color, app: &mut AppState) -> Vec<Ask> {
        let Some((key, stop)) = self.picker.as_ref().map(|p| (p.key, p.stop)) else { return Vec::new() };
        let text = values::paint_text(&values::with_stop(&self.shown(key).paint, stop, c));
        if self.shown(key).follows.is_none() && self.shown(key).text == text {
            return Vec::new();
        }
        let changes = values::colour_changes(key, text, &app.theme);
        self.drag_change(app, &changes)
    }

    /// The skin's wallpaper is `name` now ("" for none: its line goes). A picture Glint can't find is
    /// said at the bottom.
    fn set_picture(&mut self, app: &mut AppState, name: &str) -> Vec<Ask> {
        let asks = if name.is_empty() { self.change_text(app, |t| skin::without_value(t, "wallpaper")) } else { self.change(app, &[("wallpaper", name.to_string())]) };
        // (A network path isn't looked for: a server that's away would hold up the window.)
        let wall = &app.theme.wallpaper;
        if !name.is_empty() && !wall.is_empty() && !skin::on_network(wall) && !Path::new(wall).is_file() {
            let file = name.rsplit(['\\', '/']).next().filter(|f| !f.is_empty()).unwrap_or(name);
            self.say(format!("Can\u{2019}t find \u{201c}{file}\u{201d}. Use the folder button to pick it again."), true);
        }
        asks
    }

    /// The folder a wallpaper is looked for in first: the skin's own (a copy of a skin that came with
    /// Glint goes in the skins folder).
    pub(super) fn picture_dir(&self, app: &AppState) -> PathBuf {
        app.skins.find(&app.settings.skin).and_then(|e| e.file.as_ref()).and_then(|f| f.parent()).map_or_else(skin::folder, Path::to_path_buf)
    }

    /// The pictures offered as wallpapers: the one in use first if it's from elsewhere, then the ones
    /// next to the skin.
    pub(super) fn offered(&self, app: &AppState) -> Vec<PathBuf> {
        let wall = &app.theme.wallpaper;
        let elsewhere = !wall.is_empty() && !self.nearby.iter().any(|p| pictures::same_path(p, wall));
        let mut out: Vec<PathBuf> = if elsewhere { vec![PathBuf::from(wall)] } else { Vec::new() };
        out.extend(self.nearby.iter().take(pictures::MOST - out.len()).cloned());
        out
    }

    // ------------------------------------------------------------ what is clicked

    /// Something was clicked, or Space / Enter was pressed on it.
    pub(super) fn activate(&mut self, hot: Hot, app: &mut AppState) -> Vec<Ask> {
        let (now, t) = (self.now(), app.theme.clone());
        match hot {
            Hot::Close => vec![Ask::Job(Job::Close)],
            Hot::Undo => self.undo_step(app, false),
            Hot::Redo => self.undo_step(app, true),
            Hot::View(edit) => {
                self.show_view(edit);
                Vec::new()
            }
            Hot::All(all) => {
                app.settings.skins_all = all;
                self.query.clear();
                self.start_page();
                Vec::new()
            }
            Hot::Search => {
                self.show_view(true);
                let query = self.query.clone();
                self.start_typing(Typing::Search, &query, app);
                Vec::new()
            }
            Hot::SearchClear => {
                self.query.clear();
                self.start_page();
                Vec::new()
            }
            Hot::Part(p) | Hot::Picture(p) => {
                app.settings.skins_all = true;
                self.part = p.min(PARTS.len() - 1);
                self.query.clear();
                self.start_page();
                Vec::new()
            }
            Hot::Colour(at, i) => {
                let Some((key, ..)) = values::colours_in(rows::get(at)).get(i) else { return Vec::new() };
                let open = self.picker.as_ref().is_some_and(|p| p.at == at && p.key == *key);
                self.picker = (!open).then(|| Picker::new(at, key, &self.shown(key)));
                self.lay_out_again();
                if !open {
                    // All of it in view.
                    self.layout(app);
                    let top = self.page.line(at).map_or(0.0, |l| l.rect.y);
                    if let Some(l) = &self.page.picker {
                        self.scroller.reveal(top, l.rect.bottom(), 8.0, now);
                    }
                }
                Vec::new()
            }
            Hot::Choice(at, n) => self.choose(at, n, app),
            Hot::Switch(at) if self.works(at, app) => {
                let key = rows::get(at).key;
                let on = values::word_of(key, &t) == "true";
                self.flips.start(key, !on, now, kit::SWITCH_TIME);
                let changes = values::word_changes(key, if on { "false" } else { "true" }, &t);
                self.change(app, &changes)
            }
            Hot::Drop(at) if self.works(at, app) => self.open_list(at, app),
            Hot::Auto(at) if values::auto(rows::get(at).key, &t) == Some(true) => self.slide_to(at, values::number_of(rows::get(at).key, &t), app),
            Hot::Auto(at) => self.reset(at, app),
            Hot::Number(at) if self.works(at, app) => {
                let key = rows::get(at).key;
                self.start_typing(Typing::Number(at), &values::label(key, values::number_of(key, &t)), app);
                Vec::new()
            }
            Hot::Text(at) if self.works(at, app) => {
                self.start_typing(Typing::Logo(at), &t.logo_text, app);
                Vec::new()
            }
            Hot::Thumb(_, 0) => self.set_picture(app, ""),
            Hot::Thumb(_, n) => {
                let Some(path) = self.offered(app).get(n - 1).cloned() else { return Vec::new() };
                if pictures::same_path(&path, &t.wallpaper) {
                    return Vec::new();
                }
                let name = pictures::written_picture(&path, Some(&self.picture_dir(app)), &skin::folder());
                self.set_picture(app, &name)
            }
            Hot::Browse(_) if self.can_change(app) => {
                self.dialog_for = Some(app.settings.skin.clone());
                vec![Ask::Job(Job::Picture(Some(self.picture_dir(app))))]
            }
            Hot::Grid(_, i) => self.place_to(values::grid_place(i), app),
            Hot::Fix(at, i) => {
                let Some((key, ..)) = values::colours_in(rows::get(at)).get(i) else { return Vec::new() };
                match values::readable(key, &self.colours) {
                    Some(c) => {
                        let changes = values::colour_changes(key, skin::hex_of(c), &t);
                        self.change(app, &changes)
                    }
                    None => Vec::new(),
                }
            }
            Hot::Pick(pick) => self.picked_colour(pick, app),
            Hot::Card(i) => self.cards.get(i).map(|c| c.id.clone()).map_or_else(Vec::new, |id| self.pick(app, &id)),
            Hot::CardEdit(i) => {
                let Some(id) = self.cards.get(i).map(|c| c.id.clone()) else { return Vec::new() };
                let asks = self.pick(app, &id);
                self.show_view(true);
                asks
            }
            Hot::CardMore(i) => self.card_menu(i, app),
            Hot::New => {
                // A new skin starts as Lilac, light or dark as Glint is now.
                let base = if app.dark { skin::DEFAULT } else { skin::DEFAULT_LIGHT };
                let Some(from) = app.skins.find(base).cloned() else { return Vec::new() };
                let name = app.skins.free_name("My skin");
                let id = app.skins.add(&name, &skin::copy_text(&from.text, &name, &from.name));
                let asks = self.after_new(app, &id);
                self.say(format!("Made {name} from {}.", from.name), false);
                self.show_view(true);
                asks
            }
            Hot::Import => vec![Ask::Job(Job::Import)],
            Hot::Folder => {
                // Made first if it isn't there yet, away from this thread (it may be on a slow drive).
                let (hwnd, serial, dir) = (self.hwnd.0 as isize, self.serial, skin::folder());
                shell::background("skins: open folder", move || {
                    let _ = std::fs::create_dir_all(&dir);
                    jobs::post(hwnd, serial, Bg::Open(dir));
                });
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// "Skins" or "Edit".
    pub(super) fn show_view(&mut self, edit: bool) {
        if self.edit == edit {
            return;
        }
        self.edit = edit;
        self.start_page();
        if edit {
            // (The cards' pictures needn't stay in memory.)
            self.small.retain(|s| s.1 != CARD_SIDE);
            self.cards.clear();
            self.cards_for = None;
        }
    }

    /// Another page: from its top.
    fn start_page(&mut self) {
        self.picker = None;
        self.scroller.jump_to(0.0);
        self.lay_out_again();
    }

    fn picked_colour(&mut self, pick: Pick, app: &mut AppState) -> Vec<Ask> {
        let Some(p) = self.picker.clone() else { return Vec::new() };
        let now = self.shown(p.key);
        match pick {
            Pick::Code => {
                let c = p.colour(&now);
                let text = if c.a <= 0.0 { "none".to_string() } else { skin::hex_of(c) };
                self.start_typing(Typing::Code, &text, app);
                Vec::new()
            }
            Pick::Used(i) => self.used.get(i).copied().map_or_else(Vec::new, |c| self.paint_it(c, app)),
            Pick::Stop(n) => {
                if let Some(p) = self.picker.as_mut() {
                    p.stop = n;
                    p.follow(&now);
                }
                self.invalidate();
                Vec::new()
            }
            Pick::Follow(i) => {
                let name = FOLLOW[i].0;
                if skin::value_in(&self.text, p.key).is_some_and(|v| v.trim().eq_ignore_ascii_case(name)) {
                    return Vec::new();
                }
                let changes = values::colour_changes(p.key, name.to_string(), &app.theme);
                self.change(app, &changes)
            }
            Pick::Shade | Pick::Hue | Pick::SeeThrough => Vec::new(),
        }
    }

    // ------------------------------------------------------------ lists and menus

    /// What row `at`'s closed drop-down says.
    pub(super) fn list_words(&self, at: At, app: &AppState) -> String {
        let (row, t) = (rows::get(at), &app.theme);
        match row.kind {
            Kind::Font if row.key == "title-font" && t.title_font.is_empty() => SAME_FONT.into(),
            Kind::Font => first_font(if row.key == "title-font" { &t.title_font } else { &t.font }).to_string(),
            Kind::Partner => partner_name(&app.skins, &app.settings.skin),
            _ => {
                let word = values::word_of(row.key, t);
                choices(row).iter().find(|c| c.0 == word).map_or(word, |c| c.1.to_string())
            }
        }
    }

    fn open_list(&mut self, at: At, app: &AppState) -> Vec<Ask> {
        let Some(under) = self.on_screen(Hot::Drop(at)) else { return Vec::new() };
        let (row, t) = (rows::get(at), &app.theme);
        let item = |n: usize, label: &str, on: bool| MenuItem::new(n as u32 + 1, label).checked(on);
        let items: Vec<MenuItem> = match row.kind {
            Kind::Font => {
                if self.fonts.is_empty() {
                    self.fonts = crate::render::system_fonts();
                }
                let title = row.key == "title-font";
                let now = first_font(if title { &t.title_font } else { &t.font });
                let same = title.then(|| item(0, SAME_FONT, t.title_font.is_empty()));
                same.into_iter().chain(self.fonts.iter().enumerate().map(|(n, (f, signs))| {
                    let it = item(n + usize::from(title), f, f.eq_ignore_ascii_case(now));
                    if *signs { it } else { it.font(f) }
                })).collect()
            }
            Kind::Partner => {
                let written = skin::value_in(&self.text, "twin").is_some_and(|v| !v.trim().is_empty());
                let now = app.skins.twin(&app.settings.skin, !t.dark);
                self.partners = partners(&app.skins, &app.settings.skin);
                let auto = item(0, AUTO_PARTNER, !written);
                std::iter::once(auto).chain(self.partners.iter().enumerate().map(|(n, p)| item(n + 1, &p.name, written && p.id == now))).collect()
            }
            _ => {
                let word = values::word_of(row.key, t);
                choices(row).iter().enumerate().map(|(n, c)| item(n, c.1, c.0 == word)).collect()
            }
        };
        self.menu_for = Some(MenuFor::Row(at));
        let list = DropList { items, under: RECT::default(), look: DropLook::of(t), menu: false, right: false, keyboard: false };
        let b = self.border();
        vec![Ask::Job(Job::Drop(list, Rect::new(under.x + b, under.y + b, under.w, under.h)))]
    }

    /// Item `n` of row `at`'s list was picked.
    fn from_list(&mut self, at: At, n: usize, app: &mut AppState) -> Vec<Ask> {
        let row = rows::get(at);
        let written = match row.kind {
            Kind::Font if row.key == "title-font" && n == 0 => None,
            Kind::Font => match self.fonts.get(if row.key == "title-font" { n - 1 } else { n }) {
                Some((f, _)) => Some(f.clone()),
                None => return Vec::new(),
            },
            Kind::Partner if n == 0 => None,
            Kind::Partner => match self.partners.get(n - 1) {
                Some(p) => Some(p.written.clone()),
                None => return Vec::new(),
            },
            _ => return self.choose(at, n, app),
        };
        let asks = match written {
            Some(v) => self.change(app, &[(row.key, v)]),
            None => self.change_text(app, |text| skin::without_value(text, row.key)),
        };
        self.layout_dirty = true;
        asks
    }

    fn card_menu(&mut self, i: usize, app: &AppState) -> Vec<Ask> {
        let (Some(card), Some(at)) = (self.cards.get(i), self.on_screen(Hot::CardMore(i))) else { return Vec::new() };
        let mut items = Vec::new();
        for (n, (act, label, own)) in MENU.iter().enumerate() {
            if *own && card.built_in {
                continue;
            }
            if *act == Act::Delete {
                items.push(MenuItem::separator());
            }
            items.push(MenuItem::new(n as u32 + 1, label));
        }
        self.menu_for = Some(MenuFor::Card(card.id.clone()));
        let b = self.border();
        let _ = app;
        vec![Ask::Job(Job::Menu(Menu { tag: 1, at: Point::new(at.right() + b, at.bottom() + 4.0 + b), items, right_aligned: true }))]
    }

    /// A card's menu (or F2 and Del on the card).
    pub(super) fn act(&mut self, act: Act, id: &str, app: &mut AppState) -> Vec<Ask> {
        let mut asks = self.end_typing(app, true);
        asks.extend(self.end_before(app));
        let Some(e) = app.skins.find(id).cloned() else { return asks };
        if e.built_in() && MENU.iter().any(|m| m.0 == act && m.2) {
            return asks;
        }
        match act {
            Act::Copy => {
                let name = app.skins.free_name(&format!("{} copy", e.name));
                let new = app.skins.add_copy_of(&e.id, &name, &skin::copy_text(&e.text, &name, &e.name));
                asks.extend(self.after_new(app, &new));
                self.say(format!("Made {name}, a copy of {}.", e.name), false);
            }
            Act::Rename => self.start_typing(Typing::Rename(e.id), &e.name, app),
            Act::Author => self.start_typing(Typing::Author(e.id), &author_of(&e.text), app),
            Act::Export => {
                self.dialog_for = Some(e.id.clone());
                // A skin with a wallpaper goes out as a zip with its picture.
                let ext = if skin::has_wallpaper(&e.text) { "zip" } else { skin::EXTENSION };
                asks.push(Ask::Job(Job::Export(format!("{}.{ext}", skin::file_stem(&e.name)))));
            }
            Act::Delete => {
                self.asking = Some((self.next_question, e.id));
                self.next_question += 1;
                self.invalidate();
            }
        }
        asks
    }

    /// A skin was just made: use it, and show its card.
    fn after_new(&mut self, app: &mut AppState, id: &str) -> Vec<Ask> {
        self.forget_steps(id);
        let asks = self.pick(app, id);
        self.show_card(app, id);
        asks
    }

    /// Scrolls to skin `id`'s card.
    fn show_card(&mut self, app: &AppState, id: &str) {
        if self.edit {
            return;
        }
        self.layout(app);
        let now = self.now();
        if let Some(i) = self.cards.iter().position(|c| c.id == id) {
            self.focus = Some(Hot::Card(i));
            if let Some(rect) = self.page.at(Hot::Card(i)).map(|s| s.rect) {
                self.scroller.reveal(rect.y, rect.bottom(), 10.0, now);
            }
        }
        self.invalidate();
    }

    /// The question about deleting was answered (or not yet).
    pub(super) fn answer(&mut self, a: Answer, app: &mut AppState) -> Vec<Ask> {
        match a {
            Answer::Nothing => return Vec::new(),
            Answer::Redraw => {}
            Answer::No => self.asking = None,
            Answer::Yes => {
                let Some((_, id)) = self.asking.take() else { return Vec::new() };
                let name = app.skins.find(&id).map(|e| e.name.clone()).unwrap_or_default();
                let dark = app.dark;
                self.save_due.retain(|d| *d != id);
                self.forget_steps(&id);
                let recycled = app.skins.delete(&id);
                // Glint goes back to Lilac (light or dark as it was).
                if app.settings.skin == id {
                    app.pick_skin(if dark { skin::DEFAULT } else { skin::DEFAULT_LIGHT });
                }
                self.say(if recycled { format!("Moved {name} to the Recycle Bin.") } else { format!("Deleted {name}.") }, false);
                // (The file worker's word on it comes next and takes over.)
                self.status_mine = false;
                self.focus = None;
                self.lay_out_again();
                return vec![Ask::RedrawMain];
            }
        }
        self.invalidate();
        Vec::new()
    }

    // ------------------------------------------------------------ typing

    /// Shows the text box with `text` in it, for `what`.
    fn start_typing(&mut self, what: Typing, text: &str, app: &AppState) {
        self.edit_box.set_hint(match what {
            Typing::Search => super::layout::SEARCH_HINT,
            Typing::Logo(_) => "GLINT",
            Typing::Author(_) => "Your name",
            _ => "",
        });
        self.typing_for = match &what {
            Typing::Rename(id) | Typing::Author(id) => {
                // (Its card, if it's out of sight.)
                self.show_card(app, id);
                app.skins.find(id).map(|e| (e.id.clone(), e.text.clone()))
            }
            _ => app.skins.find(&app.settings.skin).map(|e| (e.id.clone(), e.text.clone())),
        };
        self.typing = Some(what);
        self.edit_group = Some(self.new_group());
        self.box_at = None; // placed on the next frame
        self.box_fresh = true;
        self.edit_box.set_text(text);
        self.edit_box.select_all();
        self.edit_box.focus();
        self.invalidate();
    }

    pub(super) fn new_group(&mut self) -> u64 {
        self.next_group += 1;
        self.next_group - 1
    }

    /// The text box is done: `keep` what was typed (Enter, a click elsewhere) or put back what was
    /// there (Esc).
    pub(super) fn end_typing(&mut self, app: &mut AppState, keep: bool) -> Vec<Ask> {
        let Some(what) = self.typing.take() else { return Vec::new() };
        let typed = self.edit_box.text();
        if self.edit_box.has_focus() {
            self.edit_box.give_focus_back();
        }
        self.edit_box.hide();
        self.box_at = None;
        self.invalidate();
        let was = self.typing_for.take();
        let asks = self.typed(&what, &typed, keep, was, app);
        self.edit_group = None;
        asks
    }

    fn typed(&mut self, what: &Typing, typed: &str, keep: bool, was: Option<(String, String)>, app: &mut AppState) -> Vec<Ask> {
        match what {
            Typing::Search => {
                if !keep {
                    self.search(String::new());
                }
                Vec::new()
            }
            Typing::Rename(id) if keep => self.rename(id, typed.trim(), app),
            Typing::Author(id) if keep => self.made_by(id, typed, app),
            Typing::Rename(_) | Typing::Author(_) => Vec::new(),
            // Another skin in use now (Windows switched light or dark, its file changed): nothing that
            // was typed for the first one goes into it.
            _ if !self.still_for(app, was.as_ref()) => Vec::new(),
            _ if !keep => self.put_text_back(app, was.map(|w| w.1)),
            _ => self.type_in(what, typed, app),
        }
    }

    /// What was typed shows at once, as soon as it's whole: a number, a colour, the logo's words.
    fn type_in(&mut self, what: &Typing, typed: &str, app: &mut AppState) -> Vec<Ask> {
        match what {
            Typing::Number(at) => {
                let row = rows::get(*at);
                let Kind::Slider(_, _, step) = row.kind else { return Vec::new() };
                let now = values::number_of(row.key, &app.theme);
                match values::typed_number(row.key, typed, step) {
                    // (Left as it was, a number left to Glint stays so.)
                    Some(v) if (v - now).abs() >= 0.01 => self.slide_to(*at, v, app),
                    _ => Vec::new(),
                }
            }
            Typing::Logo(_) => {
                let word = skin::logo_word(typed);
                if word == app.theme.logo_text { Vec::new() } else { self.change(app, &[("logo-text", word)]) }
            }
            Typing::Code => {
                let Some(p) = self.picker.clone() else { return Vec::new() };
                let Some(value) = values::typed_value(p.key, typed) else { return Vec::new() };
                let now = self.shown(p.key);
                // (One colour of a gradient; anything else typed is the whole paint.)
                if let Some(c) = skin::parse_hex(&value).filter(|_| now.paint.gradient().is_some()) {
                    return self.paint_it(c, app);
                }
                let same = skin::parse_hex(&value).is_some_and(|c| skin::hex_of(c) == now.text) || value == now.text;
                if same {
                    return Vec::new();
                }
                let changes = values::colour_changes(p.key, value, &app.theme);
                self.change(app, &changes)
            }
            _ => Vec::new(),
        }
    }

    /// Whether the skin in use is still the one the box was opened for.
    fn still_for(&self, app: &AppState, was: Option<&(String, String)>) -> bool {
        was.is_some_and(|(id, _)| app.skins.find(&app.settings.skin).is_some_and(|e| e.id == *id))
    }

    pub(super) fn search(&mut self, typed: String) {
        if typed != self.query {
            self.query = typed;
            self.start_page();
        }
    }

    fn rename(&mut self, id: &str, name: &str, app: &mut AppState) -> Vec<Ask> {
        if name.is_empty() || app.skins.find(id).is_none_or(|e| e.name == name) {
            return Vec::new();
        }
        // (Its own name in other capitals, in any letters, is fine.)
        if !app.skins.may_rename(id, name) {
            self.say(format!("There\u{2019}s already a skin called \u{201c}{name}\u{201d}."), true);
            return Vec::new();
        }
        if let Some(new) = app.skins.rename(id, name) {
            self.save_due.retain(|d| d != id);
            if new != id {
                self.forget_steps(&new);
            }
            // The steps go with the skin, under its new name: undoing a change made before the rename
            // mustn't bring the old name back into the text (its file and id stay the new ones).
            for step in self.undo.iter_mut().chain(&mut self.redo).chain(&mut self.firsts).filter(|s| s.0 == id) {
                step.0.clone_from(&new);
                step.1 = skin::with_value(&step.1, "name", name);
            }
            // (The skin in use, renamed "X (Light)", turned light: "Light or dark" follows.)
            if app.settings.skin == id {
                app.pick_skin(&new);
            } else {
                app.apply_skin();
            }
            let end = if name.ends_with(['.', '!', '?']) { "" } else { "." };
            self.say(format!("Renamed to {name}{end}"), false);
            self.show_card(app, &new);
        }
        self.lay_out_again();
        vec![Ask::RedrawMain]
    }

    /// Who made skin `id`, as typed. (Not part of its look, so not an undo step.)
    fn made_by(&mut self, id: &str, typed: &str, app: &mut AppState) -> Vec<Ask> {
        let who: String = typed.trim().chars().take(MAX_AUTHOR).collect();
        let who = who.trim_end();
        let Some(text) = app.skins.find(id).map(|e| e.text.clone()).filter(|t| author_of(t) != who) else { return Vec::new() };
        let with = |t: &str| if who.is_empty() { skin::without_value(t, "author") } else { skin::with_value(t, "author", who) };
        app.skins.set_text(id, &with(&text));
        for step in self.undo.iter_mut().chain(&mut self.redo).chain(&mut self.firsts).filter(|s| s.0 == id) {
            step.1 = with(&step.1);
        }
        self.save_soon(id);
        self.lay_out_again();
        Vec::new()
    }

    /// The text box changed, or a key was pressed in it.
    pub(super) fn text_event(&mut self, ev: TextEvent, app: &mut AppState) -> Vec<Ask> {
        if ev.id != super::EDIT_BOX {
            return Vec::new();
        }
        match ev.kind {
            TextEventKind::Changed => {
                let typed = self.edit_box.text();
                match self.typing.clone() {
                    Some(Typing::Search) => {
                        self.search(typed);
                        Vec::new()
                    }
                    Some(what) if self.still_for(app, self.typing_for.as_ref()) => self.type_in(&what, &typed, app),
                    _ => Vec::new(),
                }
            }
            TextEventKind::Enter | TextEventKind::Escape => {
                self.cues = true;
                self.end_typing(app, ev.kind == TextEventKind::Enter)
            }
            TextEventKind::LostFocus => self.end_typing(app, true),
            TextEventKind::Tab | TextEventKind::Down => {
                let asks = self.end_typing(app, true);
                self.move_focus(if ev.kind == TextEventKind::Tab && super::input::shift_down() { -1 } else { 1 }, app);
                asks
            }
        }
    }

    // ------------------------------------------------------------ what comes back

    /// What a job brought back (a list's pick, a file).
    pub fn job_done(&mut self, done: JobDone, app: &mut AppState) -> Vec<Ask> {
        match done {
            JobDone::Nothing => Vec::new(),
            JobDone::Picked(id) => {
                let (Some(what), Some(n)) = (self.menu_for.take(), id.checked_sub(1).map(|n| n as usize)) else { return Vec::new() };
                match what {
                    MenuFor::Row(at) => self.from_list(at, n, app),
                    MenuFor::Card(id) => MENU.get(n).map_or_else(Vec::new, |m| self.act(m.0, &id, app)),
                }
            }
            JobDone::Import(path) => {
                let (hwnd, serial) = (self.hwnd.0 as isize, self.serial);
                // SAFETY: a plain query on our own window.
                let main = unsafe { GetWindow(self.hwnd, GW_OWNER) }.map_or(0, |h| h.0 as isize);
                shell::background("skins: import", move || {
                    // (Its pictures and its other half are copied into the skins folder here too.)
                    jobs::post(hwnd, serial, Bg::Imported(skin::prepare_import(&path, &skin::folder())));
                    // The window closed meanwhile: the main window adds the skin. (Closed after this
                    // look, it takes the result itself as it goes: window.rs.)
                    if !jobs::is_open(serial) && main != 0 {
                        // SAFETY: posting to a window by handle; if it's gone the message is dropped.
                        unsafe {
                            let _ = PostMessageW(Some(HWND(main as *mut _)), skin::WM_APP_SKINS, WPARAM(skin::EVENT_CHANGED), LPARAM(0));
                        }
                    }
                });
                Vec::new()
            }
            JobDone::Picture(path) => {
                // Another skin was picked while the dialog was open: the picture isn't put in it.
                if self.dialog_for.take().is_some_and(|id| !id.eq_ignore_ascii_case(&app.settings.skin)) {
                    return Vec::new();
                }
                let name = pictures::written_picture(&path, Some(&self.picture_dir(app)), &skin::folder());
                self.set_picture(app, &name)
            }
            JobDone::Export(path) => {
                // The skin the dialog was opened for, even if another was picked meanwhile.
                let id = self.dialog_for.take().unwrap_or_else(|| app.settings.skin.clone());
                self.say(format!("Exporting to {}\u{2026}", path.display()), false);
                app.skins.export(&id, path);
                Vec::new()
            }
        }
    }

    /// Takes in what background work found.
    pub(super) fn take_results(&mut self, app: &mut AppState) -> Vec<Ask> {
        // Imports an earlier window started and was closed before they finished: their skins are added
        // too (not picked).
        let (left, results) = jobs::take_results(self.serial);
        for import in left {
            match import {
                Ok(import) => {
                    let (_, said, problem) = app.skins.take_import(import);
                    self.say(said, problem);
                }
                Err(why) => self.say(why, true),
            }
        }
        let mut asks = Vec::new();
        for bg in results {
            match bg {
                Bg::Imported(Ok(import)) => {
                    let (id, said, problem) = app.skins.take_import(import);
                    asks.extend(self.after_new(app, &id));
                    self.say(said, problem);
                }
                Bg::Imported(Err(why)) => self.say(why, true),
                Bg::Nearby { dir, found } => {
                    if self.nearby_for.as_ref() == Some(&dir) && self.nearby != found {
                        self.nearby = found;
                        self.layout_dirty = true;
                    }
                }
                Bg::Read { path, side, small, too_big } => {
                    if too_big && pictures::same_path(Path::new(&path), &app.theme.wallpaper) {
                        let name = Path::new(&path).file_name().map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned());
                        self.say(format!("\u{201c}{name}\u{201d} is too big for a wallpaper (over 100 megapixels)."), true);
                    }
                    if let Some(s) = self.small.iter_mut().find(|s| s.0 == path && s.1 == side) {
                        s.2 = small;
                    }
                }
                Bg::Open(dir) => {
                    // The folder exists now: watch it (a skin copied in shows at once).
                    app.skins.watch_folder();
                    // In a new tab; this window stays open.
                    asks.push(Ask::Command(Command::NewTabAt(dir.display().to_string())));
                }
            }
        }
        self.invalidate();
        asks
    }

    /// The picture at `path` as read small: asked for the first time it's wanted.
    pub(super) fn small_at(&mut self, path: &str, side: u32) -> Option<&mut pictures::Small> {
        if path.is_empty() {
            return None;
        }
        if !self.small.iter().any(|s| s.0 == path && s.1 == side) {
            self.small.push((path.to_string(), side, None));
            let (hwnd, serial, path) = (self.hwnd.0 as isize, self.serial, path.to_string());
            shell::background("skins: a picture", move || {
                let (small, too_big) = pictures::read_small(&path, side);
                jobs::post(hwnd, serial, Bg::Read { path, side, small, too_big });
            });
        }
        let found = self.small.iter_mut().find(|s| s.0 == path && s.1 == side)?.2.as_mut()?;
        found.restore();
        Some(found)
    }

    /// Looks for the pictures next to the skin, in the background, when its folder changed (or the
    /// window came to the front: one may have been added).
    pub(super) fn look_nearby(&mut self, app: &AppState) {
        let dir = self.picture_dir(app);
        if self.nearby_for.as_ref() == Some(&dir) {
            return;
        }
        self.nearby_for = Some(dir.clone());
        let (hwnd, serial) = (self.hwnd.0 as isize, self.serial);
        shell::background("skins: pictures", move || {
            let found = pictures::nearby_pictures(&dir, pictures::MOST);
            jobs::post(hwnd, serial, Bg::Nearby { dir, found });
        });
    }

    /// The skins' cards, made again when a skin changed.
    pub(super) fn read_cards(&mut self, app: &AppState) {
        if self.cards_for == Some(app.skins.generation) {
            return;
        }
        self.cards_for = Some(app.skins.generation);
        self.cards = app
            .skins
            .entries()
            .iter()
            .map(|e| {
                let mut theme = app.skins.theme(&e.id, e.dark);
                theme.logo_style = theme.logo_own.unwrap_or(app.settings.logo);
                Card { id: e.id.clone(), name: app.skins.shown_name(e), built_in: e.built_in(), author: author_of(&e.text), theme }
            })
            .collect();
    }

    // ------------------------------------------------------------ dragging

    pub(super) fn start_dragging(&mut self, grab: Grab) {
        self.dragging = Some(super::Dragging::new(grab));
        let g = self.new_group();
        self.edit_group = Some(g);
        self.press_group = Some(g);
    }

    /// Let go: the changes while it was held are one undo step.
    pub(super) fn end_dragging(&mut self) {
        if self.dragging.take().is_some() {
            self.edit_group = None;
            // (What became hard to read is said now.)
            self.lay_out_again();
        }
    }

    /// Esc while something is dragged: the skin as it was before.
    pub(super) fn cancel_dragging(&mut self, app: &mut AppState) -> Vec<Ask> {
        let Some(d) = self.dragging.take() else { return Vec::new() };
        self.edit_group = None;
        self.pressed = None;
        self.invalidate();
        let Some(text) = d.put_back(&app.settings.skin).map(|(_, t)| t.to_string()) else { return Vec::new() };
        self.put_text_back(app, Some(text))
    }
}

/// The first of a list of fonts ("Inter, Segoe UI").
fn first_font(families: &str) -> &str {
    families.split(',').next().unwrap_or(families).trim().trim_matches('"')
}
