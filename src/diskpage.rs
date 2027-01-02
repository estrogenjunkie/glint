//! Disk space's page (Ctrl+Shift+U), drawn in the file list's place while a tab shows it. Four
//! small buttons beside SCAN AGAIN pick how it looks (Settings > Tools > Disk space view has the same
//! choice, and Glint keeps it, whatever the skin):
//! - Big ring (diskpage/ring.rs): rings round the drive, each a folder deeper;
//! - Tree and map (diskpage/tree.rs): the folders as a tree, the biggest files, and a map of it all;
//! - All drives (diskpage/drives.rs): every drive side by side with the big things on it;
//! - Changes: the folders that grew or shrank most since the last scan (a folder inside another
//!   one listed sits under it, pushed in).
//!
//! Everything in them opens its real folder in Glint and has a right-click menu
//! (diskpage/things.rs). The scan itself is diskspace.rs; the app keeps one per drive (app/disk.rs).

pub mod diskspace;

mod drives;
mod ring;
mod things;
mod tree;

use std::sync::atomic::Ordering;

use self::drives::{Drives, Wide};
use self::ring::{Place, Ring};
use self::things::{kind_color, percent, Is, Thing};
use self::tree::Tree;
use crate::app::disk::DiskLook;
use crate::app::AppState;
use diskspace::{Kind, Look};
use crate::folder;
use crate::kit::{self, Bar, Scroller};
use crate::menu::lucide;
use crate::render::{Align, Renderer, RingPiece, TextStyle};
use crate::settings::DiskView;
use crate::theme::{size, Color, Theme};
use crate::ui::{Command, Ctx, CursorKind, Effect, Menu, MouseButton, MouseEvent, Point, Rect};

const PAD: f32 = 20.0;
const TITLE_H: f32 = 34.0;
const SUB_H: f32 = 22.0;
const ROW_H: f32 = 44.0;
const BAR_H: f32 = 8.0;
const SIZE_W: f32 = 96.0;
const BUTTON_W: f32 = 112.0;
const BUTTON_H: f32 = 28.0;
/// One of the small view buttons.
const VIEW_W: f32 = 34.0;
/// The page's top line: its title and the buttons.
const TOP_H: f32 = 48.0;
/// One wheel notch scrolls this far.
const NOTCH: f32 = 72.0;
/// The card beside the ring; a page narrower than this has it under the ring.
const CARD_W: f32 = 276.0;
const RING_WIDE: f32 = 620.0;
/// The amber of a nearly full drive, and of what grew in Changes.
const GREW: Color = Color::hex(0xf0b44c);
const SHRANK: Color = Color::hex(0x5fb4f0);
/// How far a folder in Changes is pushed in under the folder it's in.
const INDENT: f32 = 22.0;
/// Deeper than this, folders aren't pushed in further (the name keeps its room).
const MAX_INDENT: usize = 4;
/// The right-click menu's number (`Menu::tag`), apart from the file list's own.
pub const MENU_DISK: u32 = 0x4453;

/// What is at a place on the page: numbers are places in the view's own lists, as last drawn.
#[derive(Clone, Debug, PartialEq)]
enum Spot {
    ScanAgain,
    View(DiskView),
    /// Big ring.
    Middle,
    Slice(usize),
    CardOpen,
    CardMore,
    /// Tree and map.
    Sort(tree::Column),
    Fold(usize),
    Row(usize),
    RowOpen(usize),
    Biggest(bool),
    Big(usize),
    BigOpen(usize),
    MapBox(usize),
    ZoomIn,
    ZoomOut,
    PickOpen,
    /// A type: in the bar and the line of types.
    Type(Kind),
    /// All drives.
    Wide(Wide),
    Head(usize),
    HeadOpen(usize),
    FreeBox(usize),
    Block(usize),
    /// A row of Changes: the folder (inside the drive) it opens.
    Change(String),
    /// A scroll bar.
    Bar(Which),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Shape {
    Box(Rect),
    Piece(Point, RingPiece),
    Circle(Point, f32),
}

impl Shape {
    fn contains(&self, p: Point) -> bool {
        match self {
            Shape::Box(r) => r.contains(p),
            Shape::Piece(c, piece) => piece.contains(*c, p),
            Shape::Circle(c, r) => (p.x - c.x).hypot(p.y - c.y) < *r,
        }
    }
}

/// The page's scrolling parts: the page itself (Changes, a narrow Big ring), and Tree and map's
/// two lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Which {
    Page,
    Tree,
    Big,
}

/// One row of Changes as drawn.
struct Row {
    name: String,
    sub: String,
    /// The bar's length, 0 to 1.
    part: f32,
    color: Color,
    size: String,
    rel: String,
    /// How many steps it's pushed in (a folder inside another one listed).
    indent: usize,
}

/// What the page remembers between frames.
#[derive(Default)]
pub struct DiskPage {
    /// The view last drawn.
    view: DiskView,
    /// Big ring: where it is.
    place: Place,
    ring: Ring,
    pick: Option<Thing>,
    tree: Tree,
    drives: Drives,
    page_scroll: Scroller,
    mouse: Option<Point>,
    /// What the mouse is on, and where it was when it came there (the box with its name shows there).
    hover: Option<Spot>,
    tip_at: Point,
    spots: Vec<(Spot, Shape)>,
    /// The scrolling parts drawn, and their areas.
    scrolls: Vec<(Which, Rect)>,
    /// A scroll bar's thumb being dragged, and where on it.
    drag: Option<(Which, f32)>,
    area: Rect,
    now: f64,
    menu_for: Option<Thing>,
    /// The folder or drive the ring shows (None: every drive).
    here: Option<Thing>,
    /// The drive Tree and map shows.
    tree_drive: String,
    /// What's used on each drive, and by each type on this one (for the box beside the mouse).
    used: Vec<(String, u64)>,
    type_sizes: Vec<(Kind, u64)>,
}

/// A drive as a view asks for it.
struct Shown<'a> {
    root: String,
    name: String,
    total: u64,
    free: u64,
    look: Option<&'a Look>,
}

impl DiskPage {
    fn spot_at(&self, p: Point) -> Option<&Spot> {
        if !self.area.contains(p) {
            return None;
        }
        // (What was drawn last lies on top.)
        self.spots.iter().rev().find(|(_, s)| s.contains(p)).map(|(s, _)| s)
    }

    fn on(&self, spot: &Spot) -> bool {
        self.hover.as_ref() == Some(spot)
    }

    fn scroller(&mut self, which: Which) -> &mut Scroller {
        match which {
            Which::Page => &mut self.page_scroll,
            Which::Tree => &mut self.tree.tree_scroll,
            Which::Big => &mut self.tree.big_scroll,
        }
    }

    pub fn cursor(&self, p: Point) -> CursorKind {
        match self.spot_at(p) {
            None | Some(Spot::Bar(_) | Spot::FreeBox(_) | Spot::Row(_) | Spot::Big(_) | Spot::MapBox(_)) => CursorKind::Arrow,
            // Every drive is on show: the middle leads nowhere.
            Some(Spot::Middle) if self.place.top => CursorKind::Arrow,
            Some(Spot::Slice(i)) if self.ring.slices.get(*i).is_none_or(|s| s.free) => CursorKind::Arrow,
            Some(_) => CursorKind::Hand,
        }
    }

    pub fn mouse_move(&mut self, e: &MouseEvent, bar: Bar) -> Effect {
        self.mouse = Some(e.pos);
        if let Some((which, grab)) = self.drag {
            if let Some(area) = self.scrolls.iter().find(|s| s.0 == which).map(|s| s.1) {
                let track = bar.track(area);
                let s = self.scroller(which);
                if let Some(thumb) = s.thumb(track) {
                    let to = s.offset_for_thumb(track, thumb.h, e.pos.y - grab);
                    s.jump_to(to);
                }
            }
            return Effect::Redraw;
        }
        let now = self.spot_at(e.pos).cloned();
        if now == self.hover {
            return Effect::None;
        }
        self.hover = now;
        self.tip_at = e.pos;
        Effect::Redraw
    }

    pub fn mouse_leave(&mut self) -> Effect {
        self.mouse = None;
        if self.hover.take().is_some() { Effect::Redraw } else { Effect::None }
    }

    pub fn mouse_up(&mut self) -> Effect {
        if self.drag.take().is_some() { Effect::Redraw } else { Effect::None }
    }

    pub fn wheel(&mut self, e: &MouseEvent) -> Effect {
        let Some(which) = self.scrolls.iter().rev().find(|s| s.1.contains(e.pos)).map(|s| s.0) else { return Effect::None };
        let now = self.now;
        if !self.scroller(which).scroll_by(-e.wheel * NOTCH, now) {
            return Effect::None;
        }
        // (What's under the mouse changes: its box goes.)
        self.hover = None;
        Effect::Animate
    }

    /// Before each frame: scrolling and the ring's slices move on, and drives that show and weren't
    /// scanned yet are. Whether anything still moves.
    pub fn tick(&mut self, now: f64, app: &mut AppState) -> bool {
        self.now = now;
        let view = app.settings.disk_view;
        if view == DiskView::Drives || (view == DiskView::Ring && self.place.top) {
            app.look_at_all_disks(false);
        }
        let mut moving = self.ring.tick(now);
        for which in [Which::Page, Which::Tree, Which::Big] {
            moving |= self.scroller(which).tick(now);
        }
        moving
    }

    /// The thing at `spot` (what a click, double-click or right-click there is about).
    fn thing_at(&self, spot: &Spot) -> Option<Thing> {
        match spot {
            Spot::Slice(i) => self.ring.slices.get(*i).filter(|s| !s.free).map(|s| s.thing.clone()),
            Spot::CardOpen | Spot::CardMore => self.card_thing(),
            Spot::Row(i) | Spot::RowOpen(i) | Spot::Fold(i) => self.tree.rows.get(*i).map(|r| r.thing.clone()),
            Spot::Big(i) | Spot::BigOpen(i) => self.tree.big().get(*i).cloned(),
            Spot::MapBox(i) => self.tree.boxes.get(*i).map(|b| b.thing.clone()),
            Spot::PickOpen => self.tree.pick.clone(),
            Spot::Head(i) | Spot::HeadOpen(i) | Spot::FreeBox(i) => self.drives.columns.get(*i).map(|c| c.thing.clone()),
            Spot::Block(i) => self.drives.blocks.get(*i).map(|b| b.thing.clone()),
            _ => None,
        }
    }

    /// What the card beside the ring is about: the pick, or where the ring is (None: every drive).
    fn card_thing(&self) -> Option<Thing> {
        self.pick.clone().or_else(|| self.here.clone())
    }

    /// The ring goes to `drive`, `rel` inside it. Another drive's page is another page of the tab.
    fn go(&mut self, drive: &str, rel: &str, tab_drive: &str) -> Effect {
        self.place = Place { top: false, drive: drive.into(), rel: rel.into() };
        self.pick = None;
        self.hover = None;
        if drive != tab_drive {
            return Effect::Command(Command::DiskSpace(Some(drive.into())));
        }
        Effect::Animate
    }

    /// The ring goes up: to the folder it's in, from a drive to every drive.
    fn go_up(&mut self) -> bool {
        if self.place.top {
            return false;
        }
        if self.place.rel.is_empty() {
            self.place.top = true;
        } else {
            self.place.rel = tree::above(&self.place.rel);
        }
        self.pick = None;
        self.hover = None;
        true
    }

    pub fn mouse_down(&mut self, ctx: &Ctx, e: &MouseEvent, app: &mut AppState) -> Effect {
        self.now = ctx.now;
        let Some(drive) = diskspace::drive_of_location(&app.tab().path) else { return Effect::None };
        let Some(spot) = self.spot_at(e.pos).cloned() else {
            // Beside everything: the ring's pick goes (its card shows the folder again).
            let had = e.button == MouseButton::Left && self.view == DiskView::Ring && self.pick.take().is_some();
            return if had { Effect::Redraw } else { Effect::None };
        };
        if e.button == MouseButton::Middle {
            // As in the file list and the sidebar: a folder opens in a tab of its own, behind.
            return match self.thing_at(&spot) {
                Some(t) => Effect::Command(Command::NewTabBehind(t.folder())),
                None => Effect::None,
            };
        }
        if e.button == MouseButton::Right {
            return self.menu(&spot, e.pos);
        }
        match spot {
            Spot::ScanAgain => {
                self.hover = None;
                let all = self.view == DiskView::Drives || (self.view == DiskView::Ring && self.place.top);
                Effect::Command(if all { Command::DisksLookAgain } else { Command::DiskLookAgain(drive) })
            }
            Spot::View(v) => {
                app.settings.disk_view = v;
                self.page_scroll.jump_to(0.0);
                Effect::Redraw
            }
            Spot::Middle => {
                if self.go_up() { Effect::Animate } else { Effect::None }
            }
            Spot::Slice(_) if self.ring.moving() => Effect::None,
            Spot::Slice(i) => {
                let Some(s) = self.ring.slices.get(i) else { return Effect::None };
                if s.free {
                    self.pick = None;
                    return Effect::Redraw;
                }
                let t = s.thing.clone();
                if matches!(t.is, Is::Drive | Is::Folder) {
                    return self.go(&t.drive, &t.rel, &drive);
                }
                self.pick = Some(t);
                Effect::Redraw
            }
            Spot::CardMore => {
                let Some(t) = self.card_thing() else { return Effect::None };
                self.show_menu(t, e.pos, false)
            }
            Spot::CardOpen | Spot::RowOpen(_) | Spot::BigOpen(_) | Spot::PickOpen | Spot::HeadOpen(_) | Spot::Block(_) => match self.thing_at(&spot) {
                Some(t) => Effect::Command(t.open()),
                None => Effect::None,
            },
            Spot::Sort(c) => {
                self.tree.sort_by(c);
                Effect::Redraw
            }
            Spot::Fold(i) => {
                self.tree.toggle(i);
                Effect::Redraw
            }
            Spot::Row(_) | Spot::Big(_) | Spot::MapBox(_) => {
                if let Some(t) = self.thing_at(&spot) {
                    self.tree.choose(t);
                }
                Effect::Animate
            }
            Spot::Biggest(folders) => {
                self.tree.folders = folders;
                self.tree.big_scroll.jump_to(0.0);
                Effect::Redraw
            }
            Spot::ZoomIn => {
                if let Some(rel) = self.tree.zoom_to() {
                    self.tree.zoom(rel);
                }
                Effect::Redraw
            }
            Spot::ZoomOut => {
                let up = tree::above(&self.tree.at);
                self.tree.zoom(up);
                Effect::Redraw
            }
            Spot::Type(k) => {
                let lit = if self.view == DiskView::Tree { &mut self.tree.lit } else { &mut self.drives.lit };
                *lit = if *lit == Some(k) { None } else { Some(k) };
                Effect::Redraw
            }
            Spot::Wide(w) => {
                self.drives.wide = w;
                Effect::Redraw
            }
            Spot::Head(i) => {
                let Some(root) = self.drives.columns.get(i).map(|c| c.thing.drive.clone()) else { return Effect::None };
                self.drives.wide = if self.drives.wide == Wide::One(root.clone()) { Wide::Equal } else { Wide::One(root) };
                Effect::Redraw
            }
            Spot::FreeBox(_) => Effect::None,
            Spot::Change(rel) => Effect::Command(Command::Navigate(if rel.is_empty() { drive } else { folder::join(&drive, &rel) })),
            Spot::Bar(which) => {
                let Some(area) = self.scrolls.iter().find(|s| s.0 == which).map(|s| s.1) else { return Effect::None };
                let track = Bar::of(&app.theme).track(area);
                let now = self.now;
                let s = self.scroller(which);
                let Some(thumb) = s.thumb(track) else { return Effect::None };
                if e.pos.y >= thumb.y && e.pos.y < thumb.bottom() {
                    let grab = e.pos.y - thumb.y;
                    self.drag = Some((which, grab));
                    return Effect::Redraw;
                }
                let by = if e.pos.y < thumb.y { -s.page() } else { s.page() };
                s.scroll_by(by, now);
                Effect::Animate
            }
        }
    }

    /// A double-click opens what's picked in Tree and map; anywhere else it's another click.
    pub fn double_click(&mut self, ctx: &Ctx, e: &MouseEvent, app: &mut AppState) -> Effect {
        if e.button == MouseButton::Left {
            // (The first click may have moved the lists: what it picked is what opens.)
            if let Some(Spot::Row(_) | Spot::Big(_) | Spot::MapBox(_)) = self.spot_at(e.pos) {
                return self.tree.pick.as_ref().map_or(Effect::None, |t| Effect::Command(t.open()));
            }
        }
        self.mouse_down(ctx, e, app)
    }

    fn menu(&mut self, spot: &Spot, at: Point) -> Effect {
        if matches!(spot, Spot::Slice(i) if self.ring.moving() || self.ring.slices.get(*i).is_none_or(|s| s.free)) {
            return Effect::None;
        }
        let thing = if *spot == Spot::Middle { self.here.clone() } else { self.thing_at(spot) };
        let Some(t) = thing else { return Effect::None };
        let in_tree = matches!(spot, Spot::Row(_) | Spot::Fold(_) | Spot::RowOpen(_) | Spot::Big(_) | Spot::BigOpen(_) | Spot::MapBox(_));
        if in_tree {
            self.tree.choose(t.clone());
        }
        let zoom = in_tree && t.is == Is::Folder && t.items > 0 && !t.rel.eq_ignore_ascii_case(&self.tree.at);
        self.show_menu(t, at, zoom)
    }

    fn show_menu(&mut self, t: Thing, at: Point, zoom: bool) -> Effect {
        let items = t.menu(zoom);
        self.menu_for = Some(t);
        self.hover = None;
        Effect::Menu(Menu { tag: MENU_DISK, at, items, right_aligned: false })
    }

    pub fn menu_pick(&mut self, ctx: &Ctx, item: u32, app: &mut AppState) -> Effect {
        let Some(t) = self.menu_for.take() else { return Effect::None };
        match item {
            // A file opens in its own app, as in the file list; a .zip or .7z opens like a folder.
            things::PICK_OPEN if t.is == Is::File => {
                let path = t.path();
                if crate::archive::is_archive_name(&t.name) {
                    return Effect::Command(Command::Navigate(path));
                }
                crate::shell::open(&path);
                Effect::None
            }
            things::PICK_OPEN => Effect::Command(t.open()),
            things::PICK_NEW_TAB => Effect::Command(Command::NewTabAt(t.folder())),
            things::PICK_ZOOM => {
                self.tree.zoom(t.rel);
                Effect::Redraw
            }
            things::PICK_SHOW => Effect::Command(Command::ShowItem(t.path())),
            things::PICK_COPY_PATH => {
                app.say(if crate::shell::copy_text(ctx.hwnd, &t.path()) { "Path copied." } else { "Failed to copy. Try again in a moment." });
                Effect::Redraw
            }
            things::PICK_DELETE if t.can_delete() => Effect::Command(Command::DeleteItems(vec![t.path()])),
            things::PICK_PROPERTIES => {
                if !crate::menu::shellmenu::properties(ctx.hwnd, vec![t.path()]) {
                    app.say("Failed to show the properties. Try again.");
                }
                Effect::Redraw
            }
            _ => Effect::None,
        }
    }

    /// Big ring: Backspace or Left goes up, Escape back to the drive, Enter opens what the card
    /// shows. Tree and map: the arrows walk the tree, Enter opens the pick, Backspace zooms out.
    pub fn key(&mut self, vk: u16, now: f64) -> Effect {
        use windows::Win32::UI::Input::KeyboardAndMouse::{VK_BACK, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_UP};
        self.now = now;
        let is = |k: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY| vk == k.0;
        let used = |yes: bool| if yes { Effect::Animate } else { Effect::None };
        match self.view {
            DiskView::Ring if is(VK_BACK) || is(VK_LEFT) => used(self.go_up()),
            DiskView::Ring if is(VK_ESCAPE) => {
                if self.pick.take().is_some() {
                    return Effect::Redraw;
                }
                let away = self.place.top || !self.place.rel.is_empty();
                (self.place.top, self.place.rel) = (false, String::new());
                used(away)
            }
            DiskView::Ring if is(VK_RETURN) => self.card_thing().map_or(Effect::None, |t| Effect::Command(t.open())),
            DiskView::Tree if is(VK_UP) => used(self.tree.step(-1)),
            DiskView::Tree if is(VK_DOWN) => used(self.tree.step(1)),
            DiskView::Tree if is(VK_RIGHT) => used(self.tree.sideways(true)),
            DiskView::Tree if is(VK_LEFT) => used(self.tree.sideways(false)),
            DiskView::Tree if is(VK_RETURN) => self.tree.pick.as_ref().map_or(Effect::None, |t| Effect::Command(t.open())),
            DiskView::Tree if is(VK_BACK) && !self.tree.at.is_empty() => {
                let up = tree::above(&self.tree.at);
                self.tree.zoom(up);
                Effect::Redraw
            }
            DiskView::Drives if is(VK_ESCAPE) || is(VK_BACK) => {
                let was = self.drives.lit.take().is_some() || self.drives.wide != Wide::Equal;
                self.drives.wide = Wide::Equal;
                if was { Effect::Redraw } else { Effect::None }
            }
            _ => Effect::None,
        }
    }

    // ------------------------------------------------------------ drawing

    pub fn paint(&mut self, r: &mut Renderer, theme: &Theme, app: &AppState, area: Rect) {
        self.area = area;
        self.spots.clear();
        self.scrolls.clear();
        let Some(drive) = diskspace::drive_of_location(&app.tab().path) else { return };
        let view = app.settings.disk_view;
        if view != self.view {
            // (Also when it was picked in Settings.)
            self.view = view;
            self.hover = None;
        }
        if self.place.drive != drive {
            self.place = Place { top: self.place.top && self.place.drive.is_empty(), drive: drive.clone(), rel: String::new() };
            self.pick = None;
        }
        if self.tree_drive != drive {
            self.tree_drive = drive.clone();
            self.tree.reset();
        }
        self.used = app.disks.looks.iter().filter_map(|(d, _)| app.disks.done(d).map(|l| (d.clone(), l.tree.size))).collect();
        self.type_sizes = app.disks.done(&drive).map(|l| l.kinds_by_size()).unwrap_or_default();
        match view {
            DiskView::Ring => self.paint_ring(r, theme, app, area, &drive),
            DiskView::Tree => self.paint_tree(r, theme, app, area, &drive),
            DiskView::Drives => self.paint_drives(r, theme, app, area, &drive),
            DiskView::Changes => self.paint_changes(r, theme, app, area, &drive),
        }
        self.paint_tip(r, theme);
    }

    /// The page's title line: the view buttons and SCAN AGAIN (none while `scanning`) at its right
    /// end. Where they start.
    fn buttons(&mut self, r: &mut Renderer, theme: &Theme, area: Rect, scanning: bool) -> f32 {
        let y = r.snap(area.y + 11.0);
        let mut x = r.snap(area.right() - PAD);
        // (Its place stays free while scanning, so the view buttons don't jump.)
        x -= BUTTON_W;
        if !scanning {
            let b = Rect::new(x, y, BUTTON_W, BUTTON_H);
            kit::button(r, theme, b, "SCAN AGAIN", kit::Look { hover: self.on(&Spot::ScanAgain), enabled: true, ..kit::Look::default() });
            self.spots.push((Spot::ScanAgain, Shape::Box(b)));
        }
        x -= 10.0 + VIEW_W * DiskView::ALL.len() as f32;
        let radius = theme.radius.min(6.0);
        let left = x;
        for v in DiskView::ALL {
            let b = Rect::new(x, y, VIEW_W, BUTTON_H);
            let (now, hover) = (v == self.view, self.on(&Spot::View(v)));
            if now {
                r.fill_round_rect(b, radius, theme.accent_tint);
            } else if hover {
                r.fill_paint(b, radius, &theme.hover_paint);
            }
            let icon = match v {
                DiskView::Ring => lucide::RING,
                DiskView::Tree => lucide::MAP,
                DiskView::Drives => lucide::COLUMNS_3,
                DiskView::Changes => lucide::TRENDING_UP,
            };
            let color = if now { theme.selection_text } else if hover { theme.text } else { theme.muted };
            lucide::draw_at(r, icon, Point::new(b.x + b.w / 2.0, b.y + b.h / 2.0), 15.0, color);
            self.spots.push((Spot::View(v), Shape::Box(b)));
            x += VIEW_W;
        }
        left
    }

    fn title(&self, r: &mut Renderer, theme: &Theme, area: Rect, words: &str, right: f32) -> f32 {
        let style = TextStyle::new(theme.text_strong).size(size::FONT + 7.0).semibold();
        let w = (right - area.x - PAD - 12.0).max(0.0);
        r.text(words, Rect::new(area.x + PAD, area.y + 8.0, w, TITLE_H), &style);
        r.measure(words, &style).min(w)
    }

    /// The page while its drive is scanned, or couldn't be: false when there's a look to show.
    fn waiting(&mut self, r: &mut Renderer, theme: &Theme, app: &AppState, area: Rect, drive: &str) -> bool {
        let look = app.disks.looks.get(drive);
        let scanning = match look {
            Some(DiskLook::Done { .. }) => return false,
            Some(DiskLook::Failed) => false,
            _ => true,
        };
        let left = self.buttons(r, theme, area, scanning);
        self.title(r, theme, area, &app.display_name(drive), left);
        let box_ = Rect::new(area.x + PAD, area.y + TOP_H, (area.w - 2.0 * PAD).max(80.0), 100.0);
        progress(r, theme, look, box_, true);
        true
    }

    /// The drives to show side by side, with `drive` among them.
    fn shown<'a>(&self, app: &'a AppState, drive: &str) -> Vec<Shown<'a>> {
        let mut out: Vec<Shown> = app
            .disk_drives()
            .into_iter()
            .map(|d| {
                let look = app.disks.done(&d.root).map(|l| l.as_ref());
                // (The scan's own numbers, so the shares and the free space add up.)
                let (total, free) = look.map_or((d.total, d.free), |l| (l.total, l.free));
                Shown { root: d.root.clone(), name: d.name.clone(), total, free, look }
            })
            .collect();
        if !out.iter().any(|d| d.root == drive) {
            if let Some(look) = app.disks.done(drive) {
                out.push(Shown { root: drive.into(), name: app.display_name(drive), total: look.total, free: look.free, look: Some(look) });
                out.sort_by(|a, b| a.root.cmp(&b.root));
            }
        }
        out
    }

    fn paint_ring(&mut self, r: &mut Renderer, theme: &Theme, app: &AppState, area: Rect, drive: &str) {
        if !self.place.top && self.waiting(r, theme, app, area, drive) {
            return;
        }
        let shown = self.shown(app, drive);
        let look = app.disks.done(drive);
        if !self.place.top {
            // A folder that isn't there any more (a new scan, deleted): the one it was in.
            while !self.place.rel.is_empty() && look.is_none_or(|l| l.tree.find(&self.place.rel).is_none_or(|n| n.what != diskspace::What::Folder)) {
                self.place.rel = tree::above(&self.place.rel);
            }
        }
        self.here = if self.place.top { None } else { look.and_then(|l| l.tree.find(&self.place.rel).map(|n| (l, n))).map(|(l, n)| {
            let mut t = Thing::of_node(drive, self.place.rel.clone(), n);
            if t.is == Is::Drive {
                (t.name, t.size) = (app.display_name(drive), l.used());
            }
            t
        }) };
        if let Some(p) = self.pick.take() {
            self.pick = app.disks.done(&p.drive).and_then(|l| tree::refresh(l, p.clone())).filter(|t| t.same(&p));
        }
        let wide = area.w >= RING_WIDE;
        let ring_area = if wide {
            Rect::new(area.x + 14.0, area.y + 10.0, area.w - CARD_W - PAD - 34.0, area.h - 20.0)
        } else {
            // (As big as leaves room for the card; a low window scrolls.)
            let side = (area.w - 28.0).min(440.0).min((area.h - TOP_H - 254.0).max(280.0)).max(120.0);
            let y = area.y + TOP_H - self.page_scroll.offset;
            Rect::new(area.x + (area.w - side) / 2.0, y, side, side)
        };
        let (center, radius) = ring::fit(ring_area);
        let key = ring::Key {
            place: self.place.clone(),
            drives: shown.iter().map(|d| (d.root.clone(), d.look.map_or(0, |l| l as *const Look as usize), d.free)).collect(),
            center: (center.x, center.y),
            radius,
            font: r.font_generation(),
        };
        let drives: Vec<ring::DriveIn> = shown.iter().map(|d| ring::DriveIn { root: &d.root, name: &d.name, total: d.total, free: d.free, look: d.look }).collect();
        self.ring.lay_out(r, key, &drives, kit::animations_on().then_some(self.now));
        let hovered = match &self.hover {
            Some(Spot::Slice(i)) => Some(*i),
            _ => None,
        };
        if !wide {
            // (The ring and the card scroll under the buttons: the page behind may have waves on it.)
            r.push_clip(Rect::new(area.x, area.y + TOP_H - 4.0, area.w, (area.h - TOP_H + 4.0).max(0.0)));
        }
        self.ring.paint(r, theme, self.now, hovered, self.pick.as_ref());
        for (i, s) in self.ring.slices.iter().enumerate() {
            self.spots.push((Spot::Slice(i), Shape::Piece(center, s.piece)));
        }
        self.paint_middle(r, theme, &shown);
        // The card: beside the ring in the middle, or under it.
        if wide {
            let card = Rect::new(area.right() - PAD - CARD_W, area.y + TOP_H, CARD_W, (area.h - TOP_H - 12.0).max(0.0));
            let h = self.paint_card(r, theme, &shown, card, false);
            let y = card.y + ((area.h - 2.0 * TOP_H - h) / 2.0).max(6.0);
            self.paint_card(r, theme, &shown, Rect::new(card.x, r.snap(y), card.w, h), true);
        } else {
            let y = ring_area.bottom() + 18.0;
            let card = Rect::new(area.x + PAD, y, (area.w - 2.0 * PAD).max(80.0), 0.0);
            let h = self.paint_card(r, theme, &shown, card, true);
            self.scroll_page(r, theme, area, y + h + 16.0 + self.page_scroll.offset - area.y);
            r.pop_clip();
        }
        let scanning = if self.place.top { shown.iter().any(|d| d.look.is_none() && !matches!(app.disks.looks.get(&d.root), Some(DiskLook::Failed))) } else { false };
        self.buttons(r, theme, area, scanning);
        if scanning && wide {
            r.text("Scanning\u{2026}", Rect::new(area.right() - PAD - BUTTON_W, area.y + 11.0, BUTTON_W, BUTTON_H), &TextStyle::new(theme.muted).align(Align::Center));
        }
    }

    /// The ring's middle: where you are, and the way up.
    fn paint_middle(&mut self, r: &mut Renderer, theme: &Theme, shown: &[Shown]) {
        let (c, radius) = (self.ring.center, (self.ring.hole - 6.0).max(10.0));
        let hover = self.on(&Spot::Middle) && !self.place.top;
        r.fill_ellipse(c, radius, radius, if hover { theme.chip_hover } else { theme.chip });
        self.spots.push((Spot::Middle, Shape::Circle(c, radius)));
        let (name, sub) = match &self.here {
            Some(t) if t.is == Is::Drive => (t.name.clone(), format!("{} used", folder::format_size(t.size))),
            Some(t) => (t.name.clone(), folder::format_size(t.size)),
            None => ("This PC".to_string(), format!("{} used", folder::format_size(shown.iter().map(|d| d.total.saturating_sub(d.free)).sum()))),
        };
        if radius < 34.0 {
            return lucide::draw_at(r, if self.place.top { lucide::MONITOR } else { lucide::ARROW_UP }, c, radius.min(20.0), theme.accent);
        }
        let style = TextStyle::new(theme.text_strong).size(14.0).semibold().align(Align::Center);
        let w = radius * 1.72;
        let lines = drives::wrap(&name, w, 2, |t| r.measure(t, &style)).unwrap_or_else(|| vec![r.middle_of(&name, w, &style)]);
        let mut y = c.y - (20.0 + 4.0 + lines.len() as f32 * 18.0 + 17.0) / 2.0;
        lucide::draw_at(r, if self.place.top { lucide::MONITOR } else { lucide::ARROW_UP }, Point::new(c.x, y + 9.0), 19.0, theme.accent);
        y += 23.0;
        for l in &lines {
            r.text(l, Rect::new(c.x - radius, y, 2.0 * radius, 18.0), &style);
            y += 18.0;
        }
        r.text(&sub, Rect::new(c.x - radius, y, 2.0 * radius, 17.0), &TextStyle::new(theme.muted).align(Align::Center));
    }

    /// The card with what's picked (or where the ring is): its name, its size, its part of the
    /// drive, and the button that opens it. How tall it is (nothing is drawn without `draw`).
    fn paint_card(&mut self, r: &mut Renderer, theme: &Theme, shown: &[Shown], at: Rect, draw: bool) -> f32 {
        let t = self.card_thing();
        let of = |f: fn(&Shown) -> u64| -> u64 { shown.iter().filter(|d| t.as_ref().is_none_or(|t| t.drive == d.root)).map(f).sum() };
        let (total, free) = (of(|d| d.total), of(|d| d.free));
        let used = total.saturating_sub(free);
        let (name, sub, size) = match &t {
            None => ("This PC".to_string(), if shown.len() == 1 { "1 drive".into() } else { format!("{} drives", shown.len()) }, used),
            Some(t) => {
                let changed = things::day(t.date);
                let sub = match t.is {
                    Is::Drive => format!("{} drive", folder::format_size(total)),
                    Is::File if !changed.is_empty() => format!("Changed {changed}"),
                    Is::File => "File".into(),
                    Is::Folder if t.items == 0 => "Folder".into(),
                    Is::Folder => format!("Folder \u{b7} {} big item{}", t.items, if t.items == 1 { "" } else { "s" }),
                    Is::Small => "Too small to show one by one".into(),
                    Is::Bin => "Deleted files".into(),
                    Is::System => "Windows keeps these".into(),
                };
                (t.name.clone(), sub, t.size)
            }
        };
        let whole = t.as_ref().is_none_or(|t| t.is == Is::Drive);
        let style = TextStyle::new(theme.text_strong).size(19.0).semibold();
        let lines = kit::wrap(r, &name, &style, at.w);
        let mut y = at.y;
        for l in lines.iter().take(3) {
            if draw {
                r.text(l, Rect::new(at.x, y, at.w, 25.0), &style);
            }
            y += 25.0;
        }
        if draw {
            r.text(&sub, Rect::new(at.x, y, at.w, 18.0), &TextStyle::new(theme.muted));
            r.text(&folder::format_size(size), Rect::new(at.x, y + 22.0, at.w, 46.0), &TextStyle::new(theme.text_strong).size(33.0));
        }
        y += 22.0 + 46.0 + 8.0;
        let color = self.pick.as_ref().and_then(|p| self.ring.slices.iter().find(|s| !s.free && s.thing.same(p))).map_or(theme.accent, |s| s.color);
        let parts = [
            (if whole { "Used".to_string() } else { name }, size, Some(color)),
            ("Everything else".into(), used.saturating_sub(size), Some(theme.muted.with_alpha(0.55))),
            ("Free".into(), free, None),
        ];
        let parts: Vec<_> = parts.into_iter().filter(|p| p.1 > total / 2000).collect();
        // The bar.
        let sum: u64 = parts.iter().map(|p| p.1).sum::<u64>().max(1);
        let room = at.w - 2.0 * (parts.len().max(1) as f32 - 1.0);
        let mut x = at.x;
        for (_, bytes, color) in &parts {
            let w = (room * (*bytes as f64 / sum as f64) as f32).max(3.0);
            let b = Rect::new(x, y, w.min(at.right() - x), 10.0);
            if draw {
                match color {
                    Some(c) => r.fill_round_rect(b, 3.0, *c),
                    None => r.dash_round_rect(b.inset(0.5, 0.5), 3.0, 1.0, theme.muted),
                }
            }
            x += w + 2.0;
        }
        y += 19.0;
        for (label, bytes, color) in &parts {
            if draw {
                let b = Rect::new(at.x, y + 5.0, 10.0, 10.0);
                match color {
                    Some(c) => r.fill_round_rect(b, 3.0, *c),
                    None => r.dash_round_rect(b.inset(0.5, 0.5), 3.0, 1.0, theme.muted),
                }
                r.text(label, Rect::new(at.x + 19.0, y, at.w - 19.0 - 76.0, 20.0), &TextStyle::new(theme.text));
                r.text(&folder::format_size(*bytes), Rect::new(at.right() - 74.0, y, 74.0, 20.0), &TextStyle::new(theme.muted).align(Align::Right));
            }
            y += 23.0;
        }
        let Some(t) = t else { return y - at.y };
        y += 12.0;
        let more_w = 66.0;
        let open = Rect::new(at.x, r.snap(y), at.w - more_w - 8.0, 38.0);
        let more = Rect::new(open.right() + 8.0, open.y, more_w, 38.0);
        if draw {
            self.main_button(r, theme, open, t.button(), Spot::CardOpen);
            kit::button(r, theme, more, "More", kit::Look { hover: self.on(&Spot::CardMore), enabled: true, ..kit::Look::default() });
            self.spots.push((Spot::CardMore, Shape::Box(more)));
        }
        y + 38.0 - at.y
    }

    /// The button that opens a folder: the skin's main button, with the open sign where it fits.
    fn main_button(&mut self, r: &mut Renderer, theme: &Theme, b: Rect, label: &str, spot: Spot) {
        let look = kit::Look { hover: self.on(&spot), enabled: true, ..kit::Look::default() };
        let style = TextStyle::new(theme.on_accent).size(if b.h > 34.0 { 13.5 } else { size::FONT }).semibold();
        let w = r.measure(label, &style) + 1.0;
        // (Skins with buttons of an older Windows, or of glass, draw their words their own way.)
        if theme.era.old() || theme.bevels || kit::glass(theme) || w + 48.0 > b.w {
            kit::primary_button(r, theme, b, label, look);
        } else {
            kit::primary_button(r, theme, b, "", look);
            let x = b.x + (b.w - w - 23.0) / 2.0;
            lucide::draw_at(r, lucide::SQUARE_ARROW_OUT_UP_RIGHT, Point::new(x + 7.0, b.y + b.h / 2.0), 14.0, theme.on_accent);
            r.text(label, Rect::new(x + 23.0, b.y, w, b.h), &style);
        }
        self.spots.push((spot, Shape::Box(b)));
    }

    /// The page is `h` DIPs tall in `area`: its scroll bar, when it's longer.
    fn scroll_page(&mut self, r: &mut Renderer, theme: &Theme, area: Rect, h: f32) {
        self.page_scroll.set_extent(h, area.h);
        self.scroll_bar(r, theme, Which::Page, area);
    }

    fn scroll_bar(&mut self, r: &mut Renderer, theme: &Theme, which: Which, area: Rect) {
        self.scrolls.push((which, area));
        let place = Bar::of(theme).place(area);
        let hover = self.on(&Spot::Bar(which)) || self.drag.is_some_and(|d| d.0 == which);
        if self.scroller(which).max() <= 0.0 {
            return;
        }
        let s = *self.scroller(which);
        kit::scrollbar(r, theme, place.track, &s, hover, crate::retro::retroctl::Hold::None);
        self.spots.push((Spot::Bar(which), Shape::Box(place.lane)));
    }

    fn paint_tree(&mut self, r: &mut Renderer, theme: &Theme, app: &AppState, area: Rect, drive: &str) {
        if self.waiting(r, theme, app, area, drive) {
            return;
        }
        let Some(look) = app.disks.done(drive) else { return };
        self.tree.take(look);
        let left = self.buttons(r, theme, area, false);
        // The top line: the drive, what's used by type, and what's free.
        let x = area.x + 14.0;
        let right = area.right() - 14.0;
        let name = TextStyle::new(theme.text_strong).size(15.0).semibold();
        let muted = TextStyle::new(theme.muted);
        let drive_name = app.display_name(drive);
        let name_w = r.measure(&drive_name, &name).ceil().min((left - x - 12.0).max(0.0));
        r.text(&drive_name, Rect::new(x, area.y + 8.0, name_w, TITLE_H), &name);
        let (used, free) = (format!("{} used", folder::format_size(look.used())), format!("{} free", folder::format_size(look.free)));
        let (used_w, free_w) = (r.measure(&used, &muted).ceil(), r.measure(&free, &muted).ceil());
        let bar = Rect::new(x + name_w + used_w + 28.0, area.y + 19.0, left - x - name_w - used_w - free_w - 28.0 - 14.0 - 16.0, 12.0);
        let kinds = look.kinds_by_size();
        if bar.w > 60.0 {
            r.text(&used, Rect::new(x + name_w + 14.0, area.y + 8.0, used_w, TITLE_H), &muted);
            r.text(&free, Rect::new(bar.right() + 14.0, area.y + 8.0, free_w, TITLE_H), &muted);
            r.fill_round_rect(bar, 4.0, theme.chip);
            r.push_round_clip(bar, 4.0);
            let all: u64 = kinds.iter().map(|k| k.1).sum::<u64>().max(1);
            let full = bar.w * (look.used() as f64 / look.total.max(1) as f64) as f32;
            let mut bx = bar.x;
            for (k, bytes) in &kinds {
                let w = full * (*bytes as f64 / all as f64) as f32;
                let b = Rect::new(bx, bar.y, (w - 1.0).max(0.5), bar.h);
                r.fill_rect(b, if self.tree.lit.is_some_and(|l| l != *k) { kind_color(*k).with_alpha(0.3) } else { kind_color(*k) });
                self.spots.push((Spot::Type(*k), Shape::Box(b)));
                bx += w;
            }
            r.pop_round_clip();
        } else if free_w + 20.0 < left - x - name_w {
            r.text(&free, Rect::new(x + name_w + 14.0, area.y + 8.0, free_w, TITLE_H), &muted);
        }
        // The lists, the pick's line, the map and the types share the rest.
        let key_h = 30.0;
        let pick_h = 42.0;
        let rest = (area.h - TOP_H - key_h - pick_h - 4.0).max(60.0);
        let list_h = (rest * 0.54).round();
        let lists = Rect::new(x, r.snap(area.y + TOP_H), right - x, list_h);
        let both = lists.w >= 560.0;
        let big_w = if both { (lists.w * 0.34).clamp(200.0, 320.0) } else { 0.0 };
        let tree_box = Rect::new(lists.x, lists.y, lists.w - if both { big_w + 8.0 } else { 0.0 }, lists.h);
        self.tree.show_pick(self.now);
        self.paint_rows(r, theme, app, tree_box);
        if both {
            self.paint_big(r, theme, app, Rect::new(tree_box.right() + 8.0, lists.y, big_w, lists.h));
        }
        self.paint_pick(r, theme, app, Rect::new(x, lists.bottom(), right - x, pick_h));
        let map = Rect::new(x, r.snap(lists.bottom() + pick_h), right - x, (rest - list_h).max(20.0));
        self.tree.lay_map(look, map, r.font_generation());
        r.push_clip(map);
        let hovered = match &self.hover {
            Some(Spot::MapBox(i)) => Some(*i),
            Some(Spot::Row(i)) => self.tree.rows.get(*i).and_then(|t| self.tree.boxes.iter().position(|b| b.thing.same(&t.thing))),
            Some(Spot::Big(i)) => self.tree.big().get(*i).and_then(|t| self.tree.boxes.iter().position(|b| b.thing.same(t))),
            _ => None,
        };
        self.tree.paint_map(r, theme, hovered);
        r.pop_clip();
        for (i, b) in self.tree.boxes.iter().enumerate() {
            self.spots.push((Spot::MapBox(i), Shape::Box(b.rect)));
        }
        // The types: a click lights only that one up.
        let mut kx = x;
        let y = r.snap(map.bottom() + 4.0);
        for (k, _) in &kinds {
            let style = TextStyle::new(theme.muted);
            let w = r.measure(k.name(), &style).ceil() + 32.0;
            if kx + w > right {
                break;
            }
            let b = Rect::new(kx, y, w, 23.0);
            let (lit, hover) = (self.tree.lit == Some(*k), self.on(&Spot::Type(*k)));
            if lit {
                r.fill_round_rect(b, theme.radius.min(6.0), theme.accent_tint);
            } else if hover {
                r.fill_paint(b, theme.radius.min(6.0), &theme.hover_paint);
            }
            r.fill_round_rect(Rect::new(b.x + 9.0, b.y + 7.0, 9.0, 9.0), 2.0, kind_color(*k));
            r.text(k.name(), Rect::new(b.x + 24.0, b.y, w - 26.0, b.h), &style.color(if lit { theme.selection_text } else if hover { theme.text } else { theme.muted }));
            self.spots.push((Spot::Type(*k), Shape::Box(b)));
            kx += w + 2.0;
        }
    }

    /// A list's box with its line of titles; the rows' area.
    fn list_box(r: &mut Renderer, theme: &Theme, b: Rect) -> Rect {
        r.fill_round_rect(b, theme.radius.min(6.0), theme.window.with_alpha(0.55));
        r.stroke_round_rect(b.inset(0.5, 0.5), theme.radius.min(6.0), 1.0, theme.line);
        r.fill_rect(Rect::new(b.x + 1.0, b.y + 26.0, b.w - 2.0, 1.0), theme.line);
        Rect::new(b.x + 1.0, b.y + 27.0, b.w - 2.0, (b.h - 28.0).max(0.0))
    }

    /// A row's background: picked, or under the mouse (here or in another part of the page).
    fn row_back(&self, r: &mut Renderer, theme: &Theme, b: Rect, t: &Thing, hover: bool) -> bool {
        let picked = self.tree.is_pick(t);
        if picked {
            r.fill_rect(b, theme.accent_tint);
        } else if hover {
            r.fill_paint(b, 0.0, &theme.hover_paint);
        }
        picked
    }

    /// The open sign at the end of `row`, of which `seen` shows.
    fn open_sign(&mut self, r: &mut Renderer, theme: &Theme, row: Rect, seen: Rect, right: f32, spot: Spot) {
        let b = Rect::new(right - 26.0, row.y + 1.0, 26.0, row.h - 2.0);
        let hover = self.on(&spot);
        if hover {
            r.fill_round_rect(b, theme.radius.min(4.0), theme.accent);
        }
        lucide::draw_at(r, lucide::SQUARE_ARROW_OUT_UP_RIGHT, Point::new(b.x + b.w / 2.0, b.y + b.h / 2.0), 13.0, if hover { theme.on_accent } else { theme.muted });
        self.spots.push((spot, Shape::Box(Rect::new(b.x, seen.y, b.w, seen.h))));
    }

    fn paint_rows(&mut self, r: &mut Renderer, theme: &Theme, app: &AppState, b: Rect) {
        let view = Self::list_box(r, theme, b);
        let lane = Bar::of(theme).place(view).lane.w.max(10.0);
        // The columns from the right: open, date, size, share. A narrow list has fewer.
        let open_x = view.right() - lane;
        let date_w = if view.w >= 500.0 { 92.0 } else { 0.0 };
        let share_w = if view.w >= 360.0 { 108.0 } else { 0.0 };
        let size_w = 72.0;
        let date_x = open_x - 30.0 - date_w;
        let size_x = date_x - size_w - if date_w > 0.0 { 12.0 } else { 0.0 };
        let share_x = size_x - share_w;
        // The titles sort the list.
        for c in tree::Column::ALL {
            let (x, w, align) = match c {
                tree::Column::Name => (b.x + 24.0, (share_x - b.x - 40.0).max(30.0), Align::Left),
                tree::Column::Share if share_w > 0.0 => (share_x, share_w - 10.0, Align::Left),
                tree::Column::Size => (size_x, size_w, Align::Right),
                tree::Column::Date if date_w > 0.0 => (date_x, date_w, Align::Left),
                _ => continue,
            };
            let on = self.tree.sort == c;
            let color = if on || self.on(&Spot::Sort(c)) { theme.text_strong } else { theme.muted };
            let style = TextStyle::new(color).align(align);
            let words_w = r.measure(c.title(), &style);
            r.text(c.title(), Rect::new(x, b.y, w, 26.0), &style);
            if on {
                let ax = if align == Align::Right { x + w - words_w - 11.0 } else { x + words_w + 10.0 };
                let (y, d) = (b.y + 13.0, if self.tree.up { -2.0 } else { 2.0 });
                r.polyline(&[Point::new(ax - 3.5, y - d), Point::new(ax, y + d), Point::new(ax + 3.5, y - d)], 1.2, color);
            }
            self.spots.push((Spot::Sort(c), Shape::Box(Rect::new(x, b.y, w, 26.0))));
        }
        self.tree.tree_scroll.set_extent(self.tree.rows.len() as f32 * tree::ROW_H, view.h);
        let top = view.y - self.tree.tree_scroll.offset;
        let first = ((view.y - top) / tree::ROW_H).max(0.0) as usize;
        r.push_clip(view);
        for i in first..self.tree.rows.len() {
            let y = top + i as f32 * tree::ROW_H;
            if y >= view.bottom() {
                break;
            }
            let row = Rect::new(view.x, y, view.w, tree::ROW_H);
            // (Only what shows of it can be clicked.)
            let seen = Rect::new(row.x, y.max(view.y), row.w, (row.bottom().min(view.bottom()) - y.max(view.y)).max(0.0));
            self.spots.push((Spot::Row(i), Shape::Box(seen)));
            let (t, depth, folds, open, of) = {
                let x = &self.tree.rows[i];
                (x.thing.clone(), x.depth, x.folds, x.open, x.of)
            };
            let hover = self.on(&Spot::Row(i)) || self.on(&Spot::RowOpen(i)) || self.on(&Spot::Fold(i)) || self.lit_elsewhere(&t);
            let picked = self.row_back(r, theme, row, &t, hover);
            let ink = if picked { theme.selection_text } else { theme.text };
            let soft = if picked { theme.selection_details } else { theme.muted };
            let mut x = view.x + 6.0 + depth.min(12) as f32 * 15.0;
            if folds {
                let f = Rect::new(x, seen.y, 18.0, seen.h);
                let color = if self.on(&Spot::Fold(i)) { theme.text_strong } else { soft };
                lucide::draw_at(r, if open { lucide::CHEVRON_DOWN } else { lucide::CHEVRON_RIGHT }, Point::new(x + 9.0, y + tree::ROW_H / 2.0), 12.0, color);
                self.spots.push((Spot::Fold(i), Shape::Box(f)));
            }
            x += 20.0;
            thing_icon(r, theme, app, &t, Rect::new(x, r.snap(y + 4.0), 16.0, 16.0));
            x += 22.0;
            let name_w = (if share_w > 0.0 { share_x } else { size_x }) - x - 10.0;
            let style = TextStyle::new(ink);
            let name = r.middle_of(&t.name, name_w, &style);
            r.text(&name, Rect::new(x, y, name_w, tree::ROW_H), &style);
            if share_w > 0.0 {
                let track = Rect::new(share_x, y + 9.0, share_w - 56.0, 6.0);
                r.fill_round_rect(track, 3.0, theme.chip);
                let part = (t.size as f64 / of.max(1) as f64).min(1.0) as f32;
                r.fill_round_rect(Rect::new(track.x, track.y, (track.w * part).max(2.0), track.h), 3.0, theme.accent);
                r.text(&percent(t.size, of), Rect::new(track.right() + 2.0, y, 40.0, tree::ROW_H), &TextStyle::new(soft).align(Align::Right));
            }
            r.text(&folder::format_size(t.size), Rect::new(size_x, y, size_w, tree::ROW_H), &TextStyle::new(ink).align(Align::Right));
            if date_w > 0.0 {
                r.text(&things::day(t.date), Rect::new(date_x, y, date_w, tree::ROW_H), &TextStyle::new(soft));
            }
            self.open_sign(r, theme, row, seen, open_x, Spot::RowOpen(i));
        }
        r.pop_clip();
        self.scroll_bar(r, theme, Which::Tree, view);
    }

    /// Whether the mouse is on `t` in another part of the page.
    fn lit_elsewhere(&self, t: &Thing) -> bool {
        let other = match &self.hover {
            Some(Spot::MapBox(i)) => self.tree.boxes.get(*i).map(|b| &b.thing),
            Some(Spot::Big(i)) => self.tree.big().get(*i),
            Some(Spot::Row(i)) => self.tree.rows.get(*i).map(|r| &r.thing),
            _ => None,
        };
        other.is_some_and(|o| o.same(t))
    }

    fn paint_big(&mut self, r: &mut Renderer, theme: &Theme, app: &AppState, b: Rect) {
        let view = Self::list_box(r, theme, b);
        let mut x = b.x + 10.0;
        for (folders, words) in [(false, "Biggest files"), (true, "Biggest folders")] {
            let on = self.tree.folders == folders;
            let style = TextStyle::new(if on || self.on(&Spot::Biggest(folders)) { theme.text_strong } else { theme.muted });
            let w = r.measure(words, &style).ceil() + 1.0;
            let t = Rect::new(x, b.y, w, 26.0);
            r.text(words, t, &style);
            if on {
                r.fill_rect(Rect::new(x, b.y + 25.0, w, 2.0), theme.accent);
            }
            self.spots.push((Spot::Biggest(folders), Shape::Box(t)));
            x += w + 16.0;
        }
        let lane = Bar::of(theme).place(view).lane.w.max(10.0);
        let n = self.tree.big().len();
        if n == 0 {
            r.text(if self.tree.folders { "No big folders." } else { "No big files." }, Rect::new(view.x + 10.0, view.y + 8.0, view.w - 20.0, 22.0), &TextStyle::new(theme.muted));
        }
        self.tree.big_scroll.set_extent(n as f32 * tree::ROW_H, view.h);
        let top = view.y - self.tree.big_scroll.offset;
        let first = ((view.y - top) / tree::ROW_H).max(0.0) as usize;
        r.push_clip(view);
        for i in first..n {
            let y = top + i as f32 * tree::ROW_H;
            if y >= view.bottom() {
                break;
            }
            let row = Rect::new(view.x, y, view.w, tree::ROW_H);
            let seen = Rect::new(row.x, y.max(view.y), row.w, (row.bottom().min(view.bottom()) - y.max(view.y)).max(0.0));
            self.spots.push((Spot::Big(i), Shape::Box(seen)));
            let t = self.tree.big()[i].clone();
            let hover = self.on(&Spot::Big(i)) || self.on(&Spot::BigOpen(i)) || self.lit_elsewhere(&t);
            let picked = self.row_back(r, theme, row, &t, hover);
            let ink = if picked { theme.selection_text } else { theme.text };
            thing_icon(r, theme, app, &t, Rect::new(view.x + 9.0, r.snap(y + 4.0), 16.0, 16.0));
            let size_x = view.right() - lane - 30.0 - 66.0;
            let style = TextStyle::new(ink);
            let name_w = size_x - view.x - 36.0;
            let name = r.middle_of(&t.name, name_w, &style);
            r.text(&name, Rect::new(view.x + 31.0, y, name_w, tree::ROW_H), &style);
            r.text(&folder::format_size(t.size), Rect::new(size_x, y, 66.0, tree::ROW_H), &style.align(Align::Right));
            self.open_sign(r, theme, row, seen, view.right() - lane, Spot::BigOpen(i));
        }
        r.pop_clip();
        self.scroll_bar(r, theme, Which::Big, view);
    }

    /// The line between the lists and the map: the pick, where it is, and what to do with it.
    fn paint_pick(&mut self, r: &mut Renderer, theme: &Theme, app: &AppState, b: Rect) {
        let mut x = b.right();
        let y = r.snap(b.y + 7.0);
        let pick = self.tree.pick.clone();
        if let Some(t) = &pick {
            let w = kit::button_width(r, t.button()) + 22.0;
            x -= w;
            self.main_button(r, theme, Rect::new(x, y, w, BUTTON_H), t.button(), Spot::PickOpen);
            x -= 8.0;
        }
        for (label, spot, shown) in [("Zoom in", Spot::ZoomIn, self.tree.zoom_to().is_some()), ("Zoom out", Spot::ZoomOut, !self.tree.at.is_empty())] {
            if shown {
                let w = kit::button_width(r, label);
                x -= w;
                let at = Rect::new(x, y, w, BUTTON_H);
                kit::button(r, theme, at, label, kit::Look { hover: self.on(&spot), enabled: true, ..kit::Look::default() });
                self.spots.push((spot, Shape::Box(at)));
                x -= 8.0;
            }
        }
        let Some(t) = pick else { return };
        thing_icon(r, theme, app, &t, Rect::new(b.x + 2.0, r.snap(b.y + 13.0), 16.0, 16.0));
        let style = TextStyle::new(theme.text_strong).semibold();
        let size = folder::format_size(t.size);
        let w = r.measure(&size, &style).ceil() + 1.0;
        r.text(&size, Rect::new(b.x + 25.0, b.y, w, b.h), &style);
        let words = if t.has_path() { t.path() } else { t.name.clone() };
        let words = if t.is == Is::Small { format!("{} in {words}", things::SMALLER) } else { words };
        let at = Rect::new(b.x + 25.0 + w + 9.0, b.y, x - b.x - w - 42.0, b.h);
        let style = TextStyle::new(theme.muted);
        let shown = r.middle_of(&words, at.w, &style);
        r.text(&shown, at, &style);
    }

    fn paint_drives(&mut self, r: &mut Renderer, theme: &Theme, app: &AppState, area: Rect, drive: &str) {
        let shown = self.shown(app, drive);
        let scanning = |root: &str| !matches!(app.disks.looks.get(root), Some(DiskLook::Done { .. } | DiskLook::Failed));
        let left = self.buttons(r, theme, area, shown.iter().any(|d| scanning(&d.root)));
        let x = area.x + PAD;
        let w = (area.w - 2.0 * PAD).max(80.0);
        // How wide the columns are: beside the view buttons, or on a line of its own.
        let mut choices = vec![(Wide::Equal, "Equal".to_string()), (Wide::ToScale, "To scale".to_string())];
        choices.extend(shown.iter().map(|d| (Wide::One(d.root.clone()), d.root[..2].to_string())));
        let style = TextStyle::new(theme.muted).align(Align::Center);
        let widths: Vec<f32> = choices.iter().map(|c| r.measure(&c.1, &style).ceil() + 20.0).collect();
        let seg_w: f32 = widths.iter().sum::<f32>() + 4.0;
        let title_w = self.title(r, theme, area, "All drives", left);
        let mut y = area.y + TOP_H;
        let beside = left - 16.0 - seg_w > x + title_w + 12.0;
        if shown.len() > 1 {
            let seg = if beside { Rect::new(left - 14.0 - seg_w, r.snap(area.y + 11.0), seg_w, BUTTON_H) } else { Rect::new(x, r.snap(y), seg_w.min(w), BUTTON_H) };
            if !beside {
                y += BUTTON_H + 8.0;
            }
            r.fill_round_rect(seg, theme.radius.min(6.0), theme.chip);
            r.push_clip(seg);
            let mut sx = seg.x + 2.0;
            for ((wide, words), cw) in choices.into_iter().zip(widths) {
                let b = Rect::new(sx, seg.y + 2.0, cw, seg.h - 4.0);
                let on = self.drives.wide == wide;
                if on {
                    r.fill_round_rect(b, theme.radius.min(5.0), theme.accent_tint);
                }
                let color = if on { theme.selection_text } else if self.on(&Spot::Wide(wide.clone())) { theme.text_strong } else { theme.muted };
                r.text(&words, b, &style.color(color));
                self.spots.push((Spot::Wide(wide), Shape::Box(b)));
                sx += cw;
            }
            r.pop_clip();
        }
        // The columns start under the types, which a scan that came in may have changed: laid out once
        // more then, before any of it is drawn.
        let per_line = |kinds: usize| ((w + 4.0) / 98.0).floor().max(2.0).min(kinds as f32);
        let list: Vec<drives::DriveIn> = shown.iter().map(|d| drives::DriveIn { root: &d.root, name: &d.name, total: d.total, free: d.free, look: d.look }).collect();
        let mut kinds = self.drives.kinds.clone();
        let mut cols = Rect::default();
        for _ in 0..2 {
            let lines = if kinds.is_empty() { 0.0 } else { (kinds.len() as f32 / per_line(kinds.len())).ceil() * 46.0 + 4.0 };
            cols = Rect::new(x, r.snap(y + lines), w, (area.bottom() - 14.0 - y - lines).max(40.0));
            let key = drives::Key {
                drives: shown.iter().map(|d| (d.root.clone(), d.look.map_or(0, |l| l as *const Look as usize), d.free)).collect(),
                area: (cols.x, cols.y, cols.w, cols.h),
                wide: self.drives.wide.clone(),
                font: r.font_generation(),
            };
            self.drives.lay_out(r, key, &list);
            if kinds == self.drives.kinds {
                break;
            }
            kinds = self.drives.kinds.clone();
        }
        // The types, on as many lines as they need.
        if !kinds.is_empty() {
            let per_line = per_line(kinds.len());
            let kw = (w + 4.0) / per_line - 4.0;
            for (i, (k, bytes)) in kinds.iter().enumerate() {
                let (col, line) = ((i % per_line as usize) as f32, (i / per_line as usize) as f32);
                let b = Rect::new(x + col * (kw + 4.0), y + line * 46.0, kw, 42.0);
                let (lit, hover) = (self.drives.lit == Some(*k), self.on(&Spot::Type(*k)));
                let radius = theme.radius.min(6.0);
                r.fill_round_rect(b, radius, if lit { theme.accent_tint } else if hover { theme.chip_hover } else { theme.chip });
                if lit {
                    r.stroke_round_rect(b.inset(0.5, 0.5), radius, 1.0, theme.accent);
                }
                r.fill_round_rect(Rect::new(b.x + 9.0, b.y + 9.0, 9.0, 9.0), 2.0, kind_color(*k));
                r.text(k.name(), Rect::new(b.x + 24.0, b.y + 4.0, b.w - 27.0, 18.0), &TextStyle::new(if lit { theme.selection_text } else { theme.text }));
                r.text(&folder::format_size(*bytes), Rect::new(b.x + 24.0, b.y + 21.0, b.w - 27.0, 16.0), &TextStyle::new(if lit { theme.selection_details } else { theme.muted }).size(11.5));
                self.spots.push((Spot::Type(*k), Shape::Box(b)));
            }
        }
        if shown.is_empty() {
            r.text("No drives to show.", Rect::new(x, cols.y, w, SUB_H), &TextStyle::new(theme.muted));
        }
        for i in 0..self.drives.columns.len() {
            let (head, free_box, body, scanned) = {
                let c = &self.drives.columns[i];
                (c.head, c.free_box, c.body, c.scanned)
            };
            let open = Rect::new(head.right() - 30.0, head.y + 6.0, 28.0, 28.0);
            let (hover, hover_open) = (self.on(&Spot::Head(i)), self.on(&Spot::HeadOpen(i)));
            self.drives.paint_head(r, theme, i, hover, hover_open, open);
            self.spots.push((Spot::Head(i), Shape::Box(Rect::new(head.x, head.y, head.w - 32.0, head.h - 4.0))));
            self.spots.push((Spot::HeadOpen(i), Shape::Box(open)));
            self.drives.paint_free(r, theme, i);
            self.spots.push((Spot::FreeBox(i), Shape::Box(free_box)));
            if !scanned {
                r.push_clip(body);
                r.fill_round_rect(body, 4.0, theme.chip.with_alpha(theme.chip.a * 0.5));
                progress(r, theme, app.disks.looks.get(&shown[i].root), body.inset(10.0, 8.0), false);
                r.pop_clip();
            }
        }
        for i in 0..self.drives.blocks.len() {
            let hover = self.on(&Spot::Block(i));
            self.drives.paint_block(r, theme, i, hover);
            self.spots.push((Spot::Block(i), Shape::Box(self.drives.blocks[i].rect)));
        }
    }

    fn paint_changes(&mut self, r: &mut Renderer, theme: &Theme, app: &AppState, area: Rect, drive: &str) {
        if self.waiting(r, theme, app, area, drive) {
            return;
        }
        let Some(DiskLook::Done { look, then, grew }) = app.disks.looks.get(drive) else { return };
        let w = (area.w - 2.0 * PAD).max(160.0);
        let x = area.x + PAD;
        let muted = TextStyle::new(theme.muted);
        let mut sub = format!("{} used \u{b7} {} free", folder::format_size(look.used()), folder::format_size(look.free));
        if let Some(t) = then {
            let change = look.used() as i64 - t.used as i64;
            if change.unsigned_abs() >= 1024 * 1024 * 1024 {
                let word = if change > 0 { "less" } else { "more" };
                sub.push_str(&format!(" \u{b7} {} {word} free than on {}", folder::format_size(change.unsigned_abs()), date_of(t.at)));
            }
        }
        let note = match then {
            None => "Glint remembers this scan. Next time, this shows which folders got bigger or smaller since today.".to_string(),
            Some(t) if grew.is_empty() => format!("No folder got bigger or smaller by 100 MB or more since {}.", date_of(t.at)),
            Some(t) => format!("Since {}:", date_of(t.at)),
        };
        let body = Rect::new(area.x, area.y + TOP_H, area.w, (area.h - TOP_H).max(0.0));
        r.push_clip(body);
        let top = body.y - self.page_scroll.offset;
        let mut y = 0.0;
        r.text(&sub, Rect::new(x, top, w, SUB_H), &muted);
        y += SUB_H + 6.0;
        for line in kit::wrap(r, &note, &muted, w).iter().take(3) {
            r.text(line, Rect::new(x, top + y, w, SUB_H), &muted);
            y += 18.0;
        }
        y += 10.0;
        for row in grew_rows(grew) {
            let b = Rect::new(x, top + y, w, ROW_H);
            let seen = Rect::new(b.x, b.y.max(body.y), b.w, (b.bottom().min(body.bottom()) - b.y.max(body.y)).max(0.0));
            let spot = Spot::Change(row.rel.clone());
            paint_change(r, theme, &row, b, self.on(&spot));
            self.spots.push((spot, Shape::Box(seen)));
            y += ROW_H;
        }
        r.pop_clip();
        self.page_scroll.set_extent(y + 20.0, body.h);
        self.scroll_bar(r, theme, Which::Page, body);
        let left = self.buttons(r, theme, area, false);
        self.title(r, theme, area, &app.display_name(drive), left);
    }

    /// The box beside the mouse: what it's on.
    fn paint_tip(&mut self, r: &mut Renderer, theme: &Theme) {
        if self.mouse.is_none() || self.drag.is_some() {
            return;
        }
        let Some(lines) = self.hover.as_ref().and_then(|s| self.tip(s)) else { return };
        let strong = TextStyle::new(theme.text_strong).semibold();
        let plain = TextStyle::new(theme.muted);
        let most = (self.area.w - 28.0).clamp(60.0, 460.0);
        let lines: Vec<String> = lines.iter().enumerate().map(|(i, l)| r.middle_of(l, most, if i == 0 { &strong } else { &plain })).collect();
        let w = lines.iter().enumerate().map(|(i, l)| r.measure(l, if i == 0 { &strong } else { &plain })).fold(0.0, f32::max).ceil() + 21.0;
        let h = lines.len() as f32 * 17.0 + 12.0;
        let x = (self.tip_at.x + 14.0).min(self.area.right() - w - 4.0).max(self.area.x + 2.0);
        let below = self.tip_at.y + 20.0;
        let y = if below + h <= self.area.bottom() - 2.0 { below } else { (self.tip_at.y - h - 10.0).max(self.area.y) };
        let b = Rect::new(r.snap(x), r.snap(y), w, h);
        let radius = theme.radius.min(6.0);
        r.fill_round_rect(b, radius, theme.panel.with_alpha(1.0));
        r.fill_round_rect(b, radius, theme.hover);
        r.stroke_round_rect(b.inset(0.5, 0.5), radius, 1.0, theme.line);
        for (i, l) in lines.iter().enumerate() {
            r.text(l, Rect::new(b.x + 10.0, b.y + 6.0 + i as f32 * 17.0, b.w - 18.0, 17.0), if i == 0 { &strong } else { &plain });
        }
    }

    fn tip(&self, spot: &Spot) -> Option<Vec<String>> {
        let one = |s: &str| Some(vec![s.to_string()]);
        let share = |t: &Thing, used: u64| Some(vec![t.name.clone(), format!("{} \u{b7} {} of {}", folder::format_size(t.size), percent(t.size, used), &t.drive[..2])]);
        match spot {
            Spot::View(v) => one(v.name()),
            Spot::Middle if !self.place.top => {
                let up = if self.place.rel.is_empty() { "This PC" } else { self.place.rel.rsplit('\\').nth(1).unwrap_or(&self.place.drive[..2]) };
                Some(vec![format!("Up to {up}")])
            }
            Spot::Slice(i) if !self.ring.moving() => {
                let s = self.ring.slices.get(*i)?;
                if s.free {
                    return Some(vec![format!("{} free", folder::format_size(s.thing.size)), s.thing.name.clone()]);
                }
                share(&s.thing, self.used.iter().find(|d| d.0 == s.thing.drive)?.1)
            }
            Spot::MapBox(i) => {
                let t = &self.tree.boxes.get(*i)?.thing;
                let mut lines = share(t, self.used.iter().find(|d| d.0 == t.drive)?.1)?;
                if t.has_path() {
                    lines.push(t.path());
                }
                Some(lines)
            }
            Spot::Big(i) => self.tree.big().get(*i).map(|t| vec![t.name.clone(), t.path()]),
            Spot::RowOpen(_) | Spot::BigOpen(_) | Spot::HeadOpen(_) => self.thing_at(spot).map(|t| vec![t.button().to_string()]),
            Spot::Type(k) if self.view == DiskView::Tree => {
                let bytes = self.type_sizes.iter().find(|x| x.0 == *k)?.1;
                Some(vec![k.name().to_string(), folder::format_size(bytes)])
            }
            Spot::FreeBox(i) => {
                let c = self.drives.columns.get(*i)?;
                Some(vec![format!("{} free", folder::format_size(c.free)), format!("{} of {}", percent(c.free, c.total), c.thing.name)])
            }
            Spot::Head(i) => {
                let c = self.drives.columns.get(*i)?;
                Some(vec![c.thing.name.clone(), format!("{} used of {}", folder::format_size(c.thing.size), folder::format_size(c.total))])
            }
            Spot::Block(i) => self.drives.tip(*i),
            _ => None,
        }
    }
}

/// A thing's icon: Windows' own for its type of file, a folder, or a line drawing for what has none.
fn thing_icon(r: &mut Renderer, theme: &Theme, app: &AppState, t: &Thing, at: Rect) {
    let id = match t.is {
        Is::Drive => app.icons.drive(&t.drive, "Local Disk"),
        Is::Folder | Is::Small => app.icons.folder(),
        Is::File => app.icons.of_type(&folder::extension(&t.name)),
        Is::Bin | Is::System => {
            let icon = if t.is == Is::Bin { lucide::TRASH } else { lucide::HARD_DRIVE };
            return lucide::draw(r, icon, at.inset(1.0, 1.0), theme.muted);
        }
    };
    r.icon(&app.icons, id, at);
}

/// How far a drive's scan is (or that it failed), in `at`; with `more`, what to expect too.
fn progress(r: &mut Renderer, theme: &Theme, look: Option<&DiskLook>, at: Rect, more: bool) {
    let muted = TextStyle::new(theme.muted);
    if let Some(DiskLook::Failed) = look {
        for (i, l) in kit::wrap(r, "Failed to scan this drive. Is it plugged in?", &muted, at.w).iter().take(3).enumerate() {
            r.text(l, Rect::new(at.x, at.y + i as f32 * 18.0, at.w, SUB_H), &muted);
        }
        return;
    }
    let (counted, used) = match look {
        Some(DiskLook::Looking { counted, used, .. }) => (counted.load(Ordering::Relaxed), used.load(Ordering::Relaxed)),
        _ => (0, 0),
    };
    let long = format!("Scanning every folder\u{2026} {} of {} counted.", folder::format_size(counted.min(used)), folder::format_size(used));
    let text = if used > 0 && r.measure(&long, &muted) <= at.w { long.as_str() } else if more { "Scanning every folder\u{2026}" } else { "Scanning\u{2026}" };
    r.text(text, Rect::new(at.x, at.y, at.w, SUB_H), &muted);
    let track = Rect::new(at.x, at.y + SUB_H + 8.0, at.w, BAR_H);
    r.fill_round_rect(track, BAR_H / 2.0, theme.chip);
    let part = if used > 0 { (counted as f32 / used as f32).clamp(0.02, 1.0) } else { 0.02 };
    r.fill_round_rect(Rect::new(track.x, track.y, track.w * part, BAR_H), BAR_H / 2.0, theme.accent);
    if more {
        r.text("A big drive can take a few minutes. You can keep using Glint meanwhile.", Rect::new(at.x, track.bottom() + 12.0, at.w, SUB_H), &muted);
    }
}

fn paint_change(r: &mut Renderer, theme: &Theme, row: &Row, b: Rect, hovered: bool) {
    if hovered {
        r.fill_paint(b, theme.radius.min(4.0), &theme.hover_paint);
    }
    let font = size::FONT;
    let bar_w = (b.w * 0.34).clamp(80.0, 300.0);
    let size_x = b.right() - SIZE_W - 8.0;
    let bar_x = size_x - 16.0 - bar_w;
    let indent = row.indent.min(MAX_INDENT) as f32 * INDENT;
    let text_w = (bar_x - b.x - 24.0 - indent).max(40.0);
    let text_x = b.x + 10.0 + indent;
    r.text(&row.name, Rect::new(text_x, b.y + 4.0, text_w, 20.0), &TextStyle::new(theme.text_strong).size(font));
    r.text(&row.sub, Rect::new(text_x, b.y + 22.0, text_w, 16.0), &TextStyle::new(theme.muted).size(font - 1.0));
    let track = Rect::new(bar_x, b.y + (b.h - BAR_H) / 2.0, bar_w, BAR_H);
    r.fill_round_rect(track, BAR_H / 2.0, theme.chip);
    if row.part > 0.0 {
        r.fill_round_rect(Rect::new(track.x, track.y, (track.w * row.part).max(BAR_H), BAR_H), BAR_H / 2.0, row.color);
    }
    r.text(&row.size, Rect::new(size_x, b.y, SIZE_W, b.h), &TextStyle::new(row.color).size(font).align(Align::Right));
    r.fill_rect(Rect::new(b.x, b.bottom() - 1.0, b.w, 1.0), theme.line.with_alpha(theme.line.a * 0.5));
}

/// Seconds since 1970 as the user's short date ("24/10/2026").
fn date_of(at: u64) -> String {
    let filetime = (at + 11_644_473_600) * 10_000_000;
    let full = folder::format_date(filetime);
    full.split(' ').next().unwrap_or(&full).to_string()
}

/// The order Changes shows `changes` in (they come biggest change first): each folder with the
/// listed folders inside it right under it, in the same order, so one growth doesn't look like two.
/// Gives each one's place in `changes` and how deep it is under other listed folders.
fn nested(changes: &[diskspace::Change]) -> Vec<(usize, usize)> {
    // (Lower case: a folder that's gone is remembered only in lower case.)
    let lower: Vec<String> = changes.iter().map(|c| c.rel.to_lowercase()).collect();
    // Each one's nearest listed folder it's inside.
    let parent: Vec<Option<usize>> = (0..changes.len())
        .map(|i| (0..changes.len()).filter(|&j| j != i && lower[i].len() > lower[j].len() && lower[i].starts_with(&lower[j]) && lower[i][lower[j].len()..].starts_with('\\')).max_by_key(|&j| lower[j].len()))
        .collect();
    let mut out = Vec::with_capacity(changes.len());
    fn add(i: usize, depth: usize, parent: &[Option<usize>], out: &mut Vec<(usize, usize)>) {
        out.push((i, depth));
        for k in (0..parent.len()).filter(|&k| parent[k] == Some(i)) {
            add(k, depth + 1, parent, out);
        }
    }
    for i in (0..changes.len()).filter(|&i| parent[i].is_none()) {
        add(i, 0, &parent, &mut out);
    }
    out
}

fn grew_rows(changes: &[diskspace::Change]) -> Vec<Row> {
    let top = changes.iter().map(|c| c.change.unsigned_abs()).max().unwrap_or(1).max(1) as f32;
    nested(changes)
        .into_iter()
        .map(|(i, indent)| {
            let c = &changes[i];
            let (name, parent) = match c.rel.rfind('\\') {
                Some(i) => (c.rel[i + 1..].to_string(), c.rel[..i].to_string()),
                None => (c.rel.clone(), String::new()),
            };
            let up = c.change > 0;
            let color = if up { GREW } else { SHRANK };
            let sign = if up { "+" } else { "\u{2212}" };
            Row {
                name,
                sub: if parent.is_empty() { "On the drive itself".into() } else { parent },
                part: c.change.unsigned_abs() as f32 / top,
                color,
                size: format!("{sign}{}", folder::format_size(c.change.unsigned_abs())),
                rel: c.rel.clone(),
                indent,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn what_grew_shows_plus_and_minus() {
        let rows = grew_rows(&[diskspace::Change { rel: "Users\\me\\Videos".into(), change: 160 * GB as i64 }, diskspace::Change { rel: "Games".into(), change: -(20 * GB as i64) }]);
        assert_eq!(rows[0].name, "Videos");
        assert_eq!(rows[0].sub, "Users\\me");
        assert!(rows[0].size.starts_with('+'));
        assert!(rows[1].size.starts_with('\u{2212}'));
        assert_eq!(rows[1].sub, "On the drive itself");
    }

    fn change(rel: &str, gb: i64) -> diskspace::Change {
        diskspace::Change { rel: rel.into(), change: gb * GB as i64 }
    }

    /// Changes' rows as "name, pushed in how far" (and they come biggest first, as grew() gives them).
    fn shown(changes: &[diskspace::Change]) -> Vec<(String, usize)> {
        grew_rows(changes).into_iter().map(|r| (r.name, r.indent)).collect()
    }

    fn owned(rows: &[(&str, usize)]) -> Vec<(String, usize)> {
        rows.iter().map(|&(n, i)| (n.to_string(), i)).collect()
    }

    #[test]
    fn a_folder_inside_a_listed_one_sits_under_it_pushed_in() {
        // Games +10 and Games\Steam +5 used to be two lines of their own, with Videos between them.
        let changes = [change("Games", 10), change("Users\\me\\Videos", 8), change("Games\\Steam", 5), change("Temp", 3), change("Games\\Epic", 2)];
        assert_eq!(shown(&changes), owned(&[("Games", 0), ("Steam", 1), ("Epic", 1), ("Videos", 0), ("Temp", 0)]));
        // Every folder still shows once, and a click opens the same folder as before.
        let rows = grew_rows(&changes);
        assert_eq!(rows.len(), changes.len());
        assert_eq!(rows[1].rel, "Games\\Steam");
        assert_eq!((rows[1].sub.as_str(), rows[1].size.as_str()), ("Games", "+5.0 GB"));
        // Bars still compare with the biggest change.
        assert_eq!((rows[0].part, rows[1].part), (1.0, 0.5));
    }

    #[test]
    fn a_folder_whose_parent_isnt_listed_stays_at_the_left() {
        // Users isn't listed, so Users\me\Videos has nothing to sit under.
        assert_eq!(shown(&[change("Users\\me\\Videos", 8), change("Games", 4)]), owned(&[("Videos", 0), ("Games", 0)]));
        // A name that only starts the same isn't inside it.
        assert_eq!(shown(&[change("Games", 4), change("Games2", 3), change("Games old\\x", 2)]), owned(&[("Games", 0), ("Games2", 0), ("x", 0)]));
        assert!(shown(&[]).is_empty());
    }

    #[test]
    fn deep_chains_step_in_once_a_level_under_the_nearest_listed_folder() {
        let changes = [change("a", 9), change("a\\b\\c\\d", 7), change("a\\b", 6), change("x", 5), change("a\\b\\c\\d\\e", 4), change("a\\b\\c", 3)];
        // a\b\c\d is under a\b\c (its nearest listed folder), though it changed more.
        assert_eq!(shown(&changes), owned(&[("a", 0), ("b", 1), ("c", 2), ("d", 3), ("e", 4), ("x", 0)]));
        // Very deep: pushed in no further than MAX_INDENT steps when drawn, every one still listed.
        let deep: Vec<diskspace::Change> = (1..=12).map(|n| change(&vec!["f"; n].join("\\"), 20 - n as i64)).collect();
        let rows = shown(&deep);
        assert_eq!(rows.len(), 12);
        assert_eq!(rows.iter().map(|r| r.1).collect::<Vec<_>>(), (0..12).collect::<Vec<_>>());
        assert!(rows[11].1.min(MAX_INDENT) as f32 * INDENT < 200.0);
    }

    #[test]
    fn equal_and_shrinking_changes_keep_their_order_under_their_folder() {
        // As grew() sorts them: by how much changed (either way), then by name.
        let changes = [change("Games", -12), change("Games\\b", -5), change("Users", 5), change("Games\\a", 3), change("Games\\c", 3)];
        assert_eq!(shown(&changes), owned(&[("Games", 0), ("b", 1), ("a", 1), ("c", 1), ("Users", 0)]));
        let rows = grew_rows(&changes);
        assert!(rows[0].size.starts_with('\u{2212}') && rows[1].size.starts_with('\u{2212}') && rows[2].size.starts_with('+'));
        // A folder that's gone is remembered in lower case: it still sits under its folder.
        assert_eq!(shown(&[change("Games", -9), change("games\\old game", -8)]), owned(&[("Games", 0), ("old game", 1)]));
        // Odd names.
        assert_eq!(shown(&[change("\u{130}stanbul \u{1f389}", 4), change("\u{130}stanbul \u{1f389}\\#1 a\u{f1}o", 2)]), owned(&[("\u{130}stanbul \u{1f389}", 0), ("#1 a\u{f1}o", 1)]));
    }
}
