//! The sidebar on the left: a row that shows the open workspace and lists them all (app/workspaces.rs),
//! then "Quick access" (Home, Desktop, Documents, Downloads, Pictures, Music and
//! Videos), "Pinned" (folders you pinned), "This PC" (the drives, each with a thin red bar showing
//! how full it is, and Network), "Cloud and Linux" (OneDrive, Ubuntu...: only on a PC that has them)
//! and "Tags" (a row for each colour in use). The Recycle Bin and Settings sit below a thin line at
//! the bottom and never scroll away.
//!
//! What it does: hover highlights; the place you're in is marked (or the closest place that holds
//! it: Documents while you're in Documents\Projects, like Explorer); click goes there, middle-click
//! opens it in a new tab, right-click gives a menu; clicking a heading folds its group (the arrow
//! that says so shows only under the mouse), except on the words "This PC", which show all drives;
//! smooth wheel scrolling and a thin scrollbar when it doesn't fit.
//!
//! A skin with `sidebar-style: panels` puts each group in a rounded panel of its own,
//! its heading in a header bar along the panel's top, the place you're in a rounded bar.
//!
//! Quick access places can be taken out (right-click > Remove from Quick access) and brought back
//! (right-click > Show in Quick access ›). Pinned folders (Ctrl+D, "Pin to sidebar", or dropped on
//! "Pinned") can be renamed - only the name shown here, in a name box over the row - moved up or
//! down (also by dragging) and unpinned. Quick access places can be dragged into a new order too.
//! All of it is kept in the settings (app/places.rs).
//!
//! How wide it is: as the skin says, or as the person dragged its right edge ([`width`]; window.rs
//! has the mouse there, as the edge is the gap beside the sidebar).
//!
//! Icons: simple one-colour ones (sideicons.rs), unless the skin asks for Windows' own
//! (`sidebar-icons: windows`) or has an older Windows' (`icons`).
//! Each place's real Windows icon is looked up on a background thread - asking a sleeping
//! DVD drive or a lost network drive for its icon can take seconds, and the window must never wait
//! for that. The icons go into the shared icon cache when they arrive (so This PC in the file list
//! gets the drive icons for free); until then a folder shows the plain folder icon and a drive a
//! small drawn one. Pinned folders show the plain folder icon (a pin on a sleeping server must not
//! hold up the others), and the Recycle Bin its own, full or empty.
//!
//! The drive list itself (names, sizes) comes from `app.drives`, which app.rs reads in the
//! background at start, on refresh (F5) and when a drive comes or goes (WM_DEVICECHANGE).

pub mod eject;
pub mod extraplaces;
pub mod sideicons;

use std::collections::HashMap;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer, SystemParametersInfoW, SPI_GETWHEELSCROLLLINES, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS};

use crate::app::workspaces;
use crate::app::{can_pin, AppState};
use crate::folder::Drive;
use crate::icons::{self, IconId, Icons, LoadedIcon};
use crate::skin::parts::{DriveBars, EjectButton, Headings, HoverLook, SelectLook, P};
use crate::home::recent;
use crate::settings::{HomePage, SIDEBAR_WIDTHS};
use crate::fileops::recycle;
use crate::list::{paint_scrollbar, ThumbState};
use crate::render::{Renderer, TextStyle};
use crate::shell::{self, ComGuard, KnownFolder};
use crate::kit::textbox::{TextBox, TextEvent, TextEventKind};
use crate::retro::eraicons::{self, Role};
use sideicons::Glyph;
use crate::tags::{self, Tag};
use crate::theme::{size, Color, IconSet, SidebarStyle, Theme};
use crate::ui::{Anim, Command, Component, Ctx, DropTarget, Effect, Menu, MenuItem, MouseButton, MouseEvent, Point, Rect};

/// A heading's height: the same as the file list's column titles, so "Quick access" and "Name"
/// sit on one line.
const HEADING_H: f32 = size::HEADER_H;
/// Extra room above every heading but the first, between the groups.
const GROUP_GAP: f32 = 6.0;
/// Room after the last row, so it doesn't touch the status bar when scrolled to the end.
const BOTTOM_PAD: f32 = 6.0;
/// The bottom block (Recycle Bin, Settings): the line over it, and the room above and below its rows.
const FIXED_LINE: f32 = 1.0;
const FIXED_PAD: f32 = 4.0;
/// A heading's arrow: how far its middle is from the row's right end.
const ARROW_IN: f32 = 16.0;
/// How far past the words "This PC" a click still shows all drives rather than folding.
const WORDS_PAD: f32 = 6.0;
/// An icon that stands out from what's behind it less than this (see `tags::contrast`) is drawn in
/// the colour of the name beside it.
const FAINT_BELOW: f32 = 1.6;
/// Where icons and headings start, from the sidebar's left edge (the red selection edge sits before it).
const PAD_LEFT: f32 = 16.0;
/// Between an icon and its name.
const ICON_GAP: f32 = 8.0;
/// Kept free on the right of names and usage bars.
const PAD_RIGHT: f32 = 12.0;
/// The usage bar under a drive's name: its thickness and its distance from the row's bottom.
const BAR_H: f32 = 3.0;
const BAR_BOTTOM: f32 = 4.0;
/// With `drive-bars: full`, a drive shows its usage bar once it is this full.
const FULL_AT: f32 = 0.9;
/// 98 / 2000: the usage bar is a sunken progress bar this tall.
const CLASSIC_BAR_H: f32 = 9.0;
/// How much of a drive row the name gets (the rest holds the bar).
const DRIVE_TEXT_H: f32 = size::ROW_H - 8.0;
/// The eject button at the end of a USB drive's or a disc's line: how wide it is, and its icon.
const EJECT_W: f32 = 22.0;
const EJECT_ICON: f32 = 14.0;
/// The space between a drive's name and its 98 / 2000 progress bar.
const CLASSIC_BAR_GAP: f32 = 1.0;
/// `sidebar-style: panels`: the space around and between the panels, their header bars' height,
/// the room inside a panel around its rows, where icons start in a row, and how much taller a
/// drive's row is (for a thicker usage bar with an edge).
const PANEL_MARGIN: f32 = 8.0;
const PANEL_HEADER_H: f32 = 26.0;
const PANEL_PAD: f32 = 4.0;
const PANEL_ROW_PAD: f32 = 8.0;
const PANEL_DRIVE_EXTRA: f32 = 6.0;
const PANEL_BAR_H: f32 = 7.0;
/// Where a panel's title starts in its header bar.
const PANEL_TITLE_IN: f32 = 10.0;
/// How long a wheel scroll glides, in seconds (the same as the file list).
const SCROLL_TIME: f64 = 0.12;
/// How far into the glide the first frame starts, so a wheel notch answers at once.
const FRAME_HEAD_START: f64 = 0.008;
/// The window timer that repeats a held scroll bar arrow or track (an older Windows); window.rs
/// hands it to [`Sidebar::repeat_due`].
pub const BAR_REPEAT_TIMER: usize = 12;
/// The window timer that shows a cut name's whole name once the mouse has rested on it; window.rs
/// hands it to [`Sidebar::tip_due`].
pub const TIP_TIMER: usize = 14;

/// The pinned folders' name box (text boxes 500-599 belong to the sidebar).
const PIN_NAME_BOX: u16 = 500;

/// The Recycle Bin's id among the places that can be hidden ("HiddenPlaces"), and the workspaces row's.
const BIN_ID: &str = "recycle";
const WORKSPACES_ID: &str = "workspaces";
/// The dot on the workspaces row when the open one isn't as it was saved: how wide it is.
const DOT: f32 = 6.0;

const MENU_PLACE: u32 = 1;
const PICK_OPEN: u32 = 1;
const PICK_NEW_TAB: u32 = 2;
const PICK_COPY_PATH: u32 = 3;
const PICK_EXPLORER: u32 = 4;
const PICK_TERMINAL: u32 = 5;
const PICK_PROPERTIES: u32 = 6;
const PICK_PIN: u32 = 7;
const PICK_RENAME_PIN: u32 = 8;
const PICK_MOVE_UP: u32 = 9;
const PICK_MOVE_DOWN: u32 = 10;
const PICK_UNPIN: u32 = 11;
const PICK_REMOVE_PLACE: u32 = 12;
const PICK_EMPTY_BIN: u32 = 13;
const PICK_PIN_HERE: u32 = 14;
const PICK_DISK_SPACE: u32 = 15;
const PICK_HIDE_WORKSPACES: u32 = 16;
const PICK_SHOW_WORKSPACES: u32 = 17;
/// Settings' own right-click menu: what the Settings window doesn't have, the skin editor and
/// Folder rules a click away, its About page, and Exit.
const PICK_SETTINGS: u32 = 20;
const PICK_SKINS: u32 = 21;
const PICK_RULES: u32 = 22;
const PICK_ABOUT: u32 = 23;
const PICK_EXIT: u32 = 24;
/// "Show in Quick access ›": this plus the place's number in `quick_places`.
const PICK_SHOW_PLACE: u32 = 100;

/// What a line of the sidebar is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Item {
    /// The open workspace's name (or "Workspaces"), first of all: a click lists them.
    Workspaces,
    /// "Quick access" (just a title).
    QuickHeading,
    /// One of the user's folders: an index into `Sidebar::known`.
    Known(usize),
    /// The Recycle Bin, in the bottom block.
    Bin,
    /// "Settings", under it.
    Settings,
    /// "Right-click to bring items back", when every Quick access place was removed.
    QuickHint,
    /// "Pinned" (a title; folders dropped on it are pinned).
    PinnedHeading,
    /// A pinned folder: an index into `app.settings.pinned`.
    Pin(usize),
    /// "Ctrl+D or drop folders here" (with Pin to sidebar's keys now), while nothing is pinned.
    PinHint,
    /// "This PC": clicking the words shows all drives.
    PcHeading,
    /// A drive: an index into `app.drives`.
    Drive(usize),
    /// "Network", after the drives.
    Network,
    /// "Cloud and Linux" (only when there are any).
    CloudHeading,
    /// A cloud or Linux folder: an index into `app.extras`.
    Extra(usize),
    /// "Tags" (only while something is tagged).
    TagsHeading,
    /// A colour in use: its row shows everything tagged with it.
    Tagged(Tag),
}

impl Item {
    /// A heading's id in the settings ("FoldedHeadings") and its title; None for the other lines.
    fn heading(self) -> Option<(&'static str, &'static str)> {
        match self {
            Item::QuickHeading => Some(("quick", "Quick access")),
            Item::PinnedHeading => Some(("pinned", "Pinned")),
            Item::PcHeading => Some(("pc", "This PC")),
            Item::CloudHeading => Some(("cloud", "Cloud and Linux")),
            Item::TagsHeading => Some(("tags", "Tags")),
            _ => None,
        }
    }

    /// Whether it's in the block at the bottom, which doesn't scroll.
    fn fixed(self) -> bool {
        matches!(self, Item::Bin | Item::Settings)
    }
}

/// A line of the sidebar and where it sits, measured from the top of the (unscrolled) content - or,
/// in the bottom block, from the sidebar's top.
#[derive(Clone, Copy, Debug)]
struct Placed {
    item: Item,
    top: f32,
    h: f32,
}

/// What the open right-click menu is about.
#[derive(Clone, Debug)]
struct MenuFor {
    item: Item,
    /// Where the line goes ("" = This PC), if anywhere.
    path: Option<String>,
}

/// A pinned folder or a Quick access place pressed with the left button: a click opens it when the
/// button comes up; moved up or down past a few DIPs, it's dragged to a new place in its own group
/// ("Pinned" or "Quick access") instead.
#[derive(Clone, Debug)]
struct PinPress {
    path: String,
    /// A Quick access place (its id: "documents", "music"...), not a pinned folder.
    quick: Option<String>,
    /// Where the button went down (window DIPs).
    at: Point,
    /// Being dragged; `to`: the place it would go (0 = first).
    moving: bool,
    to: usize,
}

/// How far a pressed pinned folder moves (DIPs) before it's dragged rather than clicked.
const PIN_DRAG_DISTANCE: f32 = 5.0;

/// A pinned folder whose name is being edited.
struct Renaming {
    path: String,
}

pub struct Sidebar {
    rect: Rect,
    known: Vec<KnownFolder>,
    /// The lines, rebuilt from `known`, the settings and `app.drives` before each use (a few dozen at
    /// most, so it's free).
    items: Vec<Placed>,
    /// Height of all the lines that scroll.
    content_h: f32,
    /// Height of the bottom block, its line included.
    fixed_h: f32,
    /// Where the mouse is (None when it's elsewhere).
    mouse: Option<Point>,
    /// The line under the mouse when we last looked (to repaint only when it changes).
    hover: Option<usize>,
    /// How wide the words "This PC" were when last drawn, and whether the mouse was over them.
    pc_words: f32,
    over_words: bool,
    /// Whether the mouse was over the scrollbar when we last looked.
    over_track: bool,
    /// Scrolled this far down, in DIPs.
    scroll: f32,
    anim: Anim,
    /// Dragging the scrollbar thumb: where on the thumb it was taken.
    drag: Option<f32>,
    wheel_lines: f32,
    /// What the open right-click menu is about.
    menu_for: Option<MenuFor>,
    icons: IconLoader,
    /// The main window and its scale, from the last layout (for the name box).
    hwnd: HWND,
    scale: f32,
    /// The pinned folder being renamed, and the name box (made the first time it's needed).
    renaming: Option<Renaming>,
    name_box: Option<TextBox>,
    /// Where the name box was put last (None: hidden), so it only moves when its row does.
    name_box_at: Option<Rect>,
    /// Where something dragged would be dropped (window/drag.rs): that place, the Recycle Bin or
    /// "Pinned" is outlined in red.
    drop_at: Option<DropTarget>,
    /// The skin's `sidebar-style: panels`, and its scrollbar's thickness and the space beside it
    /// (taken in `rebuild`).
    panels: bool,
    bar_w: f32,
    bar_margin: f32,
    /// How long the scroll bar's arrow buttons are (an older Windows; 0 otherwise), and the one
    /// held down.
    arrows: f32,
    repeat: crate::retro::retroctl::Repeat,
    /// How tall a line is, from the skin (`sidebar-row-height`).
    row_h: f32,
    /// The skin's sidebar settings (parts.rs): the icons' size, the space before them, the
    /// headings, the drives' usage bars (thickness, when shown) and the text size (added).
    icon: f32,
    indent: f32,
    /// Room before the rows' boxes (the skin's sidebar-margin; the sidebar's panels have their own).
    margin: f32,
    headings: Headings,
    drive_bar_h: f32,
    /// With panels: the drives' bar thickness (the skin's drive-bar-height, else PANEL_BAR_H).
    panel_bar_h: f32,
    drive_bars: DriveBars,
    /// The skin's `eject-button`; whether the mouse was over one when we last looked, and the drive
    /// whose button is held down (it ejects when the button comes up on it).
    eject_button: EjectButton,
    over_eject: bool,
    eject_press: Option<String>,
    text: f32,
    /// The skin's `sidebar-scrollbar-show: using` (see `list::bar_in_use`).
    bars_while_used: bool,
    /// The skin's `sidebar-scrollbar-show: never`.
    bars_hidden: bool,
    /// A whole name over a cut one (as in the list): whether it shows for the line under the mouse,
    /// and, from the last frame, that line's whole name and where its cut name is.
    tip_shown: bool,
    tip_here: Option<(usize, String, Rect)>,
    /// A pinned folder pressed, or being dragged to a new place.
    pin_press: Option<PinPress>,
}

impl Default for Sidebar {
    fn default() -> Self {
        Self::new()
    }
}

impl Sidebar {
    pub fn new() -> Sidebar {
        let mut lines: u32 = 3;
        // SAFETY: writes one u32 into `lines`.
        unsafe {
            let _ = SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, Some(&mut lines as *mut u32 as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        }
        let known = shell::known_folders();
        let mut icons = IconLoader::new();
        // Start on the folders' icons right away, while the window is still being made: they're
        // usually in before the first frame. Home's page has its own, for when Home opens it.
        icons.ask(known.iter().map(|k| (k.path.as_str(), "")).chain(std::iter::once((recent::LOCATION, ""))));
        Sidebar {
            rect: Rect::default(),
            known,
            items: Vec::new(),
            content_h: 0.0,
            fixed_h: 0.0,
            mouse: None,
            hover: None,
            pc_words: 60.0,
            over_words: false,
            over_track: false,
            scroll: 0.0,
            anim: Anim::default(),
            drag: None,
            // "One screen per notch" comes back as u32::MAX; the sidebar is short, so a few rows do.
            wheel_lines: if lines == u32::MAX { 6.0 } else { lines.clamp(1, 20) as f32 },
            menu_for: None,
            icons,
            hwnd: HWND::default(),
            scale: 1.0,
            renaming: None,
            name_box: None,
            name_box_at: None,
            drop_at: None,
            panels: false,
            bar_w: size::SCROLLBAR_W,
            bar_margin: size::SCROLLBAR_MARGIN,
            arrows: 0.0,
            repeat: crate::retro::retroctl::Repeat::default(),
            row_h: size::ROW_H,
            icon: size::ICON,
            indent: PAD_LEFT,
            margin: 0.0,
            headings: Headings::Shown,
            drive_bar_h: BAR_H,
            panel_bar_h: PANEL_BAR_H,
            drive_bars: DriveBars::Always,
            eject_button: EjectButton::Always,
            over_eject: false,
            eject_press: None,
            text: 0.0,
            bars_while_used: false,
            bars_hidden: false,
            tip_shown: false,
            tip_here: None,
            pin_press: None,
        }
    }

    /// The places that can be hidden, as (id, name, path): the user's folders (by their ids: "home",
    /// "desktop"...) and the Recycle Bin, last.
    fn quick_places(&self) -> Vec<(String, &str, &str)> {
        let mut all: Vec<(String, &str, &str)> = self.known.iter().map(|k| (k.name.to_lowercase(), k.name, k.path.as_str())).collect();
        all.push((BIN_ID.to_string(), recycle::NAME, recycle::LOCATION));
        all
    }

    /// A Quick access place's id ("home", "documents"...).
    fn quick_id(&self, item: Item) -> String {
        match item {
            Item::Known(i) => self.known.get(i).map(|k| k.name.to_lowercase()).unwrap_or_default(),
            _ => String::new(),
        }
    }

    /// Every Quick access place (shown or not) in the order the user dragged them into; places never
    /// dragged keep Glint's own order, after the dragged ones.
    fn quick_order(&self, app: &AppState) -> Vec<Item> {
        let mut all: Vec<Item> = (0..self.known.len()).map(Item::Known).collect();
        all.sort_by_key(|&item| app.place_rank(&self.quick_id(item)));
        all
    }

    /// Lays the lines out again (the drives, pins or hidden places may have changed since last time).
    fn rebuild(&mut self, app: &AppState) {
        self.panels = app.theme.sidebar_style == SidebarStyle::Panels;
        self.bar_w = app.theme.scrollbar_w;
        self.bar_margin = app.theme.scrollbar_margin();
        self.arrows = crate::retro::retroctl::arrows(&app.theme);
        self.row_h = app.theme.sidebar_row_h;
        let parts = &app.theme.parts;
        self.icon = parts.num(P::SidebarIcon);
        self.indent = parts.num(P::SidebarIndent);
        self.margin = parts.num(P::SidebarMargin);
        self.headings = parts.sidebar_headings();
        self.drive_bar_h = parts.num(P::DriveBarH);
        self.panel_bar_h = parts.get(P::DriveBarH).unwrap_or(PANEL_BAR_H);
        self.drive_bars = parts.drive_bars();
        self.eject_button = parts.eject_button();
        self.text = parts.num(P::SidebarText);
        self.bars_while_used = parts.sidebar_scrollbar_while_used();
        self.bars_hidden = parts.sidebar_scrollbar_hidden();
        // Above the first heading, after a heading, between the groups, and after the last line.
        let (top, heading_h, first, between, end) = if self.panels {
            (PANEL_MARGIN, PANEL_HEADER_H, PANEL_PAD, PANEL_PAD + PANEL_MARGIN, PANEL_PAD + PANEL_MARGIN)
        } else {
            (0.0, HEADING_H, 0.0, GROUP_GAP, BOTTOM_PAD)
        };
        // Hidden headings take no room (they stay in the list, so dropping and the groups work).
        let heading_h = if self.headings == Headings::Hidden { 0.0 } else { heading_h };
        // 98 / 2000: a little taller, for the progress bar under the name (`classic_usage`).
        let drive_h = if self.panels {
            // (A thicker bar than the panels' own makes the row taller by the difference.)
            self.row_h + PANEL_DRIVE_EXTRA + (self.panel_bar_h - PANEL_BAR_H).max(0.0)
        } else if app.theme.era.classic() {
            self.drive_text_h() + CLASSIC_BAR_GAP + CLASSIC_BAR_H + BAR_BOTTOM
        } else {
            self.row_h.max(self.drive_text_h() + 1.0 + self.drive_bar_h + BAR_BOTTOM)
        };
        let row_h = self.row_h;
        let mut y = 0.0;
        let mut push = |items: &mut Vec<Placed>, item: Item, gap: f32, h: f32| {
            items.push(Placed { item, top: y + gap, h });
            y += gap + h;
        };
        // A folded group is its heading alone. (With the headings hidden nothing could unfold it, so
        // everything shows.)
        // The workspaces row, with panels in a small panel of its own.
        let workspaces = !app.is_place_hidden(WORKSPACES_ID);
        let open = |heading: Item| self.headings == Headings::Hidden || !heading.heading().is_some_and(|(id, _)| app.is_heading_folded(id));
        let mut items = Vec::with_capacity(self.known.len() + app.settings.pinned.len() + app.drives.len() + 16);
        if workspaces {
            // (98 / 2000: a little below the sunken edge.)
            let above = if self.panels {
                top + PANEL_PAD
            } else if app.theme.era.classic() {
                4.0
            } else if parts.hover_look() == HoverLook::Outline {
                corner_room(&app.theme, row_h)
            } else {
                0.0
            };
            push(&mut items, Item::Workspaces, above, row_h);
        }
        push(&mut items, Item::QuickHeading, if workspaces { between } else { top }, heading_h);
        if open(Item::QuickHeading) {
            let mut rows = self.quick_order(app);
            rows.retain(|&item| !app.is_place_hidden(&self.quick_id(item)));
            if rows.is_empty() {
                rows.push(Item::QuickHint);
            }
            for (k, item) in rows.into_iter().enumerate() {
                push(&mut items, item, if k == 0 { first } else { 0.0 }, row_h);
            }
        }
        push(&mut items, Item::PinnedHeading, between, heading_h);
        if open(Item::PinnedHeading) {
            for i in 0..app.settings.pinned.len() {
                push(&mut items, Item::Pin(i), if i == 0 { first } else { 0.0 }, row_h);
            }
            if app.settings.pinned.is_empty() {
                push(&mut items, Item::PinHint, first, row_h);
            }
        }
        push(&mut items, Item::PcHeading, between, heading_h);
        if open(Item::PcHeading) {
            for i in 0..app.drives.len() {
                push(&mut items, Item::Drive(i), if i == 0 { first } else { 0.0 }, drive_h);
            }
            push(&mut items, Item::Network, if app.drives.is_empty() { first } else { 0.0 }, row_h);
        }
        if !app.extras.is_empty() {
            push(&mut items, Item::CloudHeading, between, heading_h);
            if open(Item::CloudHeading) {
                for i in 0..app.extras.len() {
                    push(&mut items, Item::Extra(i), if i == 0 { first } else { 0.0 }, row_h);
                }
            }
        }
        for (k, tag) in app.tags.in_use().enumerate() {
            if k == 0 {
                push(&mut items, Item::TagsHeading, between, heading_h);
            }
            if open(Item::TagsHeading) {
                push(&mut items, Item::Tagged(tag), if k == 0 { first } else { 0.0 }, row_h);
            }
        }
        self.content_h = y + end;
        // The bottom block, measured up from the sidebar's bottom: its line, then (with panels, in a
        // panel of its own) the Recycle Bin, unless it was hidden, and Settings.
        let around = if self.panels { PANEL_MARGIN + PANEL_PAD } else { FIXED_PAD };
        let rows = [Item::Bin, Item::Settings];
        let rows = &rows[app.is_place_hidden(BIN_ID) as usize..];
        // (Below Settings, an outline keeps clear of the sidebar's round corners too.)
        let outlined = !self.panels && (parts.hover_look() == HoverLook::Outline || parts.select_look() == SelectLook::Outline);
        let below = if outlined { around.max(corner_room(&app.theme, row_h)) } else { around };
        self.fixed_h = FIXED_LINE + around + below + rows.len() as f32 * row_h;
        let from = self.rect.h - below - rows.len() as f32 * row_h;
        items.extend(rows.iter().enumerate().map(|(k, &item)| Placed { item, top: from + k as f32 * row_h, h: row_h }));
        self.items = items;
        self.scroll = self.scroll.clamp(0.0, self.max_scroll());
    }

    /// Where the lines that scroll show: the sidebar without the block at its bottom.
    fn view(&self) -> Rect {
        Rect::new(self.rect.x, self.rect.y, self.rect.w, (self.rect.h - self.fixed_h).max(0.0))
    }

    /// Where a line's top is now, in window DIPs.
    fn top_of(&self, placed: &Placed) -> f32 {
        self.rect.y + placed.top - if placed.item.fixed() { 0.0 } else { self.scroll }
    }

    /// With panels: each group's panel, from the top of its heading to below its last line
    /// (measured as `Placed::top` is). (The bottom block's panel isn't one of them.)
    fn panel_spans(&self) -> Vec<(f32, f32)> {
        let mut spans: Vec<(f32, f32)> = Vec::new();
        for placed in self.items.iter().filter(|p| !p.item.fixed()) {
            let bottom = placed.top + placed.h + PANEL_PAD;
            if Self::is_heading(placed.item) {
                spans.push((placed.top, bottom));
            } else if let Some(span) = spans.last_mut() {
                span.1 = bottom;
            } else {
                spans.push((placed.top - PANEL_PAD, bottom)); // (the workspaces row has no heading)
            }
        }
        spans
    }

    /// Whether a line is a heading.
    fn is_heading(item: Item) -> bool {
        item.heading().is_some()
    }

    /// Whether `p` is on the words of the "This PC" heading (a click there shows all drives; beside
    /// them it folds the group).
    fn on_pc_words(&self, p: Point) -> bool {
        self.item_at(p).is_some_and(|i| self.items[i].item == Item::PcHeading) && p.x < self.heading_x(self.line_rect(Item::PcHeading, 0.0, 0.0)) + self.pc_words + WORDS_PAD
    }

    /// Where a heading's title starts in its row.
    fn heading_x(&self, row: Rect) -> f32 {
        row.x + if self.panels { PANEL_TITLE_IN } else { self.indent }
    }

    /// A click on a heading folds its group or unfolds it. The lines move: what's under the mouse is
    /// looked for again.
    fn fold(&mut self, id: &str, app: &mut AppState) -> Effect {
        app.toggle_heading(id);
        self.anim.stop();
        self.rebuild(app);
        self.hover = None;
        let _ = self.update_hover();
        Effect::Redraw
    }

    /// Where the panels sit across: their left edge and width (clear of the scrollbar).
    fn panel_across(&self) -> (f32, f32) {
        let lane = if self.track().is_some() { self.bar_w + 2.0 * self.bar_margin } else { 0.0 };
        (self.rect.x + PANEL_MARGIN, (self.rect.w - 2.0 * PANEL_MARGIN - lane).max(0.0))
    }

    /// A line's rectangle, `y` DIPs from the window's top: the sidebar's whole width, or with
    /// panels, inside its panel (a heading as wide as the panel, a row a little in from its sides).
    fn line_rect(&self, item: Item, y: f32, h: f32) -> Rect {
        if !self.panels {
            // Clear of the scrollbar's lane, so a row's box never shows under or beside the bar.
            let lane = if self.track().is_some() { self.bar_w + 2.0 * self.bar_margin } else { 0.0 };
            // (The skin's sidebar-margin keeps a row's box off the window's edge.)
            return Rect::new(self.rect.x + self.margin, y, (self.rect.w - self.margin - lane).max(0.0), h);
        }
        let (x, w) = self.panel_across();
        let inset = if Self::is_heading(item) { 0.0 } else { PANEL_PAD };
        Rect::new(x + inset, y, (w - 2.0 * inset).max(0.0), h)
    }

    /// A heading's title as the skin's sidebar-headings writes it (in capitals or as it is).
    fn heading(&self, title: &str) -> String {
        if self.headings == Headings::Capitals {
            title.to_uppercase()
        } else {
            title.to_string()
        }
    }

    /// Where icons (and hints) start in a row, from its left edge.
    fn pad_left(&self) -> f32 {
        if self.panels {
            PANEL_ROW_PAD
        } else {
            self.indent
        }
    }

    /// Where a line takes you: a folder or drive root, "" for This PC, the Recycle Bin's path, None
    /// for a plain title or hint.
    fn path_of<'a>(&'a self, item: Item, app: &'a AppState) -> Option<&'a str> {
        match item {
            Item::QuickHeading | Item::QuickHint | Item::PinnedHeading | Item::PinHint | Item::CloudHeading | Item::TagsHeading | Item::Settings | Item::Workspaces => None,
            Item::Known(i) if app.settings.home == HomePage::Page && self.known.get(i).is_some_and(|k| k.name == "Home") => Some(recent::LOCATION),
            Item::Known(i) => self.known.get(i).map(|k| k.path.as_str()),
            Item::Bin => Some(recycle::LOCATION),
            Item::Pin(i) => app.settings.pinned.get(i).map(String::as_str),
            Item::PcHeading => Some(""),
            Item::Drive(i) => app.drives.get(i).map(|d| d.root.as_str()),
            Item::Network => Some(extraplaces::NETWORK),
            Item::Extra(i) => app.extras.get(i).map(|e| e.path.as_str()),
            Item::Tagged(tag) => Some(tag_path(tag)),
        }
    }

    /// How far the lines can scroll. When only the empty room after the last one doesn't fit, not at
    /// all: a few DIPs of scrolling would show nothing new and cut the top off the first row's box.
    fn max_scroll(&self) -> f32 {
        let spare = if self.panels { PANEL_MARGIN } else { BOTTOM_PAD };
        let over = self.content_h - self.view().h;
        if over <= spare { 0.0 } else { over }
    }

    /// How far a scroll bar arrow moves the sidebar: a line.
    fn line_h(&self) -> f32 {
        self.row_h
    }

    /// How tall a drive's name is, above its usage bar: a whole row in 98 / 2000's short rows.
    fn drive_text_h(&self) -> f32 {
        (self.row_h - 8.0).max(self.row_h.min(16.0)).min(DRIVE_TEXT_H)
    }

    /// The line under a point (an index into `items`), None over a gap, the scrollbar or outside.
    fn item_at(&self, p: Point) -> Option<usize> {
        if !self.rect.contains(p) || self.on_track(p) {
            return None;
        }
        let fixed = !self.view().contains(p);
        self.items.iter().position(|it| it.item.fixed() == fixed && p.y >= self.top_of(it) && p.y < self.top_of(it) + it.h)
    }

    /// The scrollbar's lane (only when the sidebar is longer than the window).
    fn track(&self) -> Option<Rect> {
        // Clear of an older Windows' arrow buttons at the two ends.
        let along = self.bar_margin + self.arrows;
        (self.max_scroll() > 0.0 && !self.bars_hidden).then(|| {
            Rect::new(self.rect.right() - self.bar_w - self.bar_margin, self.rect.y + along, self.bar_w, (self.view().h - 2.0 * along).max(0.0))
        })
    }

    /// The scrollbar's whole lane (where a skin paints a track behind the thumb).
    fn lane(&self) -> Rect {
        let w = self.bar_w + 2.0 * self.bar_margin;
        Rect::new(self.rect.right() - w, self.rect.y, w, self.view().h)
    }

    /// Whether a point is on the scrollbar (a little wider than drawn, so it's easy to hit).
    fn on_track(&self, p: Point) -> bool {
        self.track().is_some_and(|t| t.inset(-3.0, 0.0).contains(p))
    }

    fn thumb(&self) -> Option<Rect> {
        let track = self.track()?;
        let max = self.max_scroll();
        let h = (track.h * self.view().h / self.content_h).clamp(24.0_f32.min(track.h), track.h);
        let y = track.y + (track.h - h) * (self.scroll / max).clamp(0.0, 1.0);
        Some(Rect::new(track.x, y, track.w, h))
    }

    /// Glide the scroll position to `target`.
    fn scroll_to(&mut self, target: f32, now: f64) -> Effect {
        let target = target.clamp(0.0, self.max_scroll());
        self.anim.go(self.scroll, target, now - FRAME_HEAD_START, SCROLL_TIME);
        Effect::Animate
    }

    /// Where the scroll position is heading (where it is, when not gliding).
    fn scroll_target(&self) -> f32 {
        if self.anim.running() {
            self.anim.target()
        } else {
            self.scroll
        }
    }

    /// The mouse went down on an older Windows' scroll bar arrow or track: the first step now, the
    /// next ones on BAR_REPEAT_TIMER while the button is held.
    fn press_bar(&mut self, hold: crate::retro::retroctl::Hold, now: f64) -> Effect {
        let wait = self.repeat.press(hold, now);
        crate::retro::retroctl::repeat_timer(self.hwnd, BAR_REPEAT_TIMER, Some(wait));
        match self.bar_step(hold, now) {
            Effect::None => Effect::Redraw,
            e => e,
        }
    }

    /// One step of a held scroll bar arrow (a line) or track (a page, while the thumb hasn't
    /// reached the mouse).
    fn bar_step(&mut self, hold: crate::retro::retroctl::Hold, now: f64) -> Effect {
        use crate::retro::retroctl::Hold;
        let from = self.scroll_target();
        let line = self.line_h();
        let amount = match hold {
            Hold::Arrow(_) => line,
            Hold::Page(way) => {
                let thumb = self.track().map(|track| {
                    let max = self.max_scroll().max(1.0);
                    let h = (track.h * self.view().h / self.content_h).clamp(24.0_f32.min(track.h), track.h);
                    Rect::new(track.x, track.y + (track.h - h) * (from / max).clamp(0.0, 1.0), track.w, h)
                });
                if !self.mouse.zip(thumb).is_some_and(|(p, t)| crate::retro::retroctl::page_on(self.lane(), t, way, p)) {
                    return Effect::None;
                }
                (self.view().h - line).max(line)
            }
            Hold::None => return Effect::None,
        };
        self.scroll_to(from + hold.way().sign() * amount, now)
    }

    /// BAR_REPEAT_TIMER fired: the held scroll bar arrow or track takes its next step; the timer
    /// stops at the end.
    pub fn repeat_due(&mut self, ctx: &Ctx) -> Effect {
        let room = crate::retro::retroctl::Room::of(self.scroll_target(), self.max_scroll()).toward(self.repeat.hold.way());
        let (hold, steps, next) = self.repeat.fire(room, ctx.now);
        crate::retro::retroctl::repeat_timer(self.hwnd, BAR_REPEAT_TIMER, next);
        let mut effect = Effect::Redraw;
        for _ in 0..steps {
            if let e @ Effect::Animate = self.bar_step(hold, ctx.now) {
                effect = e;
            }
        }
        effect
    }

    /// The place the current tab is in: the place itself, or else the deepest place that holds it
    /// (Downloads while you're in Downloads\Setup, the drive while you're anywhere else on it).
    /// Nothing on This PC.
    fn current_place(&self, app: &AppState) -> Option<Item> {
        if app.on_settings() {
            return Some(Item::Settings); // Settings, open as a tab, is what's on screen
        }
        let path = app.tab().path.as_str();
        if path.is_empty() {
            return None;
        }
        let mut best: Option<(usize, Item)> = None;
        for placed in &self.items {
            let item = placed.item;
            let Some(place) = self.path_of(item, app).filter(|p| !p.is_empty()) else { continue };
            let score = if same_path(place, path) {
                usize::MAX
            } else if is_inside(path, place) {
                place.trim_end_matches('\\').len()
            } else {
                continue;
            };
            if best.is_none_or(|(s, _)| score > s) {
                best = Some((score, item));
            }
        }
        best.map(|(_, item)| item)
    }

    /// Whether a line reacts to the mouse (hints don't).
    fn clickable(item: Item) -> bool {
        !matches!(item, Item::QuickHint | Item::PinHint)
    }

    /// Repaint only if what the mouse is over changed.
    fn update_hover(&mut self) -> Effect {
        let hover = if self.drag.is_some() { None } else { self.mouse.and_then(|p| self.item_at(p)) };
        let hover = hover.filter(|&i| Self::clickable(self.items[i].item));
        let over_track = self.mouse.is_some_and(|p| self.on_track(p));
        let over_words = hover.is_some() && self.mouse.is_some_and(|p| self.on_pc_words(p));
        if hover != self.hover || over_track != self.over_track || over_words != self.over_words {
            if hover != self.hover {
                self.wait_for_tip(hover.is_some());
            }
            self.hover = hover;
            self.over_track = over_track;
            self.over_words = over_words;
            return Effect::Redraw;
        }
        Effect::None
    }

    /// The mouse is on another line (`on`: a line at all): a shown whole name goes, and resting on
    /// the new line starts the wait for its own (TIP_TIMER).
    fn wait_for_tip(&mut self, on: bool) {
        self.tip_shown = false;
        if self.hwnd.is_invalid() {
            return;
        }
        // SAFETY: a one-off timer on our own window.
        unsafe {
            if on && self.renaming.is_none() {
                SetTimer(Some(self.hwnd), TIP_TIMER, crate::list::TIP_WAIT_MS, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TIP_TIMER);
            }
        }
    }

    /// TIP_TIMER ran out (window.rs): the line under the mouse shows its whole name, if it was cut.
    pub fn tip_due(&mut self) -> Effect {
        if self.hover.is_none() || self.tip_shown || self.drag.is_some() {
            return Effect::None;
        }
        self.tip_shown = true;
        if self.tip_here.as_ref().is_some_and(|(i, _, _)| Some(*i) == self.hover) {
            Effect::Redraw
        } else {
            Effect::None
        }
    }

    /// Draws the whole name over a cut one; called by the window after every part is drawn, so the
    /// box can reach past the sidebar over the list (`inside`: the window's body).
    pub fn paint_tip(&self, r: &mut Renderer, theme: &Theme, inside: Rect) {
        let Some((i, text, name)) = self.tip_here.as_ref() else { return };
        if !self.tip_shown || self.hover != Some(*i) || self.drag.is_some() || self.renaming.is_some() {
            return;
        }
        crate::list::paint_tip(r, theme, text, *name, inside, size::FONT + self.text);
    }

    /// Where a pinned folder dragged to height `y` (window DIPs) would go: before the first pinned
    /// folder whose middle is below it (0 = first), or last.
    fn pin_slot(&self, y: f32, quick: bool) -> usize {
        let y = y - self.rect.y + self.scroll;
        let pins: Vec<&Placed> = self.items.iter().filter(|p| Self::in_group(p.item, quick)).collect();
        pins.iter().position(|p| y < p.top + p.h / 2.0).unwrap_or(pins.len())
    }

    /// Where the line showing a dragged pinned folder's new place goes (window DIPs, its middle).
    fn pin_slot_y(&self, to: usize, quick: bool) -> Option<f32> {
        let pins: Vec<&Placed> = self.items.iter().filter(|p| Self::in_group(p.item, quick)).collect();
        let y = match pins.get(to) {
            Some(p) => p.top,
            None => pins.last().map(|p| p.top + p.h)?,
        };
        Some(self.rect.y + y - self.scroll)
    }

    /// Whether a line is one of the lines dragged among: Quick access places (`quick`) or pinned folders.
    fn in_group(item: Item, quick: bool) -> bool {
        if quick {
            matches!(item, Item::Known(_))
        } else {
            matches!(item, Item::Pin(_))
        }
    }

    /// The row of a line on screen (None when there's no such line).
    fn row_of(&self, item: Item) -> Option<Rect> {
        let placed = self.items.iter().find(|p| p.item == item)?;
        Some(self.line_rect(item, self.top_of(placed), placed.h))
    }

    /// Where a line's name starts, and how wide it may be.
    fn name_span(&self, row: Rect) -> (f32, f32) {
        let text_x = row.x + self.pad_left() + self.icon + ICON_GAP;
        // (Rows already keep clear of the scrollbar.)
        let right = if self.panels { row.right() - PANEL_ROW_PAD } else { row.right() - PAD_RIGHT };
        (text_x, (right - text_x).max(0.0))
    }

    /// Whether a drive's usage bar shows, and how full it is: the skin's drive-bars say always, only
    /// when nearly full, or never.
    fn bar_of(&self, drive: &Drive) -> Option<f32> {
        usage(drive).filter(|&used| match self.drive_bars {
            DriveBars::Always => true,
            DriveBars::Full => used >= FULL_AT,
            DriveBars::Never => false,
        })
    }

    /// Where a drive's eject button is, or None when it has none: beside its name, above the usage
    /// bar. `hovered`: the mouse is on the line.
    fn eject_rect(&self, item: Item, row: Rect, hovered: bool, app: &AppState) -> Option<Rect> {
        let Item::Drive(i) = item else { return None };
        let drive = app.drives.get(i).filter(|d| d.ejectable)?;
        let shown = match self.eject_button {
            EjectButton::Always => true,
            EjectButton::Hover => hovered,
            EjectButton::Never => false,
        };
        if !shown {
            return None;
        }
        let h = match self.bar_of(drive) {
            Some(_) if self.panels => row.h - self.panel_bar_h.max(PANEL_BAR_H) - 8.0,
            Some(_) => self.drive_text_h(),
            None => row.h,
        };
        let (x, w) = self.name_span(row);
        // Its icon ends where the usage bar does.
        let right = x + w + (EJECT_W - EJECT_ICON) / 2.0;
        Some(Rect::new(right - EJECT_W, row.y, EJECT_W, h))
    }

    /// The drive whose eject button is at `p`.
    fn eject_at(&self, p: Point, app: &AppState) -> Option<String> {
        let placed = self.items.get(self.item_at(p)?)?;
        let row = self.line_rect(placed.item, self.top_of(placed), placed.h);
        let at = self.eject_rect(placed.item, row, true, app)?;
        if !at.contains(p) {
            return None;
        }
        self.path_of(placed.item, app).map(str::to_string)
    }

    /// The box of the line under the mouse, as the skin's hover-look has it.
    fn paint_hover(&self, r: &mut Renderer, theme: &Theme, row: Rect) {
        use crate::toolbar::pathbar;
        if theme.era == crate::theme::Era::Win7 {
            return pathbar::fill_row(r, theme, row, &theme.hover_paint, true);
        }
        let radius = if self.panels { theme.corner(row.h) } else { 0.0 };
        pathbar::paint_row(r, theme, row, false, &theme.hover_paint, theme.sidebar_select_edge, theme.sidebar_select_edge_w, radius.max(0.01));
    }

    /// Draws a place's line; returns its whole name and where it is when the name was cut short
    /// (for `paint_tip`).
    fn paint_place(&self, r: &mut Renderer, theme: &Theme, app: &AppState, item: Item, row: Rect, state: RowState, hovered: bool) -> Option<(String, Rect)> {
        // In a panel, rows have round ends (in a rounded skin).
        let radius = if self.panels { theme.corner(row.h) } else { 0.0 };
        let seven = theme.era == crate::theme::Era::Win7;
        // 98 / 2000: like their folder tree, only the name is marked (`mark`).
        let label_only = theme.era.classic() && !self.panels;
        // XP's task pane: its places are links, with no bars; the one under the mouse is
        // underlined (`mark`), the one you're in bold.
        let links = theme.era == crate::theme::Era::Xp && self.panels;
        match state {
            _ if links => {}
            // 7's navigation pane: the list's round box with its blue edge.
            RowState::Selected if seven => crate::toolbar::pathbar::fill_row(r, theme, row, &theme.sidebar_selection, false),
            RowState::Selected if label_only => {}
            RowState::Selected => crate::toolbar::pathbar::paint_row(r, theme, row, true, &theme.sidebar_selection, theme.sidebar_select_edge, theme.sidebar_select_edge_w, radius),
            RowState::Hover => self.paint_hover(r, theme, row),
            RowState::Normal => {}
        }
        let (top_h, bar_h, bar_bottom) = match item {
            // (The name keeps its place whatever the bar's thickness.)
            Item::Drive(_) if self.panels => (row.h - self.panel_bar_h.max(PANEL_BAR_H) - 8.0, self.panel_bar_h, 6.0),
            _ => (self.drive_text_h(), self.drive_bar_h, BAR_BOTTOM),
        };
        // A drive's icon sits beside its name, above the bar.
        let icon_mid = if matches!(item, Item::Drive(_)) && self.panels { top_h / 2.0 + 1.0 } else { row.h / 2.0 };
        let icon = Rect::new(row.x + self.pad_left(), row.y + icon_mid - self.icon / 2.0, self.icon, self.icon);
        let (text_x, text_w) = self.name_span(row);
        let selected = state == RowState::Selected;
        let color = if links && state == RowState::Hover {
            theme.sidebar_text.lighter(0.3)
        } else if selected && !links {
            theme.sidebar_selection_text
        } else {
            theme.sidebar_text
        };
        // With panels, the place you're in is in bold.
        // (Or the skin's selection-bold says so.)
        let style = TextStyle::new(color).size(size::FONT + self.text);
        let style = if selected && (self.panels || theme.parts.on(P::SelectBold)) { style.bold() } else { style };
        // The selection behind a name only (98 / 2000), in `line`'s middle.
        let mark = |r: &mut Renderer, name: &str, line: Rect| {
            if label_only && selected {
                let w = r.measure(name, &style).min(line.w).ceil();
                let h = 16.0;
                let label = Rect::new(r.snap(line.x - 2.0), r.snap(line.y + (line.h - h) / 2.0), w + 4.0, h);
                crate::toolbar::pathbar::fill_solid(r, theme, label, 0.0, &theme.sidebar_selection);
            }
            if links && state == RowState::Hover {
                let w = r.measure(name, &style).min(line.w).ceil();
                r.fill_rect(Rect::new(line.x, r.snap(line.y + line.h / 2.0 + 6.0), w, 1.0), color);
            }
        };
        // A name too long for its line: cut in the middle, so its end still shows.
        let put = |r: &mut Renderer, name: &str, line: Rect| -> Option<(String, Rect)> {
            let shown = r.middle_of(name, line.w, &style);
            mark(r, &shown, line);
            r.text(&shown, line, &style);
            (shown != name).then(|| (name.to_string(), line))
        };
        let path = self.path_of(item, app).unwrap_or("");
        // Places no Windows icon is asked for (a Linux folder's could start Linux just to look) and
        // the simple icons: drawn with lines.
        let era_icons = theme.icons != IconSet::Windows;
        let lines = !era_icons && !theme.parts.windows_sidebar_icons();
        if lines || matches!(item, Item::Settings | Item::Tagged(_) | Item::Workspaces) || (!era_icons && is_linux(item, app)) {
            let (glyph, wanted) = simple_icon(item, path, app, &self.known, theme);
            sideicons::draw(r, glyph, icon, self.readable(wanted, selected && !label_only && !links, theme));
        } else if era_icons {
            // A skin with older Windows' icons draws its own in place of Windows'.
            let drive_role = |d: &Drive| Role::Drive(eraicons::drive_kind(d.kind_name, &d.root));
            let role = match item {
                Item::Bin => Role::Bin { full: recycle::seen_full() == Some(true) },
                Item::Drive(i) => app.drives.get(i).map_or(Role::Drive(eraicons::DriveKind::Fixed), drive_role),
                Item::Network => Role::Drive(eraicons::DriveKind::Network),
                Item::Pin(_) => app.drives.iter().find(|d| same_path(&d.root, path)).map_or_else(|| eraicons::role_of_path(path), drive_role),
                _ => eraicons::role_of_path(path),
            };
            eraicons::draw(r, theme.icons, role, icon);
        }
        let drawn = lines || era_icons;
        let mut cut = None;
        match item {
            Item::Known(i) => {
                // (Home opening its page: the page's icon, or the folder's until that's in.)
                match self.icons.get(path).or_else(|| self.known.get(i).and_then(|k| self.icons.get(&k.path))) {
                    _ if drawn => {}
                    Some(id) => r.icon(&app.icons, id, icon),
                    None => r.icon(&app.icons, app.icons.folder(), icon),
                }
                let name = self.known.get(i).map_or("", |k| k.name);
                cut = put(r, name, Rect::new(text_x, row.y, text_w, row.h));
            }
            Item::Bin => {
                match self.icons.get(path) {
                    _ if drawn => {}
                    Some(id) => r.icon(&app.icons, id, icon),
                    None => draw_bin_glyph(r, icon, theme.muted),
                }
                cut = put(r, recycle::NAME, Rect::new(text_x, row.y, text_w, row.h));
            }
            Item::Pin(_) => {
                // A pinned drive gets its drive's icon (once the drive list brought it), a folder
                // the plain folder icon.
                let drive = app.drives.iter().find(|d| same_path(&d.root, path));
                match drive.and_then(|d| self.icons.get(&d.root).or_else(|| app.icons.stock_drive(d.kind_name))) {
                    _ if drawn => {}
                    Some(id) => r.icon(&app.icons, id, icon),
                    None => r.icon(&app.icons, app.icons.folder(), icon),
                }
                if self.renaming.as_ref().is_none_or(|rn| !same_path(&rn.path, path)) {
                    cut = put(r, &app.pin_name(path), Rect::new(text_x, row.y, text_w, row.h));
                }
            }
            Item::Drive(i) => {
                let Some(drive) = app.drives.get(i) else { return None };
                // Its own icon once the background lookup brought it, Windows' standard drive icon
                // until then, and a drawn one if Windows has neither.
                match self.icons.get(path).or_else(|| app.icons.stock_drive(drive.kind_name)) {
                    _ if drawn => {}
                    Some(id) => r.icon(&app.icons, id, icon),
                    None => draw_drive_glyph(r, icon, theme.muted, theme.text),
                }
                // The eject button; the name keeps clear of it.
                let eject = self.eject_rect(item, row, hovered, app);
                let name_w = eject.map_or(text_w, |b| (b.x - 2.0 - text_x).max(0.0));
                if let Some(b) = eject {
                    let hot = hovered && self.mouse.is_some_and(|p| b.contains(p));
                    let on_mark = selected && !label_only && !links;
                    if hot {
                        let h = (b.h - 2.0).min(EJECT_W);
                        let back = Rect::new(b.x, r.snap(b.y + (b.h - h) / 2.0), b.w, h);
                        crate::toolbar::pathbar::fill_solid(r, theme, back, theme.corner(back.h).min(4.0), &theme.hover_paint);
                    }
                    let ink = if on_mark {
                        theme.sidebar_selection_text
                    } else if hot {
                        theme.sidebar_text
                    } else {
                        self.readable(theme.muted, false, theme)
                    };
                    crate::menu::lucide::draw_at(r, crate::menu::lucide::EJECT, Point::new(b.x + b.w / 2.0, b.y + b.h / 2.0), EJECT_ICON, ink);
                }
                match self.bar_of(drive) {
                    Some(used) if theme.era.classic() && !self.panels => {
                        cut = put(r, &drive.name, Rect::new(text_x, row.y, name_w, top_h));
                        let bar = Rect::new(text_x, row.bottom() - bar_bottom - CLASSIC_BAR_H, text_w, CLASSIC_BAR_H);
                        classic_usage(r, theme, bar, used);
                    }
                    Some(used) => {
                        cut = put(r, &drive.name, Rect::new(text_x, row.y, name_w, top_h));
                        let bar = Rect::new(text_x, row.bottom() - bar_bottom - bar_h, text_w, bar_h);
                        // Round ends in a rounded skin, and the edge of the path box if it has one.
                        let radius = theme.corner(bar_h);
                        r.fill_paint(bar, radius, &theme.bar_track_paint);
                        if used > 0.0 {
                            // At least a sliver, so a nearly empty drive still shows some red.
                            let w = (bar.w * used).clamp(1.0_f32.max(2.0 * radius), bar.w);
                            r.fill_paint(Rect::new(bar.x, bar.y, w, bar.h), radius, &theme.usage_fill);
                        }
                        // (A thinner bar would be all edge.)
                        if radius > 0.0 && bar_h >= 3.0 {
                            r.stroke_round_rect(bar.inset(0.5, 0.5), (radius - 0.5).max(0.0), 1.0, theme.input_border);
                        }
                    }
                    None => {
                        cut = put(r, &drive.name, Rect::new(text_x, row.y, name_w, row.h));
                    }
                }
            }
            Item::Network | Item::Extra(_) => {
                if !drawn && !is_linux(item, app) {
                    match self.icons.get(path) {
                        Some(id) => r.icon(&app.icons, id, icon),
                        None => r.icon(&app.icons, app.icons.folder(), icon),
                    }
                }
                let name = if let Item::Extra(i) = item { app.extras.get(i).map_or("", |e| e.name.as_str()) } else { "Network" };
                cut = put(r, name, Rect::new(text_x, row.y, text_w, row.h));
            }
            Item::Tagged(tag) => cut = put(r, tag.name(), Rect::new(text_x, row.y, text_w, row.h)),
            Item::Settings => cut = put(r, "Settings", Rect::new(text_x, row.y, text_w, row.h)),
            Item::Workspaces => {
                // The arrow that says there's a list, and before it the dot.
                let mid = row.y + row.h / 2.0;
                let mut right = text_x + text_w;
                crate::home::chevron(r, Point::new(right - 4.0, mid), true, self.readable(theme.muted, false, theme));
                right -= 16.0;
                if app.workspace_changed() {
                    let dot = Rect::new(r.snap(right - DOT), r.snap(mid - DOT / 2.0), DOT, DOT);
                    r.fill_round_rect(dot, DOT / 2.0, self.readable(theme.accent, false, theme));
                    right -= DOT + 6.0;
                }
                let name = app.settings.open_workspace.as_deref().filter(|_| app.open_workspace_index().is_some()).unwrap_or("Workspaces");
                cut = put(r, name, Rect::new(text_x, row.y, (right - text_x).max(0.0), row.h));
            }
            Item::QuickHeading | Item::QuickHint | Item::PinnedHeading | Item::PinHint | Item::PcHeading | Item::CloudHeading | Item::TagsHeading => {}
        }
        cut
    }

    /// A simple icon's colour: `wanted`, or the name's where that would hardly show on what's behind
    /// the row (an accent icon on a selection in the accent).
    fn readable(&self, wanted: Color, selected: bool, theme: &Theme) -> Color {
        let over = |below: Color, c: Color| below.mix(c.with_alpha(1.0), c.a);
        let mut behind = over(theme.window.with_alpha(1.0), theme.sidebar);
        if self.panels {
            behind = over(behind, theme.sidebar_panel.base());
        }
        if selected {
            behind = over(behind, theme.sidebar_selection.base());
        }
        if tags::contrast(wanted, behind) >= FAINT_BELOW {
            wanted
        } else if selected {
            theme.sidebar_selection_text
        } else {
            theme.sidebar_text
        }
    }

    /// With panels: the groups' panels (in the skin's `sidebar-panel` paint, round-cornered in a
    /// rounded skin, a soft shadow under each) behind their lines.
    fn paint_panels(&self, r: &mut Renderer, theme: &Theme) {
        for (top, bottom) in self.panel_spans() {
            self.paint_panel(r, theme, self.rect.y + top - self.scroll, bottom - top);
        }
    }

    /// One panel, `y` DIPs from the window's top.
    fn paint_panel(&self, r: &mut Renderer, theme: &Theme, y: f32, h: f32) {
        let (x, w) = self.panel_across();
        let panel = Rect::new(x, y, w, h);
        if panel.bottom() <= self.rect.y || panel.y >= self.rect.bottom() {
            return;
        }
        let shadow = Color::rgba(0, 0, 0, if theme.dark { 0.35 } else { 0.16 });
        let radius = theme.corner(panel.h);
        r.fill_round_rect(Rect::new(panel.x, panel.y + 1.0, panel.w, panel.h), radius, shadow);
        fill_group(r, theme, panel, radius);
    }

    // ------------------------------------------------------------ the right-click menu

    /// "Show in Quick access ›" with the places that were taken out, and "Show Recycle Bin" when that
    /// was (nothing when none were).
    fn show_again_menu(&self, app: &AppState) -> Vec<MenuItem> {
        let hidden: Vec<MenuItem> = self
            .quick_places()
            .iter()
            .enumerate()
            .filter(|(_, (id, _, _))| id != BIN_ID && app.is_place_hidden(id))
            .map(|(k, (_, name, _))| MenuItem::new(PICK_SHOW_PLACE + k as u32, name).icon(crate::menu::menuicons::MenuIcon::Folder))
            .collect();
        let mut items = Vec::new();
        if !hidden.is_empty() {
            items.push(MenuItem::submenu("Show in Quick access", hidden));
        }
        // (The Recycle Bin is the last of `quick_places`.)
        if app.is_place_hidden(BIN_ID) {
            items.push(MenuItem::new(PICK_SHOW_PLACE + self.known.len() as u32, "Show Recycle Bin"));
        }
        if app.is_place_hidden(WORKSPACES_ID) {
            items.push(MenuItem::new(PICK_SHOW_WORKSPACES, "Show Workspaces"));
        }
        items
    }

    /// The right-click menu for a line, or None when it has none.
    fn menu_items(&self, item: Item, path: Option<&str>, app: &AppState) -> Vec<MenuItem> {
        let mut items = Vec::new();
        let open = |items: &mut Vec<MenuItem>| {
            items.push(MenuItem::new(PICK_OPEN, "Open"));
            items.push(MenuItem::new(PICK_NEW_TAB, "Open in new tab"));
            items.push(MenuItem::separator());
        };
        // The things every folder or drive has, at the end.
        let folder_tail = |items: &mut Vec<MenuItem>| {
            items.push(MenuItem::separator());
            items.push(MenuItem::new(PICK_COPY_PATH, "Copy path"));
            items.push(MenuItem::new(PICK_EXPLORER, "Open in File Explorer"));
            items.push(MenuItem::new(PICK_TERMINAL, "Open in terminal"));
            items.push(MenuItem::new(PICK_PROPERTIES, "Properties"));
        };
        let pin_label = |p: &str| if app.is_pinned(p) { "Unpin from sidebar" } else { "Pin to sidebar" };
        match item {
            // Home opening its page: a place, not a folder, so no path to copy, pin or open a
            // terminal at.
            Item::Known(_) if path.is_some_and(recent::is_recent) => {
                open(&mut items);
                items.push(MenuItem::new(PICK_REMOVE_PLACE, "Remove from Quick access"));
                items.extend(self.show_again_menu(app));
                items.push(MenuItem::separator());
                items.push(MenuItem::new(PICK_EXPLORER, "Open in File Explorer"));
            }
            Item::Known(_) => {
                let p = path.unwrap_or("");
                open(&mut items);
                items.push(MenuItem::new(PICK_PIN, pin_label(p)));
                items.push(MenuItem::new(PICK_REMOVE_PLACE, "Remove from Quick access"));
                items.extend(self.show_again_menu(app));
                folder_tail(&mut items);
            }
            Item::Bin => {
                open(&mut items);
                items.push(MenuItem::new(PICK_EMPTY_BIN, "Empty Recycle Bin"));
                items.push(MenuItem::separator());
                items.push(MenuItem::new(PICK_REMOVE_PLACE, "Remove from sidebar"));
                items.extend(self.show_again_menu(app));
                items.push(MenuItem::separator());
                items.push(MenuItem::new(PICK_EXPLORER, "Open in File Explorer"));
                items.push(MenuItem::new(PICK_PROPERTIES, "Properties"));
            }
            Item::QuickHeading | Item::QuickHint => items.extend(self.show_again_menu(app)),
            Item::Settings => {
                items.extend(settings_menu(self.show_again_menu(app)));
            }
            Item::CloudHeading | Item::TagsHeading => {}
            Item::Workspaces => {
                if let Some(n) = app.open_workspace_index() {
                    items = workspaces::about(n);
                    // (It's open already, its tabs too.)
                    items.drain(..3);
                    items.push(MenuItem::separator());
                }
                items.push(MenuItem::new(PICK_HIDE_WORKSPACES, "Hide from sidebar"));
            }
            Item::Pin(i) => {
                open(&mut items);
                items.push(MenuItem::new(PICK_RENAME_PIN, "Rename"));
                items.push(MenuItem::new(PICK_MOVE_UP, "Move up").disabled(i == 0));
                items.push(MenuItem::new(PICK_MOVE_DOWN, "Move down").disabled(i + 1 >= app.settings.pinned.len()));
                items.push(MenuItem::new(PICK_UNPIN, "Unpin from sidebar"));
                folder_tail(&mut items);
            }
            Item::PinnedHeading | Item::PinHint => {
                let here = app.tab().path.as_str();
                let label = if app.is_pinned(here) { "Unpin current folder\tCtrl+D" } else { "Pin current folder\tCtrl+D" };
                items.push(MenuItem::new(PICK_PIN_HERE, label).disabled(!can_pin(here)));
            }
            Item::PcHeading => {
                open(&mut items);
                items.push(MenuItem::new(PICK_EXPLORER, "Open in File Explorer"));
            }
            Item::Drive(_) => {
                let p = path.unwrap_or("");
                open(&mut items);
                items.push(MenuItem::new(PICK_PIN, pin_label(p)));
                items.push(MenuItem::new(PICK_DISK_SPACE, "Disk space"));
                folder_tail(&mut items);
            }
            Item::Extra(_) => {
                open(&mut items);
                items.push(MenuItem::new(PICK_PIN, pin_label(path.unwrap_or(""))));
                folder_tail(&mut items);
            }
            // Places, not folders: no path to copy or pin.
            Item::Network => {
                open(&mut items);
                items.push(MenuItem::new(PICK_EXPLORER, "Open in File Explorer"));
            }
            Item::Tagged(_) => {
                items.push(MenuItem::new(PICK_OPEN, "Open"));
                items.push(MenuItem::new(PICK_NEW_TAB, "Open in new tab"));
            }
        }
        items
    }

    // ------------------------------------------------------------ renaming a pinned folder

    /// Opens the name box over a pinned folder's name, with the name it shows selected. A row
    /// partly out of sight is scrolled into view first: the box only goes over a whole row.
    fn begin_rename(&mut self, path: &str, app: &AppState) -> Effect {
        if self.hwnd.is_invalid() || !app.is_pinned(path) {
            return Effect::None;
        }
        self.end_rename(false, false, None);
        if let Some(row) = app.settings.pinned.iter().position(|p| same_path(p, path)).and_then(|i| self.row_of(Item::Pin(i))) {
            let by = if row.y < self.rect.y { row.y - self.rect.y } else { (row.bottom() - self.view().bottom()).max(0.0) };
            if by != 0.0 {
                self.anim.stop();
                self.scroll = (self.scroll + by).clamp(0.0, self.max_scroll());
                let _ = self.update_hover();
            }
        }
        let hwnd = self.hwnd;
        let b = self.name_box.get_or_insert_with(|| TextBox::new(hwnd, PIN_NAME_BOX));
        b.set_text(&app.pin_name(path));
        self.renaming = Some(Renaming { path: path.to_string() });
        self.name_box_at = None;
        self.place_name_box(app);
        if let Some(b) = &self.name_box {
            b.focus();
            b.select_all();
        }
        Effect::Redraw
    }

    /// Closes the name box; with `commit`, what was typed becomes the pin's name (in `app`).
    /// `focus_back`: give the keyboard back to the window (after Enter / Esc).
    fn end_rename(&mut self, commit: bool, focus_back: bool, app: Option<&mut AppState>) {
        let Some(rn) = self.renaming.take() else { return };
        self.name_box_at = None;
        let Some(b) = self.name_box.as_mut() else { return };
        let typed = b.text();
        b.hide();
        if focus_back {
            b.give_focus_back();
        }
        if let (true, Some(app)) = (commit, app) {
            app.rename_pin(&rn.path, &typed);
        }
    }

    /// The name box's place: over the pin's name, while its row is in sight.
    fn name_box_rect(&self, app: &AppState) -> Option<Rect> {
        let rn = self.renaming.as_ref()?;
        let i = app.settings.pinned.iter().position(|p| same_path(p, &rn.path))?;
        let row = self.row_of(Item::Pin(i))?;
        if row.y < self.rect.y - 0.5 || row.bottom() > self.view().bottom() + 0.5 {
            return None;
        }
        let (x, w) = self.name_span(row);
        Some(Rect::new(x - 3.0, row.y + 2.0, (w + 3.0).max(60.0), row.h - 4.0))
    }

    /// Moves the name box to its row (only when that moved), or hides it while the row is out of sight.
    fn place_name_box(&mut self, app: &AppState) {
        let rect = self.name_box_rect(app);
        if rect == self.name_box_at {
            return;
        }
        self.name_box_at = rect;
        let scale = self.scale;
        let Some(b) = self.name_box.as_mut() else { return };
        match rect {
            Some(r) => {
                b.place(r, 2.0, scale);
                if !b.is_visible() {
                    b.show();
                }
            }
            None => b.hide(),
        }
    }

    // ------------------------------------------------------------ drag and drop

    /// Whether `item` is where something dragged would be dropped now (it's outlined in red).
    fn is_drop_target(&self, item: Item, app: &AppState) -> bool {
        match (&self.drop_at, item) {
            (Some(DropTarget::Pin), Item::PinnedHeading | Item::PinHint) => true,
            (Some(DropTarget::RecycleBin), Item::Bin) => true,
            (Some(DropTarget::Folder(d)), Item::Known(_) | Item::Pin(_) | Item::Drive(_) | Item::Extra(_)) => self.path_of(item, app).is_some_and(|p| same_path(p, d)),
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowState {
    Normal,
    Hover,
    Selected,
}

impl Component for Sidebar {
    fn layout(&mut self, rect: Rect, ctx: &Ctx, app: &AppState) {
        self.rect = rect;
        self.hwnd = ctx.hwnd;
        if (ctx.scale - self.scale).abs() > 0.001 {
            self.scale = ctx.scale;
            self.name_box_at = None; // placed again (and its font made again) at the new scale
        }
        self.icons.set_window(ctx.hwnd);
        self.rebuild(app);
        if rect.w <= 0.0 {
            // Hidden (Ctrl+B): a name box still open goes with it.
            self.end_rename(false, false, None);
        }
        if self.renaming.is_some() {
            self.place_name_box(app);
        }
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn paint(&mut self, r: &mut Renderer, theme: &Theme, app: &AppState, ctx: &Ctx) {
        // Icons that came in since the last frame, and any drive that still needs one. The Recycle
        // Bin's is looked up again when it turns full or empty.
        self.icons.set_window(ctx.hwnd);
        self.icons.receive(&app.icons);
        // (Not a network drive's own icon: asking Windows for it waits on the server, up to 10 s
        // when it's switched off, and holds up Windows' other icon lookups meanwhile. Windows'
        // standard network drive icon shows instead.)
        self.icons.ask(app.drives.iter().filter(|d| d.kind_name != "Network Drive").map(|d: &Drive| (d.root.as_str(), d.name.as_str())));
        let bin_state = match recycle::seen_full() {
            Some(true) => "full",
            Some(false) => "empty",
            None => "",
        };
        self.icons.ask(std::iter::once((recycle::LOCATION, bin_state)));
        if theme.icons == IconSet::Windows && theme.parts.windows_sidebar_icons() {
            self.icons.ask(std::iter::once((extraplaces::NETWORK, "")));
            // (Not a Linux folder's: asking could start Linux.)
            self.icons.ask(app.extras.iter().filter(|e| !e.linux).map(|e| (e.path.as_str(), e.name.as_str())));
        }
        self.rebuild(app);
        // A pinned folder being renamed that was unpinned meanwhile (Ctrl+D): its box closes.
        if self.renaming.as_ref().is_some_and(|rn| !app.is_pinned(&rn.path)) {
            self.end_rename(false, false, None);
        }
        if self.renaming.is_some() {
            self.place_name_box(app);
        }

        // (A gradient runs down the whole sidebar, as on the bars.)
        r.fill_paint_down(self.rect, 0.0, &theme.through(&theme.sidebar_paint), self.rect.y, self.rect.bottom());
        if theme.bevels {
            crate::toolbar::pathbar::bevel(r, theme, self.rect, false, theme.window);
        }
        // The bottom block's line (and panel); what scrolls stays above it.
        let view = self.view();
        if view.h > 0.0 {
            r.fill_rect(Rect::new(self.rect.x + PANEL_MARGIN, r.snap(view.bottom()), (self.rect.w - 2.0 * PANEL_MARGIN).max(0.0), FIXED_LINE), theme.line);
        }
        if self.panels {
            let y = view.bottom() + FIXED_LINE + PANEL_MARGIN;
            self.paint_panel(r, theme, y, self.rect.bottom() - PANEL_MARGIN - y);
        }
        r.push_clip(view);
        if self.panels {
            self.paint_panels(r, theme);
        }
        let dragging = self.drag.is_some() || self.pin_press.as_ref().is_some_and(|p| p.moving);
        let hover = if dragging { None } else { self.mouse.and_then(|p| self.item_at(p)) };
        let current = self.current_place(app);
        let lane = if self.track().is_some() { self.bar_w + 2.0 * self.bar_margin } else { 0.0 };
        let mut tip_here = None;
        let mut in_view = true;
        let mut pc_words = self.pc_words;
        for (index, placed) in self.items.iter().enumerate() {
            let y = self.top_of(placed);
            // The bottom block's lines come last.
            if in_view && placed.item.fixed() {
                in_view = false;
                r.pop_clip();
                r.push_clip(self.rect);
            }
            if y + placed.h <= self.rect.y || y >= self.rect.bottom() {
                continue;
            }
            if Self::is_heading(placed.item) && self.headings == Headings::Hidden {
                continue;
            }
            let row = self.line_rect(placed.item, y, placed.h);
            let hovered = hover == Some(index);
            if let Some((id, title)) = placed.item.heading() {
                let title = self.heading(title);
                let folded = app.is_heading_folded(id);
                // A click on the words "This PC" shows all drives.
                let words = placed.item == Item::PcHeading;
                if words {
                    let style = if self.panels { TextStyle::new(theme.text).bold() } else { TextStyle::new(theme.text) };
                    pc_words = r.measure(&title, &style);
                }
                // Folders dragged onto "Pinned" are pinned: it lights up and is outlined.
                let dropping = self.is_drop_target(placed.item, app);
                let arrow = Point::new(row.right() - ARROW_IN, row.y + row.h / 2.0);
                if self.panels {
                    paint_panel_header(r, theme, row, &title, hovered, dropping, !folded);
                    // (XP's task pane has its round button there, always.)
                    if hovered && theme.era != crate::theme::Era::Xp {
                        crate::home::chevron(r, arrow, !folded, theme.panel_header_text);
                    }
                    continue;
                }
                if dropping {
                    drop_outline(r, theme, row);
                }
                // No box under the mouse: the words light up and the arrow shows.
                let color = if hovered || dropping { theme.text } else { theme.panel_header_text };
                // (Its arrow only under the mouse; the title keeps clear of it.)
                let w = (arrow.x - 8.0 - row.x - self.indent).max(0.0);
                r.text(&title, Rect::new(row.x + self.indent, y, w, row.h), &TextStyle::new(color));
                if hovered {
                    // (On the words "This PC" a click doesn't fold, so the arrow stays quiet.)
                    let quiet = words && self.on_pc_words(self.mouse.unwrap_or_default());
                    crate::home::chevron(r, arrow, !folded, if quiet { theme.panel_header_text } else { theme.text });
                }
                continue;
            }
            match placed.item {
                Item::QuickHint | Item::PinHint => {
                    if self.is_drop_target(placed.item, app) {
                        self.paint_hover(r, theme, row);
                        drop_outline(r, theme, row);
                    }
                    // Where the icons start (a hint has none), so it fits the narrow sidebar.
                    let hint = if placed.item == Item::PinHint {
                        let keys = crate::keymap::KeyMap::of_settings(&app.settings).text(crate::keymap::Action::PinToSidebar);
                        crate::keymap::say_with(&keys, "{keys} or drop folders here", "Drop folders here")
                    } else {
                        "Right-click to bring items back".to_string()
                    };
                    let (x, w) = self.name_span(row);
                    let left = row.x + self.pad_left();
                    r.text(&hint, Rect::new(left, y, w + x - left, row.h), &TextStyle::new(theme.muted));
                }
                item => {
                    // The place something dragged would go into: outlined in red.
                    let dropping = self.is_drop_target(item, app);
                    let state = if current == Some(item) {
                        RowState::Selected
                    } else if hovered || dropping {
                        RowState::Hover
                    } else {
                        RowState::Normal
                    };
                    if let Some((text, name)) = self.paint_place(r, theme, app, item, row, state, hovered).filter(|_| hovered) {
                        tip_here = Some((index, text, name));
                    }
                    // Over the eject button, the box says what it does.
                    if let Some(b) = self.eject_rect(item, row, hovered, app).filter(|b| hovered && self.mouse.is_some_and(|p| b.contains(p))) {
                        tip_here = Some((index, "Eject".to_string(), b));
                    }
                    if dropping && self.panels {
                        let radius = theme.corner(row.h);
                        r.stroke_round_rect(row.inset(0.5, 0.5), (radius - 0.5).max(0.0), 1.0, theme.accent);
                    } else if dropping {
                        drop_outline(r, theme, row);
                    }
                }
            }
        }
        self.tip_here = tip_here;
        self.pc_words = pc_words;
        r.pop_clip();
        r.push_clip(view);
        // A pinned folder being dragged: a line where it would go.
        if let Some(y) = self.pin_press.as_ref().filter(|p| p.moving).and_then(|p| self.pin_slot_y(p.to, p.quick.is_some())) {
            let (x, w) = if self.panels { self.panel_across() } else { (self.rect.x, self.rect.w - lane) };
            r.fill_rect(Rect::new(x + 6.0, r.snap(y - 1.0), (w - 12.0).max(0.0), 2.0), theme.accent);
        }
        // The name box is a Windows text box on top; this is the frame around it.
        if let Some(at) = self.name_box_at.filter(|_| self.renaming.is_some()) {
            r.fill_rect(at, theme.input);
            r.stroke_rect(at, 1.0, theme.accent);
        }
        r.pop_clip();

        if let Some(thumb) = self.thumb().filter(|_| crate::list::bar_in_use(self.bars_while_used, self.mouse.is_some(), self.drag.is_some())) {
            let state = if self.drag.is_some() {
                ThumbState::Dragged
            } else if self.repeat.hold != crate::retro::retroctl::Hold::None {
                ThumbState::Held(self.repeat.hold)
            } else if self.over_track {
                ThumbState::Hover
            } else {
                ThumbState::Rest
            };
            let room = crate::retro::retroctl::Room::of(self.scroll, self.max_scroll());
            paint_scrollbar(r, theme, self.lane(), thumb, state, room);
        }
    }

    fn mouse_move(&mut self, _ctx: &Ctx, e: &MouseEvent, app: &mut AppState) -> Effect {
        // (The mouse coming in shows a scroll bar that only shows while it's in use.)
        let entered = self.mouse.is_none() && self.bars_while_used;
        self.mouse = Some(e.pos);
        // A pressed pinned folder moved far enough: it's dragged, and the line shows where it goes.
        if let Some(mut p) = self.pin_press.take() {
            p.moving = p.moving || (e.pos.y - p.at.y).abs() > PIN_DRAG_DISTANCE;
            if p.moving {
                self.rebuild(app);
                // Near the sidebar's top or bottom edge (or past it), it scrolls along, so a pinned
                // folder can go to a place out of sight (the wheel scrolls too).
                let edge = self.row_h;
                let view = self.view();
                let step = if e.pos.y < self.rect.y + edge {
                    -(self.rect.y + edge - e.pos.y).min(edge)
                } else if e.pos.y > view.bottom() - edge {
                    (e.pos.y - (view.bottom() - edge)).min(edge)
                } else {
                    0.0
                };
                if step != 0.0 {
                    self.anim.stop();
                    self.scroll = (self.scroll + step * 0.5).clamp(0.0, self.max_scroll());
                }
                p.to = self.pin_slot(e.pos.y.clamp(view.y, view.bottom()), p.quick.is_some());
                self.tip_shown = false;
            }
            self.pin_press = Some(p);
            return Effect::Redraw;
        }
        if let Some(grab) = self.drag {
            self.rebuild(app);
            if let (Some(track), Some(thumb)) = (self.track(), self.thumb()) {
                let span = (track.h - thumb.h).max(1.0);
                let max = self.max_scroll();
                self.scroll = ((e.pos.y - grab - track.y) / span * max).clamp(0.0, max);
                self.anim.stop();
            }
            return Effect::Redraw;
        }
        let mut effect = self.update_hover();
        let over_eject = self.eject_at(e.pos, app).is_some();
        if over_eject != self.over_eject {
            self.over_eject = over_eject;
            self.wait_for_tip(self.hover.is_some());
            effect = Effect::Redraw;
        }
        if entered {
            Effect::Redraw
        } else {
            effect
        }
    }

    fn mouse_leave(&mut self, _ctx: &Ctx, _app: &mut AppState) -> Effect {
        self.mouse = None;
        self.over_eject = false;
        let effect = self.update_hover();
        if self.bars_while_used {
            Effect::Redraw
        } else {
            effect
        }
    }

    fn mouse_down(&mut self, ctx: &Ctx, e: &MouseEvent, app: &mut AppState) -> Effect {
        self.tip_shown = false;
        self.eject_press = None;
        self.rebuild(app);
        // An older Windows' scroll bar arrow buttons: a line up or down.
        if self.track().is_some() && e.button == MouseButton::Left {
            if let Some(held) = crate::retro::retroctl::arrow_at(self.lane(), self.arrows, e.pos) {
                return self.press_bar(crate::retro::retroctl::Hold::Arrow(held), ctx.now);
            }
        }
        // The scrollbar: grab the thumb, or page towards the click.
        if self.on_track(e.pos) {
            if e.button != MouseButton::Left {
                return Effect::None;
            }
            let Some(thumb) = self.thumb() else { return Effect::None };
            if e.pos.y >= thumb.y && e.pos.y < thumb.bottom() {
                self.drag = Some(e.pos.y - thumb.y);
                self.anim.stop();
                return Effect::Redraw;
            }
            // An older Windows' track pages on while held, until the thumb reaches the mouse.
            if self.arrows > 0.0 {
                let way = if e.pos.y < thumb.y { crate::retro::retroctl::Held::Start } else { crate::retro::retroctl::Held::End };
                return self.press_bar(crate::retro::retroctl::Hold::Page(way), ctx.now);
            }
            let from = if self.anim.running() { self.anim.target() } else { self.scroll };
            let page = (self.view().h - self.row_h).max(self.row_h);
            return self.scroll_to(from + if e.pos.y < thumb.y { -page } else { page }, ctx.now);
        }
        let Some(at) = self.item_at(e.pos) else { return Effect::None };
        let item = self.items[at].item;
        let path = self.path_of(item, app).map(str::to_string);
        // The eject button: ejects when the button comes up on it, so a slip can be moved away from.
        if e.button == MouseButton::Left {
            self.eject_press = self.eject_at(e.pos, app);
            if self.eject_press.is_some() {
                return Effect::Redraw;
            }
        }
        // A drive's usage bar (under its name): Disk space for that drive, when that's turned on (it's
        // easily hit by mistake; the right-click menu has Disk space too).
        if let (MouseButton::Left, Item::Drive(i), Some(root), true) = (e.button, item, path.as_ref(), app.settings.disk_bar_click) {
            let name_h = if self.panels { self.items[at].h - self.panel_bar_h.max(PANEL_BAR_H) - 8.0 } else { self.drive_text_h() };
            let below_name = e.pos.y >= self.top_of(&self.items[at]) + name_h;
            if below_name && app.drives.get(i).and_then(usage).is_some() {
                return Effect::Command(Command::DiskSpace(Some(root.clone())));
            }
        }
        // A heading folds its group; only the words "This PC" show all drives.
        if let (MouseButton::Left, Some((id, _))) = (e.button, item.heading()) {
            if !self.on_pc_words(e.pos) {
                return self.fold(id, app);
            }
        }
        // The workspaces drop down from their row.
        if (e.button, item) == (MouseButton::Left, Item::Workspaces) {
            let row = self.line_rect(item, self.top_of(&self.items[at]), self.items[at].h);
            let mut items = workspaces::list(app);
            if !items.is_empty() {
                items.push(MenuItem::separator());
            }
            items.extend(workspaces::saving(app));
            crate::menu::menuicons::dress(&mut items);
            return Effect::Menu(Menu { tag: MENU_PLACE, at: Point::new(row.x + 4.0, row.bottom()), items, right_aligned: false });
        }
        if (e.button, item) == (MouseButton::Left, Item::Settings) {
            return Effect::Command(Command::OpenSettings(None));
        }
        match (e.button, path) {
            // A pinned folder opens when the button comes up, unless it's dragged to a new place.
            (MouseButton::Left, Some(path)) if matches!(item, Item::Pin(_)) && app.settings.pinned.len() > 1 => {
                self.pin_press = Some(PinPress { path, quick: None, at: e.pos, moving: false, to: 0 });
                Effect::None
            }
            // A Quick access place too: dragged up or down, it goes to a new place in Quick access.
            (MouseButton::Left, Some(path)) if matches!(item, Item::Known(_)) && self.items.iter().filter(|p| Self::in_group(p.item, true)).count() > 1 => {
                self.pin_press = Some(PinPress { path, quick: Some(self.quick_id(item)), at: e.pos, moving: false, to: 0 });
                Effect::None
            }
            (MouseButton::Left, Some(path)) => Effect::Command(Command::Navigate(path)),
            (MouseButton::Middle, Some(path)) => Effect::Command(Command::NewTabAt(path)),
            (MouseButton::Right, path) => {
                let mut items = self.menu_items(item, path.as_deref(), app);
                if items.is_empty() {
                    return Effect::None;
                }
                self.menu_for = Some(MenuFor { item, path });
                crate::menu::menuicons::dress(&mut items);
                Effect::Menu(Menu { tag: MENU_PLACE, at: e.pos, items, right_aligned: false })
            }
            _ => Effect::None,
        }
    }

    fn mouse_up(&mut self, _ctx: &Ctx, e: &MouseEvent, app: &mut AppState) -> Effect {
        if let Some(root) = self.eject_press.take() {
            self.rebuild(app);
            return if self.eject_at(e.pos, app).as_ref() == Some(&root) { Effect::Command(Command::Eject(root)) } else { Effect::Redraw };
        }
        if let Some(p) = self.pin_press.take() {
            if !p.moving {
                return Effect::Command(Command::Navigate(p.path));
            }
            match &p.quick {
                Some(id) => {
                    // Before the place shown at `to` (or last); the hidden ones keep their places.
                    let shown: Vec<Item> = self.items.iter().map(|q| q.item).filter(|&i| Self::in_group(i, true)).collect();
                    let before = shown.get(p.to).map(|&i| self.quick_id(i));
                    let all: Vec<String> = self.quick_order(app).into_iter().map(|i| self.quick_id(i)).collect();
                    app.place_quick(&all, id, before.as_deref());
                }
                None => app.place_pin(&p.path, p.to),
            }
            self.rebuild(app);
            return Effect::Redraw;
        }
        if self.repeat.release() {
            crate::retro::retroctl::repeat_timer(self.hwnd, BAR_REPEAT_TIMER, None);
            return Effect::Redraw;
        }
        if self.drag.take().is_some() {
            self.hover = None;
            let _ = self.update_hover();
            return Effect::Redraw;
        }
        Effect::None
    }

    fn wheel(&mut self, ctx: &Ctx, e: &MouseEvent, app: &mut AppState) -> Effect {
        self.tip_shown = false;
        // Scrolling while renaming keeps what was typed, like clicking elsewhere.
        if self.renaming.is_some() {
            self.end_rename(true, true, Some(app));
        }
        self.rebuild(app);
        if self.max_scroll() <= 0.0 {
            return Effect::Redraw;
        }
        let from = if self.anim.running() { self.anim.target() } else { self.scroll };
        self.scroll_to(from - e.wheel * self.wheel_lines * self.row_h, ctx.now)
    }

    fn menu_pick(&mut self, ctx: &Ctx, tag: u32, item: u32, app: &mut AppState) -> Effect {
        if tag != MENU_PLACE {
            return Effect::None;
        }
        if let Some(effect) = workspaces::pick(item, MENU_PLACE, crate::menu::popup::mouse(ctx)) {
            return effect;
        }
        if matches!(item, PICK_HIDE_WORKSPACES | PICK_SHOW_WORKSPACES) {
            app.set_place_hidden(WORKSPACES_ID, item == PICK_HIDE_WORKSPACES);
            return Effect::Redraw;
        }
        let Some(MenuFor { item: line, path }) = self.menu_for.take() else { return Effect::None };
        // "Show in Quick access ›": the place picked comes back.
        if let Some(k) = item.checked_sub(PICK_SHOW_PLACE) {
            if let Some((id, _, _)) = self.quick_places().get(k as usize) {
                app.set_place_hidden(id, false);
            }
            return Effect::Redraw;
        }
        match item {
            PICK_SETTINGS => return Effect::Command(Command::OpenSettings(None)),
            PICK_SKINS => return Effect::Command(Command::OpenSkinEditor),
            PICK_RULES => return Effect::Command(Command::OpenSortEditor),
            PICK_ABOUT => return Effect::Command(Command::OpenSetting(crate::settingswin::ABOUT, crate::settingswin::ABOUT_ROW.to_string())),
            PICK_EXIT => return Effect::Command(Command::Quit),
            PICK_PIN_HERE => return Effect::Command(Command::TogglePin(app.tab().path.clone())),
            PICK_REMOVE_PLACE => {
                let id = match line {
                    Item::Known(i) => self.known.get(i).map(|k| k.name.to_lowercase()),
                    Item::Bin => Some(BIN_ID.to_string()),
                    _ => None,
                };
                if let Some(id) = id {
                    app.set_place_hidden(&id, true);
                }
                return Effect::Redraw;
            }
            PICK_EMPTY_BIN => {
                app.bin_empty();
                return Effect::Redraw;
            }
            _ => {}
        }
        let Some(path) = path else { return Effect::None };
        match item {
            PICK_OPEN => Effect::Command(Command::Navigate(path)),
            PICK_NEW_TAB => Effect::Command(Command::NewTabAt(path)),
            PICK_PIN => Effect::Command(Command::TogglePin(path)),
            PICK_RENAME_PIN => self.begin_rename(&path, app),
            PICK_MOVE_UP | PICK_MOVE_DOWN => {
                app.move_pin(&path, item == PICK_MOVE_UP);
                Effect::Redraw
            }
            PICK_UNPIN => {
                app.unpin(&path);
                app.say(format!("Unpinned {}.", app.display_name(&path)));
                Effect::Redraw
            }
            PICK_COPY_PATH => {
                app.say(if shell::copy_text(ctx.hwnd, &path) { "Path copied." } else { "Failed to copy. Try again in a moment." });
                Effect::Redraw
            }
            PICK_EXPLORER => {
                let at = if recycle::is_bin(&path) { "shell:RecycleBinFolder" } else if recent::is_recent(&path) { "shell:::{F874310E-B6B7-47DC-BC84-B9E6B38F5903}" } else if extraplaces::is_network(&path) { "shell:NetworkPlacesFolder" } else { path.as_str() };
                shell::show_in_explorer(at, false);
                Effect::None
            }
            PICK_TERMINAL => Effect::Command(Command::OpenTerminal(path)),
            PICK_DISK_SPACE => Effect::Command(Command::DiskSpace(Some(path))),
            PICK_PROPERTIES => {
                // Windows' Properties window for the folder, drive or Recycle Bin (shellmenu.rs).
                if !crate::menu::shellmenu::properties(ctx.hwnd, vec![path]) {
                    app.say("Failed to show the properties. Try again.");
                }
                Effect::Redraw
            }
            _ => Effect::None,
        }
    }

    fn text_event(&mut self, _ctx: &Ctx, ev: &TextEvent, app: &mut AppState) -> Effect {
        if ev.id != PIN_NAME_BOX || self.renaming.is_none() {
            return Effect::None;
        }
        match ev.kind {
            TextEventKind::Enter => self.end_rename(true, true, Some(app)),
            TextEventKind::Escape => self.end_rename(false, true, None),
            // Clicking elsewhere keeps what was typed, as in the file list. The message was posted,
            // so the box may have the keyboard back by now.
            TextEventKind::LostFocus if !self.name_box.as_ref().is_some_and(|b| b.has_focus()) => self.end_rename(true, false, Some(app)),
            _ => return Effect::None,
        }
        Effect::Redraw
    }

    /// What dropping at `p` does: "Pinned" (its heading or hint) pins the dropped folders, the
    /// Recycle Bin takes the dropped items, a place, pinned folder or drive takes them in. The
    /// other headings take nothing.
    fn drop_target(&self, p: Point, app: &AppState) -> Option<DropTarget> {
        let item = self.items.get(self.item_at(p)?)?.item;
        match item {
            Item::PinnedHeading | Item::PinHint => Some(DropTarget::Pin),
            Item::Bin => Some(DropTarget::RecycleBin),
            Item::Known(_) | Item::Pin(_) | Item::Drive(_) | Item::Extra(_) => Some(DropTarget::Folder(self.path_of(item, app)?.to_string())),
            Item::QuickHeading | Item::QuickHint | Item::PcHeading | Item::CloudHeading | Item::TagsHeading | Item::Network | Item::Tagged(_) | Item::Settings | Item::Workspaces => None,
        }
    }

    fn drop_hover(&mut self, target: Option<&DropTarget>) -> Effect {
        if target == self.drop_at.as_ref() {
            return Effect::None;
        }
        self.drop_at = target.cloned();
        Effect::Redraw
    }

    fn tick(&mut self, now: f64, _app: &mut AppState) -> bool {
        if let Some(v) = self.anim.value(now) {
            self.scroll = v.clamp(0.0, self.max_scroll());
            // The rows moved under a still mouse: the highlight follows.
            self.hover = None;
            self.over_track = false;
            let _ = self.update_hover();
        }
        self.anim.running()
    }
}

/// How far a row as wide as the sidebar stays from the sidebar's top or bottom, so that the corners
/// of its outline aren't cut off by the sidebar's own round corners (`Theme::panel_corner`).
fn corner_room(theme: &Theme, row_h: f32) -> f32 {
    let (b, round) = crate::toolbar::pathbar::row_shape(theme, Rect::new(0.0, 0.0, 100.0, row_h), 0.0);
    let more = (theme.panel_corner() - round).max(0.0);
    let aside = (more - b.x).max(0.0);
    (more - (more * more - aside * aside).sqrt() - b.y).max(0.0).ceil()
}

/// The outline of a line something dragged would go into, in the shape of the skin's rows.
fn drop_outline(r: &mut Renderer, theme: &Theme, row: Rect) {
    let (b, round) = crate::toolbar::pathbar::row_shape(theme, row, 0.01);
    if round < 0.5 {
        r.stroke_rect(b, 1.0, theme.accent);
    } else {
        r.stroke_round_rect(b.inset(0.5, 0.5), round - 0.5, 1.0, theme.accent);
    }
}

/// The sidebar's own colour, or the panels' over a picture behind the window: what a group's box lies on.
fn behind_groups(theme: &Theme) -> Color {
    let over = if theme.wallpaper_behind() { theme.panel } else { theme.sidebar };
    theme.window.with_alpha(1.0).mix(over.with_alpha(1.0), over.a)
}

/// A group's box (`sidebar-style: panels`), as see-through as the sidebar; an older Windows' only as
/// far as its words can be read on it.
pub(crate) fn fill_group(r: &mut Renderer, theme: &Theme, rect: Rect, radius: f32) {
    let paint = theme.through(&theme.sidebar_panel);
    if theme.era.old() {
        crate::retro::retrolist::firm(r, behind_groups(theme), paint.base(), theme.sidebar_text, |r| r.fill_paint(rect, radius, &paint));
    } else {
        r.fill_paint(rect, radius, &paint);
    }
}

/// A panel's header bar (`sidebar-style: panels`) in `row`: the skin's `panel-header` paint with the
/// panel's round corners at the top (lighter when `lit`), a shine along its top, and the title in
/// bold with a slight shadow. Outlined in the accent while something dragged would go into it. `open`:
/// its group isn't folded.
pub(crate) fn paint_panel_header(r: &mut Renderer, theme: &Theme, row: Rect, title: &str, lit: bool, dropping: bool, open: bool) {
    let radius = theme.corner(row.h);
    // XP's bar lights up under the mouse; elsewhere only the title does (where that's easier to see
    // on the bar than its own colour).
    let xp = theme.era == crate::theme::Era::Xp;
    let paint = if lit && xp { theme.panel_header.lighter(if theme.dark { 0.1 } else { 0.3 }) } else { theme.through(&theme.panel_header) };
    let bar = theme.panel_header.base();
    let behind = theme.window.with_alpha(1.0).mix(bar.with_alpha(1.0), bar.a);
    let bright = lit && !xp && tags::contrast(theme.text, behind) > tags::contrast(theme.panel_header_text, behind);
    let ink = if bright { theme.text } else { theme.panel_header_text };
    // The bar reaches on below its bottom, out of sight, so only its top corners are round.
    r.push_clip(row);
    let fill = |r: &mut Renderer| {
        if xp {
            // XP's task pane: white on the left fading to blue on the right.
            let y = row.y + row.h / 2.0;
            r.fill_rect_toward(Rect::new(row.x, row.y, row.w, row.h + radius), radius, &paint, Point::new(row.x, y), Point::new(row.right(), y));
        } else {
            r.fill_paint_down(Rect::new(row.x, row.y, row.w, row.h + radius), radius, &paint, row.y, row.bottom());
        }
    };
    if theme.era.old() {
        // (Its title starts where the paint does: as see-through as that can be read.)
        crate::retro::retrolist::firm(r, behind_groups(theme), paint.first(), ink, fill);
    } else {
        fill(r);
    }
    r.pop_clip();
    if xp {
        // And its round button with the two arrows at the right end.
        crate::retro::retrolist::fold(r, theme, Point::new(row.right() - 15.0, row.y + row.h / 2.0), open, lit);
    }
    r.fill_rect(Rect::new(row.x + radius * 0.7, row.y + 1.0, (row.w - 1.4 * radius).max(0.0), 1.0), theme.highlight);
    if dropping {
        r.stroke_round_rect(row.inset(0.5, 0.5), (radius - 0.5).max(0.0), 1.0, theme.accent);
    }
    let text = Rect::new(row.x + PANEL_TITLE_IN, row.y, (row.w - PANEL_TITLE_IN - ARROW_IN - 8.0).max(0.0), row.h);
    let shade = if theme.dark { Color::rgba(0, 0, 0, 0.55) } else { Color::rgba(255, 255, 255, 0.45) };
    let style = TextStyle::new(shade).bold();
    r.text(title, Rect::new(text.x, text.y + 1.0, text.w, text.h), &style);
    r.text(title, text, &style.color(ink));
}

/// How wide the sidebar is when it shares `room` DIPs with the file list and what's beside it: as the
/// person dragged it, leaving the list its room, or else as the skin says.
pub fn width(app: &AppState, room: f32) -> f32 {
    let own = app.settings.sidebar_own_width;
    if own > 0.0 {
        fit_width(own, room - crate::rightpane::LIST_MIN)
    } else {
        app.theme.sidebar_w()
    }
}

/// `wanted`, at most `room`, and between the narrowest and widest a sidebar gets.
pub fn fit_width(wanted: f32, room: f32) -> f32 {
    wanted.min(room).clamp(SIDEBAR_WIDTHS.0, SIDEBAR_WIDTHS.1)
}

/// The path of a tag's page (extraplaces.rs), made once: every frame asks for each row's.
fn tag_path(tag: Tag) -> &'static str {
    static PATHS: std::sync::OnceLock<[String; Tag::ALL.len()]> = std::sync::OnceLock::new();
    &PATHS.get_or_init(|| Tag::ALL.map(extraplaces::tag_page))[tag as usize]
}

/// Whether a line is a Linux folder's.
fn is_linux(item: Item, app: &AppState) -> bool {
    matches!(item, Item::Extra(i) if app.extras.get(i).is_some_and(|e| e.linux))
}

/// Settings' right-click menu, with the places that can be shown again (`again`).
fn settings_menu(again: Vec<MenuItem>) -> Vec<MenuItem> {
    let mut items = vec![
        MenuItem::new(PICK_SETTINGS, "Settings\tCtrl+,"),
        MenuItem::new(PICK_SKINS, "Edit skins"),
        MenuItem::new(PICK_RULES, "Edit folder rules"),
        MenuItem::new(PICK_ABOUT, "About Glint"),
    ];
    if !again.is_empty() {
        items.push(MenuItem::separator());
        items.extend(again);
    }
    items.push(MenuItem::separator());
    items.push(MenuItem::new(PICK_EXIT, "Exit Glint\tCtrl+Q"));
    items
}

/// A line's simple icon and its colour: the accent colour, unless the skin has another one for the
/// Recycle Bin or Settings; a tag in its own.
fn simple_icon(item: Item, path: &str, app: &AppState, known: &[KnownFolder], theme: &Theme) -> (Glyph, Color) {
    match item {
        Item::Known(i) => (known.get(i).map_or(Glyph::Folder, |k| Glyph::of_place(k.name)), theme.accent),
        // A pinned drive looks like the drive.
        Item::Pin(_) => match app.drives.iter().find(|d| same_path(&d.root, path)) {
            Some(d) => (Glyph::of_drive(d.kind_name), theme.accent),
            None => (Glyph::Folder, theme.accent),
        },
        Item::Drive(i) => (app.drives.get(i).map_or(Glyph::Drive, |d| Glyph::of_drive(d.kind_name)), theme.accent),
        Item::Extra(_) if is_linux(item, app) => (Glyph::Linux, theme.accent),
        Item::Extra(_) => (Glyph::Cloud, theme.accent),
        Item::Tagged(tag) => (Glyph::Tag, tag.color()),
        Item::Network => (Glyph::Network, theme.accent),
        Item::Settings => (Glyph::Gear, theme.settings_icon),
        Item::Workspaces => (Glyph::Workspaces, theme.accent),
        Item::Bin => (Glyph::Bin { full: recycle::seen_full() == Some(true) }, theme.bin_icon),
        _ => (Glyph::Folder, theme.accent),
    }
}

/// How full a drive is (0.0 - 1.0), for its bar. Only for local disks and removable drives that
/// are ready: asking a network drive or an empty DVD drive can stall, and a full bar on every DVD
/// says nothing.
fn usage(d: &Drive) -> Option<f32> {
    let local = matches!(d.kind_name, "Local Disk" | "Removable Disk");
    (local && d.ready && d.total > 0).then(|| (1.0 - d.free as f64 / d.total as f64).clamp(0.0, 1.0) as f32)
}

/// A small drive drawn with lines, shown until the drive's own icon has arrived (or if Windows has
/// none): a flat box with a light on its right.
fn draw_drive_glyph(r: &mut Renderer, icon: Rect, outline: Color, light: Color) {
    let (x0, x1) = (icon.x + 1.5, icon.right() - 1.5);
    let (y0, y1) = (icon.y + 4.0, icon.bottom() - 3.5);
    let corners = [Point::new(x0, y0), Point::new(x1, y0), Point::new(x1, y1), Point::new(x0, y1), Point::new(x0, y0)];
    r.polyline(&corners, 1.2, outline);
    r.fill_rect(Rect::new(x1 - 4.0, (y0 + y1) / 2.0 - 0.75, 2.0, 1.5), light);
}

/// 98 / 2000's progress bar for a drive's use in `bar`: a thin sunken frame, the skin's
/// `usage-bar` inside it and `usage-fill` blocks with gaps of the face between them, as far as
/// `used` (0 to 1) reaches.
pub(crate) fn classic_usage(r: &mut Renderer, theme: &Theme, bar: Rect, used: f32) {
    let bar = Rect::new(r.snap(bar.x), r.snap(bar.y), r.snap(bar.w), r.snap(bar.h));
    let (hl, _, sh, _) = crate::retro::bevel_colours(theme, theme.toolbar);
    r.fill_paint(bar, 0.0, &theme.bar_track_paint);
    r.fill_rect(Rect::new(bar.x, bar.y, bar.w - 1.0, 1.0), sh);
    r.fill_rect(Rect::new(bar.x, bar.y, 1.0, bar.h - 1.0), sh);
    r.fill_rect(Rect::new(bar.x, bar.bottom() - 1.0, bar.w, 1.0), hl);
    r.fill_rect(Rect::new(bar.right() - 1.0, bar.y, 1.0, bar.h), hl);
    let inner = bar.inset(2.0, 2.0);
    if inner.w <= 0.0 || inner.h <= 0.0 || used <= 0.0 {
        return;
    }
    let block = (inner.h * 2.0 / 3.0).round().max(2.0);
    let reach = inner.x + (inner.w * used.min(1.0)).max(block);
    let mut x = inner.x;
    while x < reach && x < inner.right() {
        let w = block.min(inner.right() - x);
        r.fill_paint(Rect::new(x, inner.y, w, inner.h), 0.0, &theme.usage_fill);
        x += block + 2.0;
    }
}

/// A small bin drawn with lines, until Windows' Recycle Bin icon has arrived: a lid and a tapered can.
fn draw_bin_glyph(r: &mut Renderer, icon: Rect, color: Color) {
    let (l, t) = (icon.x, icon.y);
    r.polyline(&[Point::new(l + 2.5, t + 4.0), Point::new(l + 13.5, t + 4.0)], 1.2, color);
    r.polyline(&[Point::new(l + 6.5, t + 4.0), Point::new(l + 6.5, t + 2.5), Point::new(l + 9.5, t + 2.5), Point::new(l + 9.5, t + 4.0)], 1.2, color);
    r.polyline(&[Point::new(l + 4.0, t + 5.5), Point::new(l + 5.0, t + 14.0), Point::new(l + 11.0, t + 14.0), Point::new(l + 12.0, t + 5.5)], 1.2, color);
}

/// Two paths are the same folder ("C:\Users\Me" and "c:\users\me\").
fn same_path(a: &str, b: &str) -> bool {
    eq_ignore_case(a.trim_end_matches('\\'), b.trim_end_matches('\\'))
}

/// `path` is somewhere inside `place` (not `place` itself).
fn is_inside(path: &str, place: &str) -> bool {
    let place = place.trim_end_matches('\\');
    let n = place.len();
    path.len() > n && path.is_char_boundary(n) && path.as_bytes()[n] == b'\\' && eq_ignore_case(&path[..n], place)
}

/// Equal apart from upper/lower case, also for letters like "Ü" (Windows paths ignore case).
fn eq_ignore_case(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || a.chars().flat_map(char::to_lowercase).eq(b.chars().flat_map(char::to_lowercase))
}

// ---------------------------------------------------------------- icons, off the UI thread

/// Looks places' icons up on a background thread and hands them to the icon cache as they arrive.
struct IconLoader {
    tx: Sender<(String, Option<LoadedIcon>)>,
    rx: Receiver<(String, Option<LoadedIcon>)>,
    /// The window to repaint when an icon arrives (0 until the window exists).
    hwnd: Arc<AtomicIsize>,
    /// Every path asked for, with what the place was called then: a drive is asked again when its
    /// name changes (a disc went in, a USB stick was swapped for another), the Recycle Bin when it
    /// turns full or empty.
    asked: HashMap<String, String>,
    /// Icons that arrived, by path (None: Windows has no icon for it).
    got: HashMap<String, Option<IconId>>,
}

impl IconLoader {
    fn new() -> IconLoader {
        let (tx, rx) = channel();
        IconLoader { tx, rx, hwnd: Arc::new(AtomicIsize::new(0)), asked: HashMap::new(), got: HashMap::new() }
    }

    fn set_window(&self, hwnd: HWND) {
        self.hwnd.store(hwnd.0 as isize, Ordering::SeqCst);
    }

    /// The icon for a path, once it's here.
    fn get(&self, path: &str) -> Option<IconId> {
        self.got.get(path).copied().flatten()
    }

    /// Starts looking up the icons of these (path, name) places that haven't been asked for yet.
    fn ask<'a>(&mut self, places: impl Iterator<Item = (&'a str, &'a str)>) {
        let mut batch = Vec::new();
        for (path, name) in places {
            if path.is_empty() || self.asked.get(path).is_some_and(|n| n == name) {
                continue;
            }
            self.asked.insert(path.to_string(), name.to_string());
            batch.push(path.to_string());
        }
        if batch.is_empty() {
            return;
        }
        let (tx, hwnd, paths) = (self.tx.clone(), self.hwnd.clone(), batch.clone());
        let started = std::thread::Builder::new().name("sidebar icons".into()).spawn(move || {
            let _com = ComGuard::init();
            for path in paths {
                let icon = icons::load_path_icon(&path);
                // Send first, then wake the window: if the window doesn't exist yet, its first
                // frame picks the icon up anyway.
                if tx.send((path, icon)).is_err() {
                    return;
                }
                crate::preview::thumbs::repaint(&hwnd);
            }
        });
        if started.is_err() {
            // No thread to be had right now: forget these, so the next frame asks again.
            for path in batch {
                self.asked.remove(&path);
            }
        }
    }

    /// Puts icons that arrived into the shared cache.
    fn receive(&mut self, cache: &Icons) {
        while let Ok((path, icon)) = self.rx.try_recv() {
            let id = icon.map(|icon| cache.adopt(&path, Some(icon)));
            // Keep a drive's old picture if its new lookup found nothing.
            if id.is_some() || !self.got.contains_key(&path) {
                self.got.insert(path, id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    fn drive(root: &str) -> Drive {
        Drive { root: root.into(), name: format!("Local Disk ({})", &root[..2]), kind_name: "Local Disk", total: 100, free: 50, ready: true, ejectable: false }
    }

    /// A sidebar 210 x `h` at (0, 80) with three places, two pins and two drives, and its app.
    fn sidebar(h: f32) -> (Sidebar, AppState, Ctx) {
        let mut app = AppState::for_tests(Settings { pinned: vec!["C:\\A".into(), "C:\\B".into()], ..Default::default() });
        app.drives = vec![drive("C:\\"), drive("D:\\")];
        let mut s = Sidebar::new();
        s.known = ["Home", "Desktop", "Music"].into_iter().map(|name| KnownFolder { name, path: format!("C:\\Me\\{name}") }).collect();
        let ctx = Ctx { hwnd: HWND::default(), scale: 1.0, now: 0.0, maximized: false, active: true };
        s.layout(Rect::new(0.0, 80.0, 210.0, h), &ctx, &app);
        (s, app, ctx)
    }

    fn lines(s: &Sidebar) -> Vec<Item> {
        s.items.iter().map(|p| p.item).collect()
    }

    fn at(s: &Sidebar, item: Item, x: f32) -> MouseEvent {
        let row = s.row_of(item).unwrap_or_else(|| panic!("no {item:?}"));
        MouseEvent { pos: Point::new(x, row.y + row.h / 2.0), button: MouseButton::Left, mods: Default::default(), wheel: 0.0 }
    }

    /// The eject button: on a drive that can be taken out only, as the skin says, and it ejects only
    /// when the mouse button also comes up on it. Beside it the line opens the drive.
    #[test]
    fn the_eject_button_ejects_its_drive() {
        let (mut s, mut app, ctx) = sidebar(900.0);
        app.drives[1].ejectable = true;
        s.rebuild(&app);
        let rect = |s: &Sidebar, app: &AppState, i: usize, hovered: bool| s.eject_rect(Item::Drive(i), s.row_of(Item::Drive(i)).unwrap(), hovered, app);
        assert_eq!(rect(&s, &app, 0, true), None, "the PC's own disk");
        let b = rect(&s, &app, 1, false).expect("shown without the mouse");
        let row = s.row_of(Item::Drive(1)).unwrap();
        assert!(b.x > row.x && b.right() <= row.right() && b.y >= row.y && b.bottom() <= row.bottom(), "inside its line");
        let on = MouseEvent { pos: Point::new(b.x + b.w / 2.0, b.y + b.h / 2.0), button: MouseButton::Left, mods: Default::default(), wheel: 0.0 };
        let beside = MouseEvent { pos: Point::new(b.x - 30.0, on.pos.y), ..on };

        assert!(matches!(s.mouse_down(&ctx, &on, &mut app), Effect::Redraw), "nothing happens yet");
        assert!(matches!(s.mouse_up(&ctx, &on, &mut app), Effect::Command(Command::Eject(d)) if d == "D:\\"));
        assert!(matches!(s.mouse_up(&ctx, &on, &mut app), Effect::None), "only once");
        s.mouse_down(&ctx, &on, &mut app);
        assert!(matches!(s.mouse_up(&ctx, &beside, &mut app), Effect::Redraw), "moved away: not ejected");
        assert!(matches!(s.mouse_down(&ctx, &beside, &mut app), Effect::Command(Command::Navigate(d)) if d == "D:\\"));
        let right = MouseEvent { button: MouseButton::Right, ..on };
        assert!(matches!(s.mouse_down(&ctx, &right, &mut app), Effect::Menu(_)), "the line's own menu");

        s.eject_button = EjectButton::Hover;
        assert_eq!(rect(&s, &app, 1, false), None);
        assert_eq!(rect(&s, &app, 1, true), Some(b));
        s.eject_button = EjectButton::Never;
        assert_eq!(rect(&s, &app, 1, true), None);
        assert!(s.eject_at(on.pos, &app).is_none());
    }

    /// A skin's `eject-button` reaches the sidebar; without one the button always shows.
    #[test]
    fn the_skin_says_when_the_eject_button_shows() {
        let (mut s, mut app, _) = sidebar(900.0);
        assert_eq!(s.eject_button, EjectButton::Always);
        for (word, want) in [("hover", EjectButton::Hover), ("never", EjectButton::Never), ("always", EjectButton::Always)] {
            let own = [("eject-button".to_string(), (word.to_string(), 1))].into_iter().collect();
            app.theme.parts = crate::skin::parts::read(&own, &Default::default(), &mut Vec::new());
            s.rebuild(&app);
            assert_eq!(s.eject_button, want);
        }
    }

    /// Settings is marked while its tab is on screen, not while a folder's tab is.
    #[test]
    fn settings_is_marked_only_while_it_is_on_screen() {
        let (s, mut app, _) = sidebar(900.0);
        app.settings_tab = true;
        app.settings_shown = true;
        assert_eq!(s.current_place(&app), Some(Item::Settings));
        app.settings_shown = false;
        assert_ne!(s.current_place(&app), Some(Item::Settings));
    }

    #[test]
    fn the_groups_come_in_their_order() {
        let (mut s, mut app, _) = sidebar(900.0);
        use Item::*;
        assert_eq!(lines(&s), [Workspaces, QuickHeading, Known(0), Known(1), Known(2), PinnedHeading, Pin(0), Pin(1), PcHeading, Drive(0), Drive(1), Network, Bin, Settings]);
        app.extras = vec![extraplaces::Extra { name: "OneDrive - Personal".into(), path: "C:\\Me\\OneDrive".into(), linux: false }, extraplaces::Extra { name: "Ubuntu".into(), path: "\\\\wsl.localhost\\Ubuntu".into(), linux: true }];
        app.tags.set(&["C:\\x".to_string()], Some(Tag::Blue));
        s.rebuild(&app);
        assert_eq!(lines(&s)[11..], [Network, CloudHeading, Extra(0), Extra(1), TagsHeading, Tagged(Tag::Blue), Bin, Settings]);
        assert_eq!(s.path_of(Tagged(Tag::Blue), &app), Some("glint:tag:blue"));
        // The last tag gone, its heading goes too; so does Cloud and Linux.
        app.tags.set(&["C:\\x".to_string()], None);
        app.extras.clear();
        s.rebuild(&app);
        assert_eq!(lines(&s).len(), 14);
    }

    /// The workspaces row: a click lists them, a right-click is about the open one, and it can be
    /// hidden and shown again.
    #[test]
    fn the_workspaces_row_lists_them_and_can_be_hidden() {
        let (mut s, mut app, ctx) = sidebar(900.0);
        let labels = |e: Effect| match e {
            Effect::Menu(m) => m.items.into_iter().filter(|i| !i.label.is_empty()).map(|i| i.label).collect::<Vec<_>>(),
            _ => panic!("no menu"),
        };
        let left = at(&s, Item::Workspaces, 40.0);
        let right = MouseEvent { button: MouseButton::Right, ..left };
        assert_eq!(labels(s.mouse_down(&ctx, &left, &mut app)), ["Save tabs as a workspace"]);
        assert_eq!(labels(s.mouse_down(&ctx, &right, &mut app)), ["Hide from sidebar"]);
        let one = crate::settings::Workspace { name: "Work".into(), tabs: vec![crate::settings::SavedTab::from_path("C:\\")], ..Default::default() };
        app.settings.workspaces.push(one);
        app.settings.open_workspace = Some("Work".into());
        assert_eq!(labels(s.mouse_down(&ctx, &left, &mut app)), ["Work\t1 tab", "Save tabs as a workspace", "Leave workspace"]);
        assert_eq!(labels(s.mouse_down(&ctx, &right, &mut app)), ["Rename", "Remove", "Hide from sidebar"]);
        assert_eq!(s.drop_target(left.pos, &app), None);

        s.menu_pick(&ctx, MENU_PLACE, PICK_HIDE_WORKSPACES, &mut app);
        s.rebuild(&app);
        assert_eq!(lines(&s)[0], Item::QuickHeading);
        assert_eq!(s.menu_items(Item::QuickHeading, None, &app).iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), ["Show Workspaces"]);
        s.menu_pick(&ctx, MENU_PLACE, PICK_SHOW_WORKSPACES, &mut app);
        s.rebuild(&app);
        assert_eq!(lines(&s)[0], Item::Workspaces);
    }

    #[test]
    fn a_folded_group_is_its_heading() {
        let (mut s, mut app, ctx) = sidebar(900.0);
        let e = at(&s, Item::PinnedHeading, 30.0);
        assert!(matches!(s.mouse_down(&ctx, &e, &mut app), Effect::Redraw));
        assert!(app.is_heading_folded("pinned"));
        assert!(!lines(&s).contains(&Item::Pin(0)) && lines(&s).contains(&Item::Drive(0)));
        // Folders dropped on it are still pinned.
        assert_eq!(s.drop_target(at(&s, Item::PinnedHeading, 30.0).pos, &app), Some(DropTarget::Pin));
        let e = at(&s, Item::PinnedHeading, 200.0);
        s.mouse_down(&ctx, &e, &mut app);
        assert!(!app.is_heading_folded("pinned") && lines(&s).contains(&Item::Pin(1)));
    }

    /// The words "This PC" show all drives; the rest of that row folds it.
    #[test]
    fn this_pc_opens_on_its_words_and_folds_beside_them() {
        let (mut s, mut app, ctx) = sidebar(900.0);
        let e = at(&s, Item::PcHeading, 30.0);
        assert!(matches!(s.mouse_down(&ctx, &e, &mut app), Effect::Command(Command::Navigate(p)) if p.is_empty()));
        assert!(!app.is_heading_folded("pc"));
        let e = at(&s, Item::PcHeading, 195.0);
        s.mouse_down(&ctx, &e, &mut app);
        assert!(app.is_heading_folded("pc"));
        assert!(!lines(&s).contains(&Item::Drive(0)) && !lines(&s).contains(&Item::Network));
    }

    /// With the headings hidden nothing could unfold a group, so it isn't folded.
    #[test]
    fn hidden_headings_fold_nothing() {
        let (mut s, mut app, _) = sidebar(900.0);
        app.toggle_heading("pinned");
        let own = [("sidebar-headings".to_string(), ("hidden".to_string(), 1))].into();
        app.theme.parts = crate::skin::parts::read(&own, &HashMap::new(), &mut Vec::new());
        s.rebuild(&app);
        assert!(lines(&s).contains(&Item::Pin(0)));
    }

    /// The Recycle Bin and Settings stay at the bottom however far the rest is scrolled, and the rest
    /// never shows or is clicked under them.
    #[test]
    fn the_bottom_block_stays_put() {
        let (mut s, app, _) = sidebar(260.0);
        assert!(s.max_scroll() > 0.0);
        let bin = s.row_of(Item::Bin).unwrap();
        let settings = s.row_of(Item::Settings).unwrap();
        assert!(bin.y >= s.view().bottom() && settings.y == bin.bottom() && settings.bottom() <= s.rect.bottom());
        for scroll in [0.0, 40.0, s.max_scroll()] {
            s.scroll = scroll;
            assert_eq!(s.row_of(Item::Bin), Some(bin));
            let hit = |y: f32| s.item_at(Point::new(40.0, y)).map(|i| s.items[i].item);
            assert_eq!(hit(bin.y + 2.0), Some(Item::Bin));
            assert_eq!(hit(settings.bottom() - 2.0), Some(Item::Settings));
            assert!(!hit(s.view().bottom() - 1.0).is_some_and(Item::fixed));
        }
        // Scrolled to the end, the last row that scrolls is wholly above it.
        assert!(s.row_of(Item::Network).unwrap().bottom() <= s.view().bottom());
        assert_eq!(s.drop_target(Point::new(40.0, bin.y + 2.0), &app), Some(DropTarget::RecycleBin));
        assert_eq!(s.drop_target(Point::new(40.0, settings.y + 2.0), &app), None);
    }

    /// When all the lines fit and only the empty room after them doesn't, nothing scrolls: the box of
    /// the first row (Workspaces) under the mouse keeps its top edge.
    #[test]
    fn the_empty_room_after_the_last_line_never_scrolls() {
        for panels in [false, true] {
            let (mut s, mut app, ctx) = sidebar(900.0);
            if panels {
                app.theme.sidebar_style = crate::theme::SidebarStyle::Panels;
                s.rebuild(&app);
                assert!(s.panels);
            }
            let spare = if panels { PANEL_MARGIN } else { BOTTOM_PAD };
            let fits = s.content_h + s.fixed_h;
            for (short, scrolls) in [(0.0, false), (2.0, false), (spare, false), (spare + 1.0, true)] {
                s.layout(Rect::new(0.0, 80.0, 210.0, fits - short), &ctx, &app);
                let down = MouseEvent { wheel: -3.0, ..at(&s, Item::Workspaces, 40.0) };
                s.wheel(&ctx, &down, &mut app);
                s.tick(1000.0, &mut app);
                s.rebuild(&app);
                assert_eq!(s.scroll > 0.0, scrolls, "{short} too short, panels: {panels}");
                let last = s.row_of(Item::Network).unwrap().bottom();
                assert!(last <= s.view().bottom() + 0.01, "the last line shows whole: {short}, panels: {panels}");
            }
        }
    }

    /// An outlined row at the sidebar's top or bottom is wholly inside the sidebar's round corners.
    #[test]
    fn round_corners_never_cut_an_outline() {
        for look in ["band", "rounded", "outline"] {
            for (panel, row) in [(0, 0), (10, 0), (10, 7), (16, 0), (16, 3), (16, 16), (4, 1)] {
                let (mut s, mut app, _) = sidebar(900.0);
                let own = [("selection-look", look.to_string()), ("hover-look", "outline".into()), ("panel-radius", panel.to_string()), ("row-radius", row.to_string())];
                let own = own.into_iter().map(|(k, v)| (k.to_string(), (v, 1))).collect();
                app.theme.parts = crate::skin::parts::read(&own, &Default::default(), &mut Vec::new());
                s.rebuild(&app);
                let big = app.theme.panel_corner();
                let clear = |x: f32, y: f32, r: f32| (big - x - r).max(0.0).hypot((big - y - r).max(0.0)) + r <= big.max(r) + 0.01;
                let (b, r) = crate::toolbar::pathbar::row_shape(&app.theme, s.row_of(Item::Workspaces).unwrap(), 0.0);
                let what = format!("{look}, panel {panel}, row {row}");
                assert!(clear(s.rect.right() - b.right(), b.y - s.rect.y, r), "top: {what}");
                let (b, r) = crate::toolbar::pathbar::row_shape(&app.theme, s.row_of(Item::Settings).unwrap(), 0.0);
                assert!(clear(s.rect.right() - b.right(), s.rect.bottom() - b.bottom(), r), "bottom: {what}");
            }
        }
    }

    #[test]
    fn a_hidden_recycle_bin_stays_hidden_and_can_come_back() {
        let (mut s, mut app, ctx) = sidebar(900.0);
        app.set_place_hidden(BIN_ID, true);
        s.rebuild(&app);
        assert!(!lines(&s).contains(&Item::Bin) && lines(&s).contains(&Item::Settings));
        let items = s.menu_items(Item::QuickHeading, None, &app);
        assert_eq!(items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), ["Show Recycle Bin"]);
        s.menu_for = Some(MenuFor { item: Item::QuickHeading, path: None });
        s.menu_pick(&ctx, MENU_PLACE, items[0].id, &mut app);
        assert!(!app.is_place_hidden(BIN_ID));
    }

    #[test]
    fn the_width_is_the_persons_or_the_skins() {
        let mut app = AppState::for_tests(Settings::default());
        assert_eq!(width(&app, 1000.0), app.theme.sidebar_w());
        app.settings.sidebar_own_width = 320.0;
        assert_eq!(width(&app, 1000.0), 320.0);
        assert_eq!(width(&app, 500.0), 500.0 - crate::rightpane::LIST_MIN, "the list keeps its room");
        assert_eq!(width(&app, 200.0), 140.0, "never narrower than the narrowest");
        assert_eq!(fit_width(20.0, 900.0), 140.0);
        assert_eq!(fit_width(999.0, 900.0), 400.0);
    }

    /// An icon that would vanish on its row takes the name's colour.
    #[test]
    fn a_simple_icon_can_be_seen() {
        let (s, mut app, _) = sidebar(900.0);
        let accent = app.theme.accent;
        assert_eq!(s.readable(accent, false, &app.theme), accent);
        app.theme.sidebar_selection = crate::theme::Paint::Flat(accent.with_alpha(1.0));
        assert_eq!(s.readable(accent, true, &app.theme), app.theme.sidebar_selection_text);
    }

    /// Drives, Network, the Recycle Bin and Settings have the same colour as the folders above them.
    #[test]
    fn the_simple_icons_share_one_colour() {
        let (s, mut app, _) = sidebar(900.0);
        for item in [Item::Known(0), Item::Drive(0), Item::Network, Item::Bin, Item::Settings, Item::Workspaces] {
            assert_eq!(simple_icon(item, "", &app, &s.known, &app.theme).1, app.theme.accent, "{item:?}");
        }
        // (The Recycle Bin and Settings can have their own.)
        app.theme.bin_icon = app.theme.muted;
        assert_eq!(simple_icon(Item::Bin, "", &app, &s.known, &app.theme).1, app.theme.muted);
        assert_eq!(simple_icon(Item::Settings, "", &app, &s.known, &app.theme).1, app.theme.accent);
    }

    /// Settings at the bottom has the menu the toolbar's Settings button had.
    #[test]
    fn settings_has_its_menu() {
        let words = |again| settings_menu(again).into_iter().map(|i| i.label).collect::<Vec<_>>();
        assert_eq!(words(Vec::new()), ["Settings\tCtrl+,", "Edit skins", "Edit folder rules", "About Glint", "", "Exit Glint\tCtrl+Q"]);
        assert_eq!(words(vec![MenuItem::new(99, "Show Home")])[4..6], ["", "Show Home"]);
    }
}
