//! Settings (Ctrl+, or Settings at the sidebar's bottom): a tab of the main window, or a window of its
//! own on top of it ("Display settings as"), drawn by Glint like everything else. Its pages
//! (`pages::PAGES`) are a list down the left with a search box over it; a page shows all its settings
//! at once, sorted in groups, with "Reset this page" beside its name. A change applies at once and is
//! saved like any other choice.
//!
//! - It is as see-through as a folder: the skin's wallpaper and waves show behind it just as they do
//!   behind the file list (`paint_ground`).
//! - "Option style" says whether a few short choices stand side by side or in a drop-down
//!   (kit/options.rs, shared with the skin editor).
//! - The skins that look like an old Windows have that Windows' group boxes, ticks and round buttons
//!   instead of cards and switches.
//! - Too narrow for the list, only the pages' pictures show, and the search box is over the page.
//!
//! How it fits in:
//! - **The tab is a child window.** It is this same window, made as a child of the main one and laid
//!   over the room right of the sidebar while its tab is the current one (`fit`, called by
//!   `window::Window::sync_settings_tab`); the folder's list sits untouched under it.
//! - **One state, one guard.** The window's state (`SettingsWindow`) lives in the main window's
//!   state, and its messages go through the main window's re-entrancy guard
//!   (`window::settings_message`). So it changes `app.settings` directly, and the main window
//!   notices and saves, as for any other change - and the two windows can never hold their state
//!   twice at once.
//! - **Nothing modal inside a message.** A drop-down's list is a native popup menu and BROWSE shows
//!   Windows' folder picker; both run their own message loop. They come back to the main window as
//!   [`Job`]s, which it runs after the message, outside its guard ([`run_job`]), and the result
//!   comes back through `job_done`.
//! - **Never waiting for the disk.** Which terminals are installed, how big the cache is, clearing
//!   it, switching Portable and making a folder before it's opened are done on background threads;
//!   their results are posted back (WM_APP_BG).
//! - What is on the pages, what works yet and what a change does is in settingswin/pages.rs. The
//!   controls are drawn with kit.rs.
//!
//! Keyboard: Tab / Shift+Tab move between the search box, the pages and the controls; on the pages,
//! Up and Down change the page and Right goes into it; Up and Down move between controls on a page,
//! Left and Right between choices side by side; Space or Enter flips a switch, picks a choice, opens
//! a drop-down (also Alt+Down or F4) or presses a button; Ctrl+F goes to the search box; Ctrl+Tab
//! and Ctrl+PgDn / PgUp change the page; PgUp, PgDn, Home and End scroll; Esc closes. Arrows never
//! change a setting by themselves.

pub mod bugreport;

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, CreateSolidBrush, DeleteObject, GetMonitorInfoW, InvalidateRect, MonitorFromRect, MonitorFromWindow, RedrawWindow, ScreenToClient,
    SetBkColor, SetTextColor, ValidateRect, COLOR_WINDOW, HDC, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, RDW_ALLCHILDREN,
    RDW_INVALIDATE, RDW_UPDATENOW,
};
use windows::Win32::Storage::FileSystem::GetDriveTypeW;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK, VK_CONTROL, VK_DOWN, VK_END, VK_ESCAPE,
    VK_F4, VK_HOME, VK_LEFT, VK_MENU, VK_NEXT, VK_OEM_COMMA, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::Shell::{
    DefSubclassProc, FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName, SetWindowSubclass, FOS_FORCEFILESYSTEM,
    FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetParent, GetWindow, GetWindowRect, IsChild, IsIconic, IsZoomed, SetCursor,
    KillTimer, LoadCursorW, LoadIconW, PostMessageW, RegisterClassExW, SetTimer, SetWindowPos, ShowWindow, GW_OWNER, HTCLIENT, HTTRANSPARENT,
    IDC_ARROW, MINMAXINFO, SIZE_MINIMIZED, SWP_FRAMECHANGED, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
    SW_RESTORE, SW_SHOW, WA_INACTIVE, WINDOW_EX_STYLE, WM_ACTIVATE, WM_APP, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT,
    WM_DPICHANGED, WM_ERASEBKGND, WM_EXITSIZEMOVE, WM_GETMINMAXINFO, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_NCCALCSIZE, WM_NCHITTEST, WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR, WM_SIZE, WM_SYSCHAR, WM_SYSKEYDOWN, WM_TIMER, WM_XBUTTONUP,
    WNDCLASSEXW, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_SYSMENU, WS_THICKFRAME,
};

use crate::menu::lucide;
use crate::render::{Renderer, Align, FrameResult, TextStyle};
use crate::theme::{size, Color, Place, Theme};
use crate::ui::{Point, Command, MenuItem, Rect};
use serde_json::{Map, Value};
use crate::app::AppState;
use crate::kit::{self, droplist, options, size as ksize, Look, Scroller};
use crate::{frame, log, life, update, shell};
use crate::frame::{hi_word, lo_word};
use crate::settings::{self, Settings, SettingsOpens, Terminal};
use crate::kit::textbox::{self, TextBox, TextEvent, TextEventKind, WM_APP_TEXT};

// Settings > About > Updates (update.rs).

mod pages;

pub use pages::{findable, title_of, ABOUT, ABOUT_ROW, PAGES};
use pages::{Act, Ctl, Facts, Item, Row};

/// The window's title (what Alt+Tab and the taskbar's thumbnails would call it).
pub const TITLE: &str = "Glint settings";
/// The page list: how wide it is at least, its margins, its rows (and how low they get in a low
/// window), and where a page's picture and name start in one.
const NAV_W: f32 = 196.0;
const NAV_PAD_X: f32 = 10.0;
const NAV_PAD_TOP: f32 = 12.0;
const NAV_ROW: f32 = 34.0;
const NAV_ROW_MIN: f32 = 24.0;
const NAV_GAP: f32 = 3.0;
const NAV_ICON_X: f32 = 10.0;
const NAV_TEXT_X: f32 = 36.0;
/// Narrower than this, only the pages' pictures show, in a column this wide.
const LIST_MIN_W: f32 = 460.0;
const NAV_NARROW_W: f32 = 50.0;
/// The search box, and the space under it.
const SEARCH_H: f32 = 32.0;
const SEARCH_GAP: f32 = 12.0;
/// The page's margins, room kept free for the scrollbar, and how wide its cards get.
const PAD_X: f32 = 24.0;
const PAD_X_NARROW: f32 = 12.0;
const PAD_TOP: f32 = 16.0;
const PAD_BOTTOM: f32 = 20.0;
const GUTTER: f32 = 8.0;
const CARD_MAX_W: f32 = 760.0;
/// The page's name.
const PAGE_TITLE_H: f32 = 32.0;
const PAGE_TITLE_FONT: f32 = 20.0;
/// A group's heading: the space over it, its height, and the space under it.
const HEADING_TOP: f32 = 13.0;
const HEADING_H: f32 = 17.0;
const HEADING_GAP: f32 = 6.0;
/// A row on a card: its least height, the space at its sides and over and under what's in it, and
/// how far one that belongs to the row above it is pulled in.
const CARD_ROW_H: f32 = 38.0;
const CARD_PAD: f32 = 13.0;
const CARD_PAD_Y: f32 = 5.0;
const CARD_INDENT: f32 = 19.0;
/// Between a row's words and its control, and between two controls.
const CONTROL_GAP: f32 = 14.0;
const PAIR_GAP: f32 = 8.0;
/// A row's words get at least this much room beside a control, else the control goes under them.
const WORDS_MIN: f32 = 110.0;
/// Several to pick from go under the words when there's less room than this beside them.
const PICKS_MIN: f32 = 230.0;
/// An older Windows' group boxes: the space inside and between them, their rows, round buttons and
/// ticks, and how far a row that belongs to the one above it is pulled in.
const GROUP_PAD: f32 = 10.0;
const GROUP_GAP: f32 = 10.0;
const BOX_ROW_H: f32 = 26.0;
const OPTION_H: f32 = 22.0;
const INDENT: f32 = 20.0;
const CHECK: f32 = 13.0;
const CHECK_GAP: f32 = 8.0;
const BOX_CTL_H: f32 = 22.0;
/// A line of a title and of a note.
const TITLE_LINE: f32 = 17.0;
const NOTE_LINE: f32 = 15.0;
/// Drop-downs are as wide as their longest choice, within these.
const DROPDOWN_MIN: f32 = 150.0;
const DROPDOWN_MAX: f32 = 260.0;
/// The window's size at first, and the smallest it gets (DIPs).
const FLOAT_W: f32 = 660.0;
const FLOAT_H: f32 = 430.0;
const MIN_W: f32 = 500.0;
const MIN_H: f32 = 340.0;
/// The title bar's height in Glint's own skins.
const PLAIN_TITLE_H: f32 = 36.0;

thread_local! {
    /// Settings is a tab, and how high its title bar is as a window of its own, for the window's own
    /// messages (`hit_test`).
    static TAB: Cell<bool> = const { Cell::new(true) };
    static TITLE_BAR_H: Cell<f32> = const { Cell::new(size::TITLE_H) };
}

/// The colour behind the text boxes: a folder's page in Glint's own skins, else the window's.
fn ground(theme: &Theme) -> Color {
    if options::plain(theme) {
        // (A see-through list colour shows the window's under it.)
        let over = theme.panel_paint.base();
        theme.window.mix(over.with_alpha(1.0), over.a)
    } else {
        theme.window
    }
}

/// One notch of the mouse wheel scrolls this far.
const WHEEL_STEP: f32 = 96.0;
/// The text boxes' ids (textbox.rs: 400-499 belong to the Settings window).
const FOLDER_BOX: u16 = 400;
const SEARCH_BOX: u16 = 401;
/// The text of the title line.
const TITLE_FONT: f32 = 12.0;

/// Results of background work for this window (see `post`).
const WM_APP_BG: u32 = WM_APP + 50;
/// Tab pressed in the text box (its own subclass tells the window; see `tab_proc`).
const WM_APP_TAB: u32 = WM_APP + 51;
/// CLEAR and RESET THIS PAGE must be pressed a second time within this many seconds.
const CLEAR_CONFIRM_SECONDS: f64 = 8.0;
/// Trying to draw again after the graphics card refused a frame.
const RETRY_TIMER: usize = 1;

thread_local! {
    /// The text box's colours (background COLORREF, text COLORREF, brush), for WM_CTLCOLOREDIT.
    static EDIT_COLORS: Cell<(u32, u32, isize)> = const { Cell::new((0, 0, 0)) };
}

/// Something the main window does for this window after the message (see the module comment).
#[derive(Clone, Debug)]
pub enum Job {
    /// Show this window (just made): cloaked until its first frame, like the main window.
    Show,
    /// Bring it to the front (Ctrl+, while it's open).
    Activate,
    /// A drop-down's list, opened under its box (`.1`, client DIPs; `.0.under` is filled in then).
    Drop(droplist::DropList, Rect),
    /// Windows' folder picker, starting in this folder.
    PickFolder(String),
    /// Put the window here (after a DPI change).
    Place(RECT),
    Close,
}

/// What a job brought back.
#[derive(Clone, Debug, PartialEq)]
pub enum JobDone {
    Nothing,
    /// The menu item picked (0: none).
    Picked(u32),
    /// The folder picked in Windows' folder picker.
    Folder(String),
}

/// What the main window should do after this window handled something.
#[derive(Clone, Debug)]
pub enum Ask {
    /// An app or window command (light or dark, open a folder in a tab).
    Command(Command),
    Job(Job),
    /// Paint the main window again (a setting it shows changed).
    RedrawMain,
}

/// Results of background work.
#[derive(Debug)]
enum Bg {
    Terminals([bool; 6]),
    CacheSize(u64),
    /// CLEAR is done: the bytes left (files in use).
    Cleared(u64),
    Portable(Result<String, String>),
    /// The folder exists now (it was made if needed): open it in a tab.
    Open(String),
}

/// Background results waiting for their window: (the window's number, the result).
static RESULTS: Mutex<Vec<(u64, Bg)>> = Mutex::new(Vec::new());
/// Each Settings window gets a number of its own, so a result meant for one that was closed meanwhile
/// never reaches the next one (which may even get the same window handle).
static NEXT_SERIAL: AtomicU64 = AtomicU64::new(1);

/// Where a background job sends its result: the window's handle (to wake it) and its number.
#[derive(Clone, Copy)]
struct Poster {
    hwnd: isize,
    serial: u64,
}

/// Hands a background result to the window and wakes it.
fn post(to: Poster, bg: Bg) {
    RESULTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((to.serial, bg));
    // SAFETY: posting to a window by handle; if it's gone the message is simply dropped.
    unsafe {
        let _ = PostMessageW(Some(HWND(to.hwnd as *mut _)), WM_APP_BG, WPARAM(0), LPARAM(0));
    }
}

/// A place in the window that can have the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spot {
    /// The search box (a real Windows EDIT, which then has the keyboard itself).
    Search,
    /// The pages.
    Nav,
    /// "Reset this page", beside the page's name.
    Reset,
    /// A control of row `.0`.
    Ctl(usize, Part),
}

/// Which of a row's controls: the main one, the second (BROWSE next to the text box, the switch next
/// to EDIT), or one of a choice's buttons (by its number in the choices).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Main,
    Second,
    Option(usize),
}

/// What is under the mouse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hot {
    Close,
    Nav(usize),
    Ctl(usize, Part),
    Thumb,
    Reset,
    /// A row's (i).
    Info(usize),
}

/// How a row's control is shown (`Style`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    /// A tick with the title beside it (an on/off setting; a button beside it for EDIT).
    Tick,
    /// The title with a switch on the right (a button before it for EDIT).
    Switch,
    /// The title, then a round button for each choice under it.
    Radios,
    /// The title with its choices side by side on the right.
    Choices,
    /// The title with a button for each of several to pick from.
    Picks,
    /// The title with its control on the right (a drop-down, a button), or nothing.
    Plain,
    /// The start folder's text box with BROWSE.
    Folder,
    /// A shortcut that can't be changed: what it does, then its keys.
    Keys,
}

/// Drawn parts of a page other than rows, in page coordinates (y from the top of the scrolling page).
#[derive(Clone, Debug)]
enum Block {
    /// The page's name at its top.
    Title(Rect, String),
    /// A group's heading, and the card its rows are on; the line between two rows.
    Heading(Rect, String),
    Card(Rect),
    Line(Rect),
    /// An older Windows' group box with its title on its top line.
    Group(Rect, String),
    /// A line of text on its own ("No settings found.").
    Note(Rect, String),
}

/// How the rows are shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Style {
    /// On cards, with switches (else in an older Windows' group boxes, with ticks).
    cards: bool,
    /// "Option style": a few short choices as buttons, not in a drop-down.
    buttons: bool,
}

/// A row as laid out.
#[derive(Clone, Debug)]
struct Placed {
    row: Row,
    shape: Shape,
    /// The whole row, in page coordinates.
    rect: Rect,
    title: Vec<String>,
    note: Vec<String>,
    /// Where the text starts (across, and down from the row's top), and how wide it may be.
    text_x: f32,
    text_y: f32,
    text_w: f32,
    /// The controls (page coordinates): a drop-down, button or text box, and the second one; for a
    /// tick its box (`main`), and what a click takes (`hit`: the box and its title). For a shortcut
    /// that can't be changed, `hit` is where its keys are.
    main: Option<Rect>,
    second: Option<Rect>,
    hit: Option<Rect>,
    /// A button for each choice, in their order, and what a click on each takes (a round button's
    /// words too); what choices side by side lie on.
    options: Vec<Rect>,
    option_hits: Vec<Rect>,
    strip: Option<Rect>,
    /// It can be used (the switch it depends on is on).
    enabled: bool,
    /// The (i) after the title (`Row::info`), page coordinates.
    info: Option<Rect>,
}

impl Placed {
    fn rect_of(&self, part: Part) -> Option<Rect> {
        match part {
            Part::Main => self.main,
            Part::Second => self.second,
            Part::Option(n) => self.options.get(n).copied(),
        }
    }

    /// What a click on `part` takes.
    fn hit_of(&self, part: Part) -> Option<Rect> {
        match part {
            Part::Option(n) => self.option_hits.get(n).copied(),
            p if matches!(self.shape, Shape::Tick | Shape::Switch) && p == self.tick_part() => self.hit,
            _ => self.rect_of(part),
        }
    }

    /// Which part of a row with a switch or tick that is (beside EDIT it's the second).
    fn tick_part(&self) -> Part {
        if matches!(self.row.ctl, Ctl::ButtonToggle(..)) {
            Part::Second
        } else {
            Part::Main
        }
    }

    /// Every part that can have the keyboard, in Tab order.
    fn parts(&self) -> Vec<Part> {
        let mut parts: Vec<Part> = [Part::Main, Part::Second].into_iter().filter(|p| self.rect_of(*p).is_some()).collect();
        parts.extend((0..self.options.len()).map(Part::Option));
        parts
    }
}

pub struct SettingsWindow {
    hwnd: HWND,
    /// This window's number (see NEXT_SERIAL).
    serial: u64,
    renderer: Renderer,
    dpi: u32,
    /// Client size in DIPs (inside 98 / 2000's window frame, when the skin draws one).
    size: (f32, f32),
    /// The skin is 98 / 2000's: the window has their raised frame (frame.rs).
    classic: bool,
    /// How wide the page list on the left is: wider than NAV_W when a page's name needs it (a skin
    /// with a wide font).
    nav_list_w: f32,
    started: Instant,
    page: usize,
    /// As a tab: where the main window last put it (its client pixels), at which scale, and whether
    /// it shows (`fit`).
    fitted: Option<([i32; 4], u32, bool)>,
    /// As a tab: what the main window draws behind it.
    behind: Behind,
    /// The wallpaper picture and the waves last drawn behind it (`behind_changed`).
    drawn_behind: (u64, f32),
    /// How the rows are shown in the skin, and with the "Option style" of the last layout.
    style: Style,
    /// Every setting at its default (for "Reset this page").
    defaults: Map<String, Value>,
    blocks: Vec<Block>,
    rows: Vec<Placed>,
    scroller: Scroller,
    layout_dirty: bool,
    /// The settings as last drawn, as written in settings.json.
    values: Map<String, Value>,
    focus: Spot,
    /// Show the keyboard's outline (after a key was used, as in Windows; a click hides it).
    cues: bool,
    hover: Option<Hot>,
    pressed: Option<Hot>,
    /// Dragging the scrollbar's thumb: where in the thumb it was grabbed.
    drag: Option<f32>,
    tracking: bool,
    active: bool,
    /// The start folder's text box (a real Windows EDIT), and where it was last put.
    folder_box: TextBox,
    box_at: Option<Rect>,
    /// What the text box was last given, to notice a change from elsewhere (BROWSE).
    box_text: String,
    /// The search box, and where it was last put; what's typed in it.
    search_box: TextBox,
    search_at: Option<Rect>,
    query: String,
    /// "Reset this page" was pressed once at this time and waits for a second press.
    reset_asked_at: Option<f64>,
    /// The shortcut whose button was pressed: it waits for the new keys (its name in keymap.rs).
    waiting: Option<&'static str>,
    /// Why the last keys pressed for that shortcut weren't taken: shown under it.
    shortcut_said: Option<(&'static str, String)>,
    /// "Reset this page" (page coordinates; None while searching).
    reset_at: Option<Rect>,
    /// The drop-down whose list is open: its setting and the values of its choices.
    menu_for: Option<(&'static str, Vec<pages::Val>)>,
    terminals: Option<[bool; 6]>,
    /// The setting to put the keyboard on once the page is laid out (found with the command box).
    point_at: Option<String>,
    cache_size: Option<u64>,
    /// What clearing the cache said last; CLEAR was pressed once at this time and waits for a
    /// second press; the cache is being emptied.
    cache_said: Option<String>,
    /// What COPY next to Setup info said last.
    bug_said: Option<String>,
    /// The row whose (i) is open (its key).
    info_open: Option<&'static str>,
    clear_asked_at: Option<f64>,
    clearing: bool,
    portable_said: Option<String>,
    portable_busy: bool,
    /// Under Wine a hidden text box stays on screen until a later frame: paint until then.
    repaint_until: f64,
    /// Put the keyboard in the text box once it's laid out ("A specific folder" was just picked).
    focus_box_soon: bool,
    /// The text box that had the keyboard when the window was switched away from (it gets it back).
    box_had_focus: Option<u16>,
    /// Space or Enter on a drop-down: its list opens when that key's character arrives (it would
    /// otherwise reach the menu and close it again).
    act_on_char: Option<(usize, Part)>,
    /// The skins for the Skin drop-down (id, name, its line about itself), as of the library's
    /// generation (skin.rs): a skin added or renamed in the skin editor shows at once.
    skins: Vec<(String, String, String)>,
    skins_generation: u64,
    /// The skin in use has no light or dark other half, so "Light or dark" is greyed.
    no_twin: bool,
    /// The switches the person just flipped, gliding to their new place (kit.rs).
    flips: kit::Flips,
    /// How thick the scrollbar is in the skin.
    bar: kit::Bar,
    /// An older Windows' scroll bar arrow or track held down, repeating.
    holding: kit::Holding,
}

/// The settings as written in settings.json.
fn values_of(s: &Settings) -> Map<String, Value> {
    match serde_json::to_value(s) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

/// Gives the setting called `key` (its name in settings.json) a new value, through the file's
/// form, so it works whatever Rust type holds it. False if the value doesn't fit the setting.
/// (Every field of Settings is written to the file, so the round trip keeps them all.)
fn set_in(s: &mut Settings, key: &str, value: Value) -> bool {
    let Ok(Value::Object(mut map)) = serde_json::to_value(&*s) else { return false };
    map.insert(key.to_string(), value);
    match serde_json::from_value::<Settings>(Value::Object(map)) {
        Ok(new) => {
            *s = new;
            true
        }
        Err(_) => false,
    }
}

/// A true/false value: a setting, or a switch kept outside settings.json ("@" names).
fn bool_of(values: &Map<String, Value>, key: &str) -> bool {
    match key {
        "@Portable" => settings::portable_now(),
        k if k.starts_with('@') => pages::outside(k).unwrap_or(false),
        k => values.get(k).and_then(Value::as_bool).unwrap_or(false),
    }
}

/// Whether a row's switch (`ctl`, its main one or the one beside a button) is on.
fn toggle_on(ctl: &Ctl, values: &Map<String, Value>) -> bool {
    match ctl {
        Ctl::Toggle(k) | Ctl::ButtonToggle(_, _, k) => bool_of(values, k),
        Ctl::ToggleNot(k) => !bool_of(values, k),
        Ctl::ToggleIn(k, item) => values.get(*k).and_then(Value::as_array).is_some_and(|a| a.iter().any(|v| v.as_str() == Some(item))),
        _ => false,
    }
}

/// The name a switch is known by while it glides (kit::Flips): its setting's, and for a column the
/// column's too. None for a part that isn't a switch.
fn flip_id(ctl: &Ctl, part: Part) -> Option<String> {
    match (ctl, part) {
        (Ctl::Toggle(k) | Ctl::ToggleNot(k), _) | (Ctl::ButtonToggle(_, _, k), Part::Second) => Some(k.to_string()),
        (Ctl::ToggleIn(k, item), _) => Some(format!("{k}/{item}")),
        _ => None,
    }
}

/// Whether a row can be used now.
fn usable(values: &Map<String, Value>, row: &Row, portable_busy: bool) -> bool {
    let portable = row.key != "@Portable" || !(settings::test_folders() || portable_busy);
    portable && row.needs.is_none_or(|n| bool_of(values, n))
}

/// What a start folder typed or picked is saved as: no spaces or quotes round it; None if empty.
fn clean_folder(text: &str) -> Value {
    let t = text.trim().trim_matches('"').trim();
    if t.is_empty() {
        Value::Null
    } else {
        Value::String(t.to_string())
    }
}

/// Registers the window class (once; registering again just fails harmlessly).
fn register_class() {
    // SAFETY: plain class registration with a static name and our own window procedure.
    unsafe {
        let Ok(instance) = GetModuleHandleW(None) else { return };
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            hIcon: LoadIconW(Some(instance.into()), PCWSTR(std::ptr::without_provenance(1))).unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("GlintSettingsWindow"),
            ..Default::default()
        };
        RegisterClassExW(&class);
    }
}

/// The main window of the Settings window `hwnd`: its owner - or, as a tab, its parent.
fn main_of(hwnd: HWND) -> HWND {
    // SAFETY: plain queries.
    unsafe { GetWindow(hwnd, GW_OWNER).or_else(|_| GetParent(hwnd)) }.unwrap_or_default()
}

/// Settings is a tab of the main window (else a window of its own).
fn as_tab() -> bool {
    TAB.with(Cell::get)
}

/// What the main window draws behind Settings' tab (`paint_ground`): its own size (DIPs), where the tab
/// is in it, and where the skin's wallpaper goes (None: where the tab is).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Behind {
    pub window: (f32, f32),
    pub picture: Option<Rect>,
}

/// Makes the Settings window (hidden: show it with [`Job::Show`] once its state is kept - a tab is
/// shown by the main window's `sync_settings_tab`), owned by `owner`: a `tab`, or floating where it
/// was left (`place`, screen pixels; at first in the middle of the main window). None if Windows
/// can't make it.
pub fn create(owner: HWND, theme: &Theme, place: Option<[i32; 4]>, tab: bool, page: usize) -> Option<SettingsWindow> {
    TAB.with(|t| t.set(tab));
    register_class();
    let title: Vec<u16> = TITLE.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: window creation and plain queries on our own windows; all structs are valid.
    unsafe {
        let dpi = GetDpiForWindow(owner).max(96);
        let scale = dpi as f32 / 96.0;
        let (x, y, w, h) = match place {
            // (The main window puts it in its place before it shows.)
            _ if tab => (0, 0, 100, 100),
            Some([x, y, w, h]) if on_a_screen([x, y, w, h]) => (x, y, w, h),
            // None yet, or its screen is gone since (a second monitor unplugged): over the main window.
            _ => centred_on(owner, (FLOAT_W * scale) as i32, (FLOAT_H * scale) as i32),
        };
        let instance = GetModuleHandleW(None).ok()?;
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("GlintSettingsWindow"),
            PCWSTR(title.as_ptr()),
            if tab { WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS } else { WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_CLIPCHILDREN },
            x,
            y,
            w,
            h,
            Some(owner),
            None,
            Some(instance.into()),
            None,
        )
        .ok()?;
        let dpi = GetDpiForWindow(hwnd).max(96);
        let renderer = match Renderer::new(hwnd, dpi) {
            Ok(r) => r,
            Err(e) => {
                log::error(&format!("Failed to draw the Settings window: {e}"));
                let _ = DestroyWindow(hwnd);
                return None;
            }
        };
        if !tab {
            frame::init(hwnd);
            // WM_NCCALCSIZE again now that it's handled: the caption goes, as in the main window.
            let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        let folder_box = TextBox::new(hwnd, FOLDER_BOX);
        folder_box.set_hint("Type a folder, or press Browse");
        let search_box = TextBox::new(hwnd, SEARCH_BOX);
        search_box.set_hint("Search settings");
        // Tab in a text box moves on to the next control (an EDIT outside a dialog ignores it).
        for b in [&folder_box, &search_box] {
            let _ = SetWindowSubclass(b.hwnd(), Some(tab_proc), 2, 0);
            if tab {
                // The main window's shortcuts work from them, as from its own search bar.
                b.pass_shortcuts();
            }
        }
        let mut window = SettingsWindow {
            hwnd,
            serial: NEXT_SERIAL.fetch_add(1, Ordering::Relaxed),
            renderer,
            dpi,
            size: (0.0, 0.0),
            classic: false,
            nav_list_w: NAV_W,
            started: Instant::now(),
            page: page.min(PAGES.len() - 1),
            fitted: None,
            behind: Behind::default(),
            drawn_behind: (0, 0.0),
            style: Style { cards: true, buttons: true },
            defaults: values_of(&Settings::default()),
            blocks: Vec::new(),
            rows: Vec::new(),
            scroller: Scroller::default(),
            layout_dirty: true,
            values: Map::new(),
            focus: Spot::Nav,
            cues: false,
            hover: None,
            pressed: None,
            drag: None,
            tracking: false,
            active: true,
            folder_box,
            box_at: None,
            box_text: String::new(),
            search_box,
            search_at: None,
            query: String::new(),
            reset_asked_at: None,
            waiting: None,
            shortcut_said: None,
            reset_at: None,
            menu_for: None,
            terminals: None,
            point_at: None,
            cache_size: None,
            cache_said: None,
            bug_said: None,
            info_open: None,
            clear_asked_at: None,
            clearing: false,
            portable_said: None,
            portable_busy: false,
            repaint_until: 0.0,
            focus_box_soon: false,
            box_had_focus: None,
            act_on_char: None,
            skins: Vec::new(),
            skins_generation: 0,
            no_twin: false,
            flips: kit::Flips::default(),
            bar: kit::Bar::default(),
            holding: kit::Holding::default(),
        };
        window.apply_theme(theme);
        let mut rc = RECT::default();
        if GetClientRect(hwnd, &mut rc).is_ok() {
            window.size = ((rc.right - rc.left) as f32 / window.scale(), (rc.bottom - rc.top) as f32 / window.scale());
        }
        window.look_things_up();
        Some(window)
    }
}

/// Runs a job for the window `hwnd` (no state is touched: the main window calls this outside its
/// guard, since menus and the folder picker run their own message loop). `show_menu` shows a
/// native menu at client DIPs of a window and returns the picked id.
pub fn run_job(hwnd: HWND, scale: f32, job: Job) -> JobDone {
    // SAFETY: window operations on our own window, with no borrow of any state held.
    unsafe {
        match job {
            Job::Show => {
                frame::cloak(hwnd, true);
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN);
                frame::cloak(hwnd, false);
                let _ = crate::frame::testhide::front(hwnd);
            }
            Job::Activate => {
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                let _ = crate::frame::testhide::front(hwnd);
            }
            Job::Drop(mut list, at) => {
                let mut corners = [POINT { x: (at.x * scale).round() as i32, y: (at.y * scale).round() as i32 }, POINT { x: (at.right() * scale).round() as i32, y: (at.bottom() * scale).round() as i32 }];
                for p in &mut corners {
                    let _ = ClientToScreen(hwnd, p);
                }
                list.under = RECT { left: corners[0].x, top: corners[0].y, right: corners[1].x, bottom: corners[1].y };
                return JobDone::Picked(droplist::show(hwnd, &list));
            }
            Job::PickFolder(start) => return pick_folder(if as_tab() { main_of(hwnd) } else { hwnd }, &start).map_or(JobDone::Nothing, JobDone::Folder),
            Job::Place(r) => {
                let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            Job::Close => {
                // The main window gets the focus back (not whatever Windows would pick).
                if as_tab() {
                    crate::frame::testhide::focus(main_of(hwnd));
                } else if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
                    let _ = crate::frame::testhide::front(owner);
                }
                let _ = DestroyWindow(hwnd);
            }
        }
    }
    JobDone::Nothing
}

/// Windows' folder picker, owned by `owner`, starting at `start` when that's a folder on a local
/// disk (a network folder could keep it waiting). None if cancelled.
fn pick_folder(owner: HWND, start: &str) -> Option<String> {
    // SAFETY: COM is set up on this (the UI) thread (main.rs); every interface is released when
    // dropped and the returned string is freed with CoTaskMemFree.
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let options = dialog.GetOptions().ok()?;
        let _ = dialog.SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST);
        let _ = dialog.SetTitle(w!("Folder to open when Glint starts"));
        let start = start.trim();
        let drive: String = start.chars().take(3).collect();
        let local = drive.len() == 3 && drive.ends_with(":\\") && {
            let root: Vec<u16> = drive.encode_utf16().chain(std::iter::once(0)).collect();
            matches!(GetDriveTypeW(PCWSTR(root.as_ptr())), 2 | 3) // removable, fixed
        };
        if local {
            let path: Vec<u16> = start.encode_utf16().chain(std::iter::once(0)).collect();
            if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(path.as_ptr()), None) {
                let _ = dialog.SetFolder(&item);
            }
        }
        dialog.Show(Some(owner)).ok()?;
        let item = dialog.GetResult().ok()?;
        let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let text = name.to_string().ok();
        CoTaskMemFree(Some(name.0 as *const _));
        text.filter(|t| !t.is_empty())
    }
}

/// The text box's extra subclass: Tab and Shift+Tab move on (the window does it).
unsafe extern "system" fn tab_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _id: usize, _data: usize) -> LRESULT {
    if msg == WM_KEYDOWN && wparam.0 == VK_TAB.0 as usize {
        // SAFETY: a key-state query and a post to our own parent window.
        unsafe {
            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
            if let Ok(parent) = GetParent(hwnd) {
                if as_tab() && GetKeyState(VK_CONTROL.0 as i32) < 0 {
                    // Ctrl+Tab goes to the main window's next tab (see `key`).
                    let _ = PostMessageW(Some(parent), msg, wparam, lparam);
                    return LRESULT(0);
                }
                let _ = PostMessageW(Some(parent), WM_APP_TAB, WPARAM(shift as usize), LPARAM(0));
            }
        }
        return LRESULT(0);
    }
    if msg == WM_CHAR && wparam.0 == 9 {
        return LRESULT(0); // no beep
    }
    // SAFETY: everything else goes on to the next handler (textbox.rs's, then the EDIT's own).
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

/// The window procedure. Messages that need no state are answered here; the rest go to the state,
/// which the main window keeps, through its guard (window::settings_message).
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // The skin's own menus (skinmenu.rs).
    if let Some(r) = crate::retro::skinmenu::handle(hwnd, msg, wparam, lparam) {
        return r;
    }
    match msg {
        // SAFETY: lparam is the NCCALCSIZE_PARAMS Windows passed with this message.
        WM_NCCALCSIZE if wparam.0 != 0 && !as_tab() => return unsafe { frame::nc_calc_size(hwnd, wparam, lparam) },
        WM_ERASEBKGND => return LRESULT(1),
        WM_CTLCOLOREDIT => return edit_colors(HDC(wparam.0 as *mut _)),
        WM_GETMINMAXINFO => {
            // SAFETY: lparam points to the MINMAXINFO Windows passed.
            unsafe {
                let info = &mut *(lparam.0 as *mut MINMAXINFO);
                let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
                info.ptMinTrackSize = POINT { x: (MIN_W * scale) as i32, y: (MIN_H * scale) as i32 };
            }
            return LRESULT(0);
        }
        WM_NCHITTEST => return hit_test(hwnd, wparam, lparam),
        // As a tab: Windows would ask the main window, which knows nothing of what's here. (0 for a
        // text box: it shows its own pointer.)
        WM_SETCURSOR if as_tab() => {
            if wparam.0 != hwnd.0 as usize {
                return LRESULT(0);
            }
            // SAFETY: loads a shared system cursor.
            unsafe {
                SetCursor(LoadCursorW(None, IDC_ARROW).ok());
            }
            return LRESULT(1);
        }
        _ => {}
    }
    let owner = main_of(hwnd);
    if let Some(r) = crate::window::settings_message(owner, hwnd, msg, wparam, lparam) {
        return r;
    }
    if msg == WM_PAINT {
        // The state is busy (a message inside another): paint on the next turn of the loop instead.
        // SAFETY: plain invalidate of our own window.
        unsafe {
            let _ = ValidateRect(Some(hwnd), None);
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        return LRESULT(0);
    }
    if msg == WM_CLOSE {
        // Closing goes through the state (it must be dropped with the window); if the state is
        // busy, the close is simply not done now.
        return LRESULT(0);
    }
    // SAFETY: default handling.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Where a window `w` x `h` (pixels) goes centred over `owner`, inside its screen's work area (the
/// size shrinks to fit the screen).
fn centred_on(owner: HWND, w: i32, h: i32) -> (i32, i32, i32, i32) {
    let mut main = RECT::default();
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: plain queries with valid out-structs.
    let work = unsafe {
        let _ = GetWindowRect(owner, &mut main);
        if GetMonitorInfoW(MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST), &mut info).as_bool() { info.rcWork } else { main }
    };
    let w = w.min((work.right - work.left).max(200));
    let h = h.min((work.bottom - work.top).max(150));
    let x = ((main.left + main.right) / 2 - w / 2).clamp(work.left, (work.right - w).max(work.left));
    let y = ((main.top + main.bottom) / 2 - h / 2).clamp(work.top, (work.bottom - h).max(work.top));
    (x, y, w, h)
}

/// Whether a window at `x, y, w, h` (screen pixels) would be (at least partly) on a screen there is.
fn on_a_screen([x, y, w, h]: [i32; 4]) -> bool {
    let r = RECT { left: x, top: y, right: x + w, bottom: y + h };
    // SAFETY: a plain monitor query with a valid in-struct.
    !unsafe { MonitorFromRect(&r, MONITOR_DEFAULTTONULL) }.is_invalid()
}

/// WM_NCHITTEST: floating, its edges resize it and its title bar moves it (all but the ×). As a tab,
/// the main window's own edges still resize that (the mouse goes through to it there).
fn hit_test(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if as_tab() {
        return LRESULT(if frame::resize_edge(main_of(hwnd), wparam, lparam).is_some() { HTTRANSPARENT as isize } else { HTCLIENT as isize });
    }
    if let Some(edge) = frame::resize_edge(hwnd, wparam, lparam) {
        return LRESULT(edge as isize);
    }
    let mut pt = POINT { x: (lparam.0 & 0xffff) as i16 as i32, y: ((lparam.0 >> 16) & 0xffff) as i16 as i32 };
    let mut rc = RECT::default();
    // SAFETY: plain queries on our own window with valid out-structs.
    let scale = unsafe {
        let _ = ScreenToClient(hwnd, &mut pt);
        let _ = GetClientRect(hwnd, &mut rc);
        GetDpiForWindow(hwnd).max(96) as f32 / 96.0
    };
    let (x, y, w) = (pt.x as f32 / scale, pt.y as f32 / scale, rc.right as f32 / scale);
    if y < TITLE_BAR_H.with(Cell::get) && x < w - ksize::CLOSE_W {
        return LRESULT(windows::Win32::UI::WindowsAndMessaging::HTCAPTION as isize);
    }
    LRESULT(HTCLIENT as isize)
}

/// WM_CTLCOLOREDIT: the text box in the theme's colours.
fn edit_colors(hdc: HDC) -> LRESULT {
    let (bg, fg, brush) = EDIT_COLORS.with(|c| c.get());
    // SAFETY: `hdc` is the control's DC for this paint; the brush lives until the theme changes.
    unsafe {
        SetTextColor(hdc, COLORREF(fg));
        SetBkColor(hdc, COLORREF(bg));
    }
    if brush == 0 {
        return LRESULT(COLOR_WINDOW.0 as isize + 1);
    }
    LRESULT(brush)
}

impl SettingsWindow {
    /// Settings is a tab of the main window.
    pub fn is_tab(&self) -> bool {
        as_tab()
    }

    /// As a tab: puts it at `at` (left, top, width and height in the main window's client pixels),
    /// drawn for `dpi` over what's `behind` it, shown or hidden. Does nothing when it's there already. (The move's own
    /// messages come while the app's state is busy and never reach us, so what they'd do is done here.)
    pub fn fit(&mut self, at: [i32; 4], dpi: u32, show: bool, behind: Behind) {
        if behind != self.behind {
            self.behind = behind;
            self.invalidate();
        }
        let want = Some((at, dpi, show));
        if self.fitted == want {
            return;
        }
        self.fitted = want;
        let [x, y, w, h] = at;
        // SAFETY: focus queries and changes and a move, all on our own windows.
        unsafe {
            // Windows leaves the keyboard on a window that hides: the main window takes it.
            if !show && (GetFocus() == self.hwnd || IsChild(self.hwnd, GetFocus()).as_bool()) {
                crate::frame::testhide::focus(main_of(self.hwnd));
            }
            let _ = SetWindowPos(self.hwnd, None, x, y, w.max(0), h.max(0), SWP_NOACTIVATE | if show { SWP_SHOWWINDOW } else { SWP_HIDEWINDOW });
        }
        if !show {
            self.hover = None;
            self.stop_waiting();
        }
        if dpi != self.dpi {
            self.dpi = dpi;
            self.renderer.set_dpi(dpi);
        }
        if w > 0 && h > 0 {
            self.renderer.resize(w as u32, h as u32);
            self.size = self.inner_size(w as u32, h as u32);
        }
        // (The text boxes are placed again.)
        self.box_at = None;
        self.search_at = None;
        self.layout_dirty = true;
        self.invalidate();
    }

    /// The main window drew the wallpaper picture `picture` (0: none) and the waves `drift` seconds in:
    /// this one draws them too when they moved on (an animated picture's next frame). Whether it's shown.
    pub fn behind_changed(&mut self, picture: u64, drift: f32) -> bool {
        let shown = self.is_shown();
        if shown && self.drawn_behind != (picture, drift) {
            self.drawn_behind = (picture, drift);
            self.invalidate();
        }
        shown
    }

    /// Whether it's on screen (a tab may be behind a folder's).
    fn is_shown(&self) -> bool {
        !self.is_tab() || self.fitted.is_some_and(|(_, _, shown)| shown)
    }

    /// Too narrow for the page list: only its pictures show.
    fn narrow(&self) -> bool {
        self.size.0 < LIST_MIN_W
    }

    /// The title bar's height (a tab has none).
    fn title_h(&self) -> f32 {
        if self.is_tab() {
            0.0
        } else {
            TITLE_BAR_H.with(Cell::get)
        }
    }

    /// The search box's frame: over the page list - or, without room for that, over the page.
    fn search_rect(&self) -> Rect {
        let y = self.title_h() + NAV_PAD_TOP;
        let (x, w) = if self.narrow() { (NAV_NARROW_W + PAD_X_NARROW, self.size.0 - NAV_NARROW_W - 2.0 * PAD_X_NARROW) } else { (NAV_PAD_X, self.nav_list_w - 2.0 * NAV_PAD_X) };
        Rect::new(x, y, w.max(40.0), SEARCH_H)
    }

    /// The page list's width.
    fn nav_w(&self) -> f32 {
        if self.narrow() {
            NAV_NARROW_W
        } else {
            self.nav_list_w
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// DIPs to pixels.
    pub fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }

    fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    /// How wide 98 / 2000's window frame is round everything (0 for other skins or maximised).
    fn border(&self) -> f32 {
        if self.classic && !self.is_tab() && !frame::zoomed(self.hwnd) {
            4.0
        } else {
            0.0
        }
    }

    /// The client area's size in DIPs, less the frame (from `w` x `h` pixels).
    fn inner_size(&self, w: u32, h: u32) -> (f32, f32) {
        let (s, b) = (self.scale(), self.border());
        ((w as f32 / s - 2.0 * b).max(0.0), (h as f32 / s - 2.0 * b).max(0.0))
    }

    fn poster(&self) -> Poster {
        Poster { hwnd: self.hwnd.0 as isize, serial: self.serial }
    }

    fn invalidate(&self) {
        // SAFETY: plain invalidate of our own window.
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    /// The skin changed (or the window was just made): its colours and its font (at the standard
    /// size: the pages are laid out for it).
    pub fn apply_theme(&mut self, theme: &Theme) {
        TITLE_BAR_H.with(|t| t.set(if options::plain(theme) { PLAIN_TITLE_H } else { size::TITLE_H }));
        self.style.cards = options::plain(theme) || kit::glass(theme);
        self.renderer.set_font(&theme.font, 1.0);
        self.renderer.set_title_font(&theme.title_font);
        self.layout_dirty = true;
        self.bar = kit::Bar::of(theme);
        // The text boxes are placed again, with the new font.
        self.box_at = None;
        self.search_at = None;
        if self.classic != theme.era.classic() {
            self.classic = theme.era.classic();
            let mut rc = RECT::default();
            // SAFETY: our own window and a valid out-struct.
            if unsafe { GetClientRect(self.hwnd, &mut rc) }.is_ok() && rc.right > rc.left {
                self.size = self.inner_size((rc.right - rc.left) as u32, (rc.bottom - rc.top) as u32);
            }
        }
        let field = theme.input_over(ground(theme));
        let (bg, fg) = (field.to_colorref(), theme.text_over(field).to_colorref());
        // SAFETY: a new brush replaces the old one, which is deleted (no control paints in between:
        // this is the UI thread).
        unsafe {
            let brush = CreateSolidBrush(COLORREF(bg));
            let old = EDIT_COLORS.with(|c| c.replace((bg, fg, brush.0 as isize))).2;
            if old != 0 {
                let _ = DeleteObject(HGDIOBJ(old as *mut _));
            }
            if !self.is_tab() {
                frame::apply_theme(self.hwnd, theme);
            }
            let _ = RedrawWindow(Some(self.hwnd), None, None, RDW_INVALIDATE | RDW_ALLCHILDREN);
        }
    }

    /// Something changed the settings from outside this window (Ctrl+H in the main window, say):
    /// show the new values.
    pub fn watch(&mut self, s: &Settings) {
        if values_of(s) != self.values {
            self.invalidate();
        }
    }

    /// Something it shows changed outside the settings (a check for updates started or ended):
    /// lay the page out again.
    pub fn refresh(&mut self) {
        self.layout_dirty = true;
        self.invalidate();
    }

    /// Puts the keyboard on the setting called `title` (as `pages::findable` names it), in view - once
    /// its page is laid out.
    pub fn point_at(&mut self, title: &str) {
        // (A search still on would hide it.)
        self.clear_search();
        self.point_at = Some(title.trim().to_string());
        self.layout_dirty = true;
        self.invalidate();
    }

    /// Opened again (Ctrl+, or the sidebar's Settings while it's open), maybe for a particular page. (A tab comes to
    /// the front in the main window: `window::open_settings`.)
    pub fn reopen(&mut self, page: Option<usize>) -> Vec<Ask> {
        if let Some(p) = page {
            self.go_to_page(p, false);
        }
        self.invalidate();
        if self.is_tab() { Vec::new() } else { vec![Ask::Job(Job::Activate)] }
    }

    /// Asks for what's slow to find out: which terminals are installed, how big the cache is.
    fn look_things_up(&self) {
        let to = self.poster();
        shell::background("settings: terminals", move || {
            let mut found = [false; 6];
            for (i, (t, _)) in Terminal::ALL.iter().enumerate() {
                found[i] = *t == Terminal::Auto || shell::terminal_installed(*t);
            }
            post(to, Bg::Terminals(found));
        });
        self.measure_cache();
    }

    fn measure_cache(&self) {
        let to = self.poster();
        shell::background("settings: cache size", move || post(to, Bg::CacheSize(settings::cache_size())));
    }

    // ------------------------------------------------------------ layout

    /// The scrolling part, right of the pages.
    fn content_rect(&self) -> Rect {
        let x = self.nav_w();
        let y = if self.narrow() { self.search_rect().bottom() + 2.0 } else { self.title_h() };
        Rect::new(x, y, (self.size.0 - x).max(0.0), (self.size.1 - y).max(0.0))
    }

    fn close_rect(&self) -> Rect {
        Rect::new(self.size.0 - ksize::CLOSE_W, 0.0, ksize::CLOSE_W, self.title_h())
    }

    fn nav_rect(&self, i: usize) -> Rect {
        let top = if self.narrow() { self.title_h() + NAV_PAD_TOP } else { self.search_rect().bottom() + SEARCH_GAP };
        // (Closer together in a window too low for them all.)
        let step = ((self.size.1 - top - NAV_GAP) / PAGES.len() as f32).clamp(NAV_ROW_MIN, NAV_ROW + NAV_GAP);
        let pad = if self.narrow() { 7.0 } else { NAV_PAD_X };
        Rect::new(pad, top + i as f32 * step, self.nav_w() - 2.0 * pad, step - NAV_GAP)
    }

    fn track(&self) -> Rect {
        self.bar.track(self.content_rect())
    }

    /// From page coordinates to the window's (DIPs).
    fn on_screen(&self, r: Rect) -> Rect {
        Rect::new(r.x, r.y + self.content_rect().y - self.scroller.offset, r.w, r.h)
    }

    /// The headings and rows of page `page`, with what the window knows now.
    fn page_items(&self, page: usize) -> Vec<Item> {
        let facts = Facts {
            values: &self.values,
            terminals: self.terminals,
            config: settings::config_now().display().to_string(),
            logs: settings::folders().logs.display().to_string(),
            cache: settings::folders().cache.display().to_string(),
            cache_size: self.cache_size,
            cache_said: self.cache_said.clone(),
            clear_asked: self.clear_asked_at.is_some(),
            portable_said: self.portable_said.clone(),
            bug_said: self.bug_said.clone(),
            info_open: self.info_open,
            portable_locked: settings::test_folders(),
            skins: &self.skins,
            update_said: update::about(life::is_main(), self.values.get("CheckForUpdates").and_then(Value::as_bool).unwrap_or(true)).0,
            update_busy: !update::about(life::is_main(), true).1 && life::is_main(),
        };
        let mut items = pages::page(page, &facts);
        // The shortcut waiting for its new keys says so, with why the last ones weren't taken.
        for item in &mut items {
            let Item::Card(rows) = item else { continue };
            for row in rows {
                let Ctl::Shortcut(name, keys, _) = &mut row.ctl else { continue };
                if self.waiting == Some(*name) {
                    *keys = WAITING.to_string();
                }
                if let Some((_, said)) = self.shortcut_said.as_ref().filter(|(n, _)| n == name) {
                    row.note = Some(said.clone());
                }
            }
        }
        items
    }

    /// What shows: the page's groups (heading, rows) - or, while searching, what was found on every
    /// page, under where it is ("Appearance › Skin").
    fn groups(&self, query: &str) -> Vec<(String, Vec<Row>)> {
        let mut groups = Vec::new();
        let pages = if query.is_empty() { self.page..self.page + 1 } else { 0..PAGES.len() };
        for page in pages {
            let mut heading = "";
            for item in self.page_items(page) {
                match item {
                    Item::Heading(h) => heading = h,
                    Item::Card(rows) if query.is_empty() => groups.push((heading.to_string(), rows)),
                    Item::Card(rows) => {
                        let found: Vec<Row> = rows.into_iter().filter(|r| row_matches(r, heading, query)).collect();
                        if !found.is_empty() {
                            groups.push((format!("{} \u{203a} {heading}", PAGES[page]), found));
                        }
                    }
                }
            }
        }
        for (heading, rows) in &mut groups {
            rows.retain(|row| row.only_if.is_none_or(|(k, v)| self.values.get(k) == Some(&v.json())));
            if !self.style.cards {
                *rows = std::mem::take(rows).into_iter().flat_map(|row| one_by_one(row, heading)).collect();
            }
        }
        groups.retain(|(_, rows)| !rows.is_empty());
        groups
    }

    /// Lays the page out: where each group, row and control goes, with the text wrapped.
    fn layout(&mut self, theme: &Theme) {
        self.layout_dirty = false;
        self.style.buttons = self.values.get("OptionStyle").and_then(Value::as_str) != Some("dropdowns");
        let style = self.style;
        // The page list is wide enough for the longest name in bold (the page shown).
        let bold = TextStyle::new(Color::hex(0)).size(ksize::NAV_FONT).semibold();
        let widest = PAGES.iter().map(|name| self.renderer.measure(name, &bold)).fold(0.0, f32::max);
        self.nav_list_w = NAV_W.max((widest + NAV_TEXT_X + 2.0 * NAV_PAD_X + 8.0 + if self.classic { 18.0 } else { 0.0 }).ceil());
        let content = self.content_rect();
        let pad = if self.narrow() { PAD_X_NARROW } else { PAD_X };
        let card_w = (content.w - 2.0 * pad - GUTTER).clamp(160.0, CARD_MAX_W);
        let x0 = content.x + pad;
        let query = self.query.trim().to_lowercase();
        let mut blocks = Vec::new();
        let mut rows: Vec<Placed> = Vec::new();
        let mut y = PAD_TOP;
        // The page's name, and "Reset this page" at its right (not while searching: there's no one
        // page then).
        let searching = !query.is_empty();
        blocks.push(Block::Title(Rect::new(x0, y, card_w, PAGE_TITLE_H), if searching { "Search".to_string() } else { PAGES[self.page].to_string() }));
        self.reset_at = None;
        if !searching {
            let mut wide = |words: &str| self.renderer.measure(words, &TextStyle::new(Color::hex(0))).ceil() + RESET_ICON + 6.0 + 2.0 * 6.0;
            let (w, most) = (wide(self.reset_asked_at.map_or(RESET_PAGE, |_| RESET_SURE)), wide(RESET_PAGE).max(wide(RESET_SURE)));
            let name = self.renderer.measure(PAGES[self.page], &TextStyle::new(Color::hex(0)).size(PAGE_TITLE_FONT).semibold());
            if name + 12.0 + most <= card_w {
                self.reset_at = Some(Rect::new(x0 + card_w - w, y + 4.0, w, PAGE_TITLE_H - 8.0));
            } else {
                // (No room beside the name: under it.)
                y += PAGE_TITLE_H;
                self.reset_at = Some(Rect::new(x0 - 6.0, y, w, PAGE_TITLE_H - 8.0));
                y -= 8.0;
            }
        }
        y += PAGE_TITLE_H + 2.0;
        let groups = self.groups(&query);
        let r = &mut self.renderer;
        for (title, group) in groups {
            let place = |row: &Row| usable(&self.values, row, self.portable_busy) && !(row.key == "Theme" && self.no_twin);
            if style.cards {
                y += HEADING_TOP;
                blocks.push(Block::Heading(Rect::new(x0 + 2.0, y, card_w - 2.0, HEADING_H), title));
                y += HEADING_H + HEADING_GAP;
                let card = blocks.len();
                let top = y;
                for (n, row) in group.into_iter().enumerate() {
                    if n > 0 {
                        blocks.push(Block::Line(Rect::new(x0 + 1.0, y, card_w - 2.0, 1.0)));
                        y += 1.0;
                    }
                    let enabled = place(&row);
                    let shape = shape_of(&row, style);
                    let placed = place_row(r, theme, row, shape, ON_CARD, x0, y, card_w, enabled);
                    y += placed.rect.h;
                    rows.push(placed);
                }
                blocks.insert(card, Block::Card(Rect::new(x0, top, card_w, y - top)));
            } else {
                // (A group's title sits on its box's top line, half above it.)
                y += GROUP_GAP + HEADING_H / 2.0;
                let top = y;
                y += GROUP_PAD + 2.0;
                for row in group {
                    let enabled = place(&row);
                    let shape = shape_of(&row, style);
                    let placed = place_row(r, theme, row, shape, IN_BOX, x0 + GROUP_PAD, y, card_w - 2.0 * GROUP_PAD, enabled);
                    y += placed.rect.h;
                    rows.push(placed);
                }
                y += GROUP_PAD - 4.0;
                blocks.push(Block::Group(Rect::new(x0, top, card_w, y - top), title));
            }
        }
        if searching && rows.is_empty() {
            y += HEADING_TOP;
            blocks.push(Block::Note(Rect::new(x0 + 2.0, y, card_w, TITLE_LINE), "No settings found.".to_string()));
            y += TITLE_LINE;
        }
        self.blocks = blocks;
        self.rows = rows;
        // (An empty margin alone doesn't bring a scroll bar.)
        self.scroller.set_page(y, PAD_BOTTOM, content.h);
        // The same setting, its choices side by side instead of in a drop-down (or back): the
        // keyboard stays with it.
        if let Spot::Ctl(i, part) = self.focus {
            if let Some(p) = self.rows.get(i).filter(|p| p.rect_of(part).is_none()) {
                let other = match part {
                    Part::Option(_) => Part::Main,
                    _ => Part::Option(self.chosen(&p.row.ctl).unwrap_or(0)),
                };
                if p.rect_of(other).is_some() {
                    self.focus = Spot::Ctl(i, other);
                }
            }
        }
        // The keyboard can't stay on something that's gone or greyed now.
        let gone = match self.focus {
            Spot::Ctl(i, part) => !self.rows.get(i).is_some_and(|p| p.enabled && p.rect_of(part).is_some()),
            Spot::Reset => self.reset_at.is_none(),
            Spot::Search | Spot::Nav => false,
        };
        if gone {
            self.focus = Spot::Nav;
        }
        // A setting found with the command box: the keyboard goes to it, and it scrolls into view.
        if content.h > 0.0 {
            if let Some(title) = self.point_at.take() {
                self.go_to_setting(&title);
            }
        }
    }

    /// The keyboard goes to the setting called `title` on the page laid out, scrolled into view.
    fn go_to_setting(&mut self, title: &str) {
        let pick_of = |p: &Placed| match &p.row.ctl {
            Ctl::Several(picks) => picks.iter().position(|pick| pick.label == title),
            _ => None,
        };
        let Some(i) = self.rows.iter().position(|p| p.row.title == title).or_else(|| self.rows.iter().position(|p| pick_of(p).is_some())).or_else(|| {
            // (An older Windows' group box that says it all: its first row.)
            let top = self.blocks.iter().find_map(|b| match b {
                Block::Heading(at, said) | Block::Group(at, said) if said == title => Some(at.y),
                _ => None,
            })?;
            self.rows.iter().position(|p| p.rect.y >= top)
        }) else {
            return;
        };
        let p = &self.rows[i];
        let part = match p.shape {
            Shape::Picks => Part::Option(pick_of(p).unwrap_or(0)),
            Shape::Choices | Shape::Radios => Part::Option(self.chosen(&p.row.ctl).unwrap_or(0)),
            Shape::Tick | Shape::Switch => p.tick_part(),
            _ => Part::Main,
        };
        if p.enabled && p.rect_of(part).is_some() {
            self.set_focus(Spot::Ctl(i, part));
        } else {
            self.scroller.reveal(p.rect.y, p.rect.bottom(), 16.0, self.now());
            self.invalidate();
        }
    }

    /// Which of a choice's choices is in use.
    fn chosen(&self, ctl: &Ctl) -> Option<usize> {
        let Ctl::Choice(key, choices) = ctl else { return None };
        let now = self.values.get(*key)?;
        choices.iter().position(|(v, _)| v.json() == *now)
    }

    /// What "Reset this page" says now.
    fn reset_words(&self) -> &'static str {
        if self.reset_asked_at.is_some() {
            RESET_SURE
        } else {
            RESET_PAGE
        }
    }

    // ------------------------------------------------------------ painting

    fn paint(&mut self, app: &AppState) {
        let fresh = values_of(&app.settings);
        if fresh != self.values {
            self.values = fresh;
            self.layout_dirty = true;
        }
        if app.skins.generation != self.skins_generation {
            self.skins_generation = app.skins.generation;
            self.skins = app.skins.entries().iter().map(|e| (e.id.clone(), app.skins.shown_name(e), e.description.clone())).collect();
            self.layout_dirty = true;
        }
        let skin = self.values.get("Skin").and_then(Value::as_str).unwrap_or_default();
        let dark = self.values.get("Theme").and_then(Value::as_str) != Some("light");
        let no_twin = app.skins.twin(skin, !dark) == app.skins.twin(skin, dark);
        if no_twin != self.no_twin {
            self.no_twin = no_twin;
            self.layout_dirty = true;
        }
        // RESET THIS PAGE goes back to its own words once the time to press it again is up.
        if self.reset_asked_at.is_some_and(|t| self.now() - t >= CLEAR_CONFIRM_SECONDS) {
            self.reset_asked_at = None;
            self.layout_dirty = true;
        }
        // So does CLEAR.
        if self.clear_asked_at.is_some_and(|t| self.now() - t >= CLEAR_CONFIRM_SECONDS) {
            self.clear_asked_at = None;
            self.layout_dirty = true;
        }
        if self.layout_dirty {
            self.layout(&app.theme);
        }
        let now = self.now();
        let mut more = self.scroller.tick(now) | self.flips.tick(now) || now < self.repaint_until || self.reset_asked_at.is_some() || self.clear_asked_at.is_some();
        let theme = &app.theme;
        if !self.renderer.begin() {
            // No surface to draw on right now (a graphics driver being reset): try again soon.
            // SAFETY: a timer on our own window.
            unsafe {
                SetTimer(Some(self.hwnd), RETRY_TIMER, 500, None);
            }
            return;
        }
        // (As see-through as the file list.)
        theme.set_place(Place::List);
        self.paint_ground(theme);
        // 98 / 2000: everything inside the window's frame.
        let b = self.border();
        self.renderer.set_origin(b, b);
        if !self.narrow() {
            let top = self.title_h();
            kit::page_list_well(&mut self.renderer, theme, Rect::new(0.0, top, self.nav_list_w, (self.size.1 - top).max(0.0)));
        }
        if !self.is_tab() {
            self.paint_caption(theme);
        }
        self.paint_search(theme);
        self.paint_nav(theme);
        self.paint_page(theme);
        self.paint_nav_tip(theme);
        if b > 0.0 {
            self.renderer.set_origin(0.0, 0.0);
            frame::paint_classic_border(&mut self.renderer, theme, Rect::new(0.0, 0.0, self.size.0 + 2.0 * b, self.size.1 + 2.0 * b));
        }
        if self.renderer.end() == FrameResult::DeviceLost {
            more = true;
        }
        self.place_box();
        self.place_search();
        if more {
            self.invalidate();
        }
    }

    /// Behind everything: what a folder's page has behind it, the skin's wallpaper and waves with it,
    /// in the same place as the main window draws them (window.rs `paint`). (Without a wallpaper, the
    /// skins with controls of their own have their windows' colours.)
    fn paint_ground(&mut self, theme: &Theme) {
        let b = self.border();
        let own = Rect::new(0.0, 0.0, self.size.0 + 2.0 * b, self.size.1 + 2.0 * b);
        let scale = self.scale();
        let (at, all, picture) = match (self.is_tab(), self.fitted) {
            (true, Some(([x, y, ..], _, _))) => {
                let (w, h) = self.behind.window;
                (Point::new(x as f32 / scale, y as f32 / scale), Rect::new(0.0, 0.0, w, h), self.behind.picture)
            }
            _ => (Point::new(0.0, 0.0), own, None),
        };
        let page = Rect::new(at.x, at.y, own.w, own.h);
        let pictured = !theme.wallpaper.is_empty() && theme.wallpaper_opacity > 0.0;
        let waves = theme.waves.mode != crate::theme::WaveMode::None;
        let wall = crate::list::Wallpaper::of(theme, if theme.wallpaper_behind() { all } else { picture.unwrap_or(page) }, scale);
        if wall.is_none() && !theme.wallpaper.is_empty() {
            crate::preview::thumbs::tell_when_read(self.hwnd);
        }
        // (Where the skin's words would be lost on the picture, its panels' colour goes over it.)
        let veiled = |r: &mut Renderer, w: &crate::list::Wallpaper, area: Rect| {
            if let Some(veil) = w.veil(theme) {
                r.fill_rect(area, veil);
            }
            true
        };
        let own_corners = self.is_tab();
        let r = &mut self.renderer;
        r.set_origin(-at.x, -at.y);
        let plain = |r: &mut Renderer| {
            r.clear(theme.window);
            if theme.window_paint.gradient().is_some() {
                r.fill_paint(all, 0.0, &theme.window_paint);
            }
        };
        if theme.wallpaper_behind() {
            let draw = |r: &mut Renderer| {
                plain(r);
                r.fill_paint(all, 0.0, &theme.panel_paint);
                wall.as_ref().is_none_or(|w| w.paint(r, theme, all) && veiled(r, w, all))
            };
            // (The processor keeps a copy of it, software.rs.)
            match &wall {
                Some(w) => r.backdrop(all, || format!("settings {at:?} {:?} {:?} {:?} {}", theme.window, theme.window_paint, theme.panel_paint, w.key(theme, all)), draw),
                None => {
                    draw(r);
                }
            }
        } else {
            plain(r);
            if theme.sees_behind() {
                // (The page's own colour, under the waves too: waves.rs `paint_under`.)
                let round = if own_corners { theme.panel_corner().min(page.h / 2.0) } else { 0.0 };
                r.fill_paint(page, round, &theme.panel_paint);
            }
        }
        if waves {
            crate::skin::waves::paint(r, &theme.waves, all, crate::skin::waves::drift());
        }
        if !(options::plain(theme) || pictured || waves) {
            let (nav, title) = (self.nav_w() + b, self.title_h() + b);
            let r = &mut self.renderer;
            r.fill_paint(Rect::new(page.x, page.y + title, page.w, page.h - title), 0.0, &theme.sidebar_paint);
            r.fill_paint(Rect::new(page.x + nav, page.y + title, page.w - nav, page.h - title), 0.0, &theme.toolbar_paint);
            return;
        }
        let round = if self.is_tab() { theme.panel_corner().min(page.h / 2.0) } else { 0.0 };
        if !theme.wallpaper_behind() {
            let r = &mut self.renderer;
            if round > 0.0 {
                r.push_round_clip(page, round);
            }
            let area = picture.unwrap_or(page);
            // (See-through to the skin's waves, as the file list is.)
            let paint = theme.through(&theme.panel_paint).with_strength(theme.bar_fade());
            let draw = |r: &mut Renderer| {
                r.push_clip(page);
                r.fill_paint(page, 0.0, &paint);
                let whole = wall.as_ref().is_none_or(|w| w.paint(r, theme, area) && veiled(r, w, area));
                r.pop_clip();
                whole
            };
            match &wall {
                Some(w) if paint.is_opaque() => r.backdrop(page, || format!("settings page {at:?} {:?} {}", paint, w.key(theme, area)), draw),
                _ => {
                    draw(r);
                }
            }
            if round > 0.0 {
                r.pop_round_clip();
            }
        }
        // (The thin edge round the panels, over the main window's own.)
        if self.is_tab() && theme.panel_border.a > 0.0 {
            self.renderer.stroke_round_rect(page.inset(0.5, 0.5), (round - 0.5).max(0.0), 1.0, theme.panel_border);
        }
    }

    fn paint_caption(&mut self, theme: &Theme) {
        let close = self.close_rect();
        let r = &mut self.renderer;
        let bar = Rect::new(0.0, 0.0, self.size.0, close.h);
        if options::plain(theme) {
            let color = if self.active { theme.text } else { theme.muted };
            r.text("Settings", Rect::new(14.0, 0.0, (bar.w - 28.0 - ksize::CLOSE_W).max(0.0), bar.h), &TextStyle::new(color).semibold());
        } else {
            kit::title_bar(r, theme, bar, self.active);
            // (No logo in Settings, whatever the skin.)
            crate::retro::title(r, theme, Rect::new(10.0, 0.0, (bar.w - 10.0 - ksize::CLOSE_W).max(0.0), bar.h), "Settings", self.active);
        }
        let hot = self.hover == Some(Hot::Close);
        kit::close_button(r, theme, close, hot, hot && self.pressed == Some(Hot::Close), self.active);
    }

    /// The search box's frame and its magnifier (the real text box sits in it, `place_search`).
    fn paint_search(&mut self, theme: &Theme) {
        let rect = self.search_rect();
        let shown = self.search_at.is_some();
        let typing = shown && self.search_box.has_focus();
        let r = &mut self.renderer;
        if options::plain(theme) {
            let radius = options::corner(theme, 8.0);
            // (As solid as the text box in it.)
            r.fill_round_rect(rect, radius, theme.input_over(ground(theme)));
            let edge = if typing { theme.accent } else if theme.input_border.a > 0.0 { theme.input_border } else { theme.line };
            r.stroke_round_rect(rect.inset(0.5, 0.5), (radius - 0.5).max(0.0), 1.0, edge);
        } else {
            kit::field(r, theme, rect, None, typing, Look::enabled());
        }
        lucide::draw_at(r, lucide::SEARCH, Point::new(rect.x + 17.0, rect.y + rect.h / 2.0), 15.0, theme.muted);
        if !shown {
            r.text(&self.query, search_words(rect), &TextStyle::new(theme.text));
        }
    }

    /// The pages: each one's picture and name, the one shown marked.
    fn paint_nav(&mut self, theme: &Theme) {
        let searching = !self.query.trim().is_empty();
        let plain = options::plain(theme);
        if plain {
            let top = self.title_h();
            let line = Rect::new(self.nav_w() - 1.0, top, 1.0, self.size.1 - top);
            self.renderer.fill_rect(line, theme.line);
        }
        for (i, name) in PAGES.iter().enumerate() {
            let rect = self.nav_rect(i);
            let on = i == self.page && !searching;
            let look = Look { hover: self.hover == Some(Hot::Nav(i)), focused: self.cues && self.focus == Spot::Nav && i == self.page, ..Look::enabled() };
            let narrow = self.narrow();
            let r = &mut self.renderer;
            let mut icon_x = rect.x + if narrow { rect.w / 2.0 } else { NAV_ICON_X + SIDE / 2.0 };
            let ink = if plain {
                let radius = options::corner(theme, 7.0);
                if on || look.hover {
                    options::under(r, theme, rect, radius);
                }
                if on {
                    r.fill_paint(rect, radius, &theme.accent_tint_paint);
                } else if look.hover {
                    r.fill_paint(rect, radius, &theme.hover_paint);
                }
                if !narrow {
                    let words = Rect::new(rect.x + NAV_TEXT_X, rect.y, (rect.w - NAV_TEXT_X - 4.0).max(0.0), rect.h);
                    r.text(name, words, &TextStyle::new(if on { theme.selection_text } else { theme.text }).size(ksize::NAV_FONT));
                }
                if look.focused {
                    kit::focus_ring_round(r, theme, rect, radius, 0.0);
                }
                if on { theme.accent } else { options::quiet(theme) }
            } else {
                // (The name out of sight in the narrow column.)
                let row = Rect::new(rect.x - NAV_PAD_X.min(rect.x), rect.y, rect.w + 2.0 * NAV_PAD_X.min(rect.x), rect.h);
                kit::nav_item(r, theme, row, if narrow { "" } else { name }, on, look, NAV_PAD_X + NAV_TEXT_X);
                if self.classic && !narrow {
                    icon_x += 9.0;
                }
                // (On a solid selection the accent might not show: the name's own colour.)
                match (on, kit::panels(theme)) {
                    (true, true) => theme.sidebar_selection_text,
                    (true, false) => theme.selection_text,
                    (false, _) => theme.sidebar_text.with_alpha(theme.sidebar_text.a * 0.7),
                }
            };
            page_icon(r, i, Point::new(icon_x, rect.y + rect.h / 2.0), ink);
        }
    }

    /// In the narrow column of pictures: the name of the page under the mouse.
    fn paint_nav_tip(&mut self, theme: &Theme) {
        let Some(Hot::Nav(i)) = self.hover.filter(|_| self.narrow()) else { return };
        let inside = Rect::new(0.0, 0.0, self.size.0, self.size.1);
        let at = self.nav_rect(i);
        crate::list::paint_tip(&mut self.renderer, theme, PAGES[i], at, inside, size::FONT);
    }

    fn paint_page(&mut self, theme: &Theme) {
        let content = self.content_rect();
        self.renderer.push_clip(content);
        let dy = content.y - self.scroller.offset;
        let shift = |r: Rect| Rect::new(r.x, r.y + dy, r.w, r.h);
        for block in &self.blocks {
            let r = &mut self.renderer;
            match block {
                Block::Title(rect, text) => r.text(text, shift(*rect), &TextStyle::new(theme.text).size(PAGE_TITLE_FONT).semibold()),
                Block::Heading(rect, text) => {
                    let color = if kit::panels(theme) { theme.panel_header_text } else { options::quiet(theme) };
                    r.text(text, shift(*rect), &TextStyle::new(color).semibold());
                }
                Block::Card(rect) => options::card(r, theme, shift(*rect)),
                Block::Line(rect) => kit::separator(r, theme, rect.x, rect.y + dy, rect.w),
                Block::Group(rect, text) => kit::group(r, theme, shift(*rect), text),
                Block::Note(rect, text) => r.text(text, shift(*rect), &TextStyle::new(options::quiet(theme))),
            }
        }
        if let Some(rect) = self.reset_at.map(shift) {
            let hot = self.hover == Some(Hot::Reset) || self.reset_asked_at.is_some();
            let ink = if hot { theme.text } else { options::quiet(theme) };
            let words = self.reset_words();
            let r = &mut self.renderer;
            lucide::draw_at(r, lucide::ROTATE_CCW, Point::new(rect.x + 6.0 + RESET_ICON / 2.0, rect.y + rect.h / 2.0), RESET_ICON, ink);
            let x = rect.x + 6.0 + RESET_ICON + 6.0;
            r.text(words, Rect::new(x, rect.y, rect.right() - x, rect.h), &TextStyle::new(ink));
            if self.cues && self.focus == Spot::Reset {
                kit::focus_ring_round(r, theme, rect, options::corner(theme, 6.0), 0.0);
            }
        }
        for i in 0..self.rows.len() {
            let rect = shift(self.rows[i].rect);
            if rect.bottom() >= content.y && rect.y <= content.bottom() {
                self.paint_row(theme, i, dy);
            }
        }
        self.renderer.pop_clip();
        let hover = matches!(self.hover, Some(Hot::Thumb)) || self.drag.is_some();
        let track = self.track();
        kit::scrollbar(&mut self.renderer, theme, track, &self.scroller, hover, self.holding.hold_of(0));
    }

    fn look_of(&self, i: usize, part: Part) -> Look {
        let me = Hot::Ctl(i, part);
        Look {
            hover: self.hover == Some(me),
            pressed: self.pressed == Some(me) && self.hover == Some(me),
            focused: self.cues && self.focus == Spot::Ctl(i, part),
            enabled: self.rows[i].enabled,
        }
    }

    fn paint_row(&mut self, theme: &Theme, i: usize, dy: f32) {
        let looks: Vec<Look> = self.rows[i].parts().into_iter().map(|part| self.look_of(i, part)).collect();
        let look_at = |part: Part, parts: &[Part]| parts.iter().position(|p| *p == part).map_or(Look::enabled(), |n| looks[n]);
        let chosen = self.chosen(&self.rows[i].row.ctl);
        let p = &self.rows[i];
        let parts = p.parts();
        let shift = |r: Rect| Rect::new(r.x, r.y + dy, r.w, r.h);
        let rect = shift(p.rect);
        // (A greyed row, the words of its choices with it.)
        let title_color = if p.enabled { theme.text } else { theme.text.with_alpha(theme.text.a * 0.45) };
        let quiet = options::quiet(theme);
        let quiet = if p.enabled { quiet } else { quiet.with_alpha(quiet.a * 0.45) };
        let r = &mut self.renderer;
        let mut y = rect.y + p.text_y;
        for line in &p.title {
            r.text(line, Rect::new(p.text_x, y, p.text_w, TITLE_LINE), &TextStyle::new(title_color));
            y += TITLE_LINE;
        }
        for line in &p.note {
            r.text(line, Rect::new(p.text_x, y, p.text_w, NOTE_LINE), &TextStyle::new(quiet).size(ksize::NOTE_FONT));
            y += NOTE_LINE;
        }
        if let Some(info) = p.info.map(shift) {
            let hot = self.hover == Some(Hot::Info(i)) || self.info_open == Some(p.row.key);
            lucide::draw(r, lucide::INFO, info, if hot { theme.accent } else { quiet });
        }
        let main = p.main.map(shift);
        let second = p.second.map(shift);
        let now = self.started.elapsed().as_secs_f64();
        // Where a switch or tick is drawn: at its value, or on its way there just after a flip.
        let flips = &mut self.flips;
        let mut flip = |part: Part| {
            let on = toggle_on(&p.row.ctl, &self.values);
            flip_id(&p.row.ctl, part).map_or(if on { 1.0 } else { 0.0 }, |id| flips.at(&id, on, now))
        };
        let flipper = if p.shape == Shape::Switch { options::switch } else { kit::checkbox };
        if let Some(strip) = p.strip {
            options::strip(r, theme, shift(strip), p.enabled);
        }
        match &p.row.ctl {
            Ctl::Toggle(_) | Ctl::ToggleNot(_) | Ctl::ToggleIn(..) => {
                if let Some(m) = main {
                    flipper(r, theme, m, flip(Part::Main), look_at(Part::Main, &parts));
                }
            }
            Ctl::ButtonToggle(label, _, _) => {
                if let Some(m) = main {
                    options::button(r, theme, m, label, look_at(Part::Main, &parts));
                }
                if let Some(s) = second {
                    flipper(r, theme, s, flip(Part::Second), look_at(Part::Second, &parts));
                }
            }
            Ctl::Choice(_, choices) if p.shape != Shape::Plain => {
                for (n, (o, (_, label))) in p.options.iter().zip(choices).enumerate() {
                    let (o, look) = (shift(*o), look_at(Part::Option(n), &parts));
                    if p.shape == Shape::Choices {
                        options::choice(r, theme, o, label, chosen == Some(n), look);
                        continue;
                    }
                    kit::radio(r, theme, o, if chosen == Some(n) { 1.0 } else { 0.0 }, look);
                    let x = o.right() + CHECK_GAP;
                    r.text(label, Rect::new(x, o.y + (CHECK - OPTION_H) / 2.0, (rect.right() - x).max(0.0), OPTION_H), &TextStyle::new(title_color));
                }
            }
            Ctl::Choice(key, choices) => {
                if let Some(m) = main {
                    let label = chosen.map(|n| choices[n].1.clone()).unwrap_or_else(|| match self.values.get(*key) {
                        Some(Value::String(s)) => s.clone(),
                        // (A width dragged by hand, not one of the choices: with its unit, like them.)
                        Some(Value::Number(n)) => n.as_f64().map_or_else(String::new, |n| if *key == "DetailsWidth" { format!("{} px", n.round()) } else { format!("{}", n.round()) }),
                        _ => String::new(),
                    });
                    options::dropdown(r, theme, m, &label, look_at(Part::Main, &parts));
                }
            }
            Ctl::Several(picks) => {
                for (n, (o, pick)) in p.options.iter().zip(picks).enumerate() {
                    let look = look_at(Part::Option(n), &parts);
                    let look = Look { enabled: look.enabled && pick_usable(&self.values, pick), ..look };
                    options::pick(r, theme, shift(*o), pick.label, toggle_on(&pick.ctl(), &self.values), look);
                }
            }
            Ctl::Button(label, _) => {
                if let Some(m) = main {
                    options::button(r, theme, m, label, look_at(Part::Main, &parts));
                }
            }
            Ctl::Shortcut(_, keys, _) => {
                if let Some(m) = main {
                    options::button(r, theme, m, keys, look_at(Part::Main, &parts));
                }
                if let Some(s) = second {
                    options::button(r, theme, s, RESET_ONE, look_at(Part::Second, &parts));
                }
            }
            Ctl::Folder => {
                if let Some(m) = main {
                    // The real text box sits on top while the whole of it is in view; otherwise the
                    // frame shows the text itself.
                    let shown = self.box_at.is_some();
                    let text = self.values.get("StartupFolder").and_then(Value::as_str).unwrap_or("");
                    kit::field(r, theme, m, (!shown).then_some(text), shown && self.folder_box.has_focus(), look_at(Part::Main, &parts));
                }
                if let Some(s) = second {
                    options::button(r, theme, s, BROWSE, look_at(Part::Second, &parts));
                }
            }
            Ctl::Text(keys) => {
                if let Some(at) = p.hit.map(shift) {
                    r.text(keys, at, &TextStyle::new(options::quiet(theme)).semibold().align(Align::Right));
                }
            }
            Ctl::None => {}
        }
    }

    /// Puts the start folder's text box over its frame - when the frame is wholly in view - or
    /// hides it.
    fn place_box(&mut self) {
        let content = self.content_rect();
        let want = self.rows.iter().find(|p| p.row.ctl == Ctl::Folder).and_then(|p| p.main).map(|m| self.on_screen(m)).filter(|m| m.y >= content.y && m.bottom() <= content.bottom());
        // The box shows the saved folder - unless someone is typing in it.
        let text = self.values.get("StartupFolder").and_then(Value::as_str).unwrap_or("").to_string();
        if want.is_some() && !self.folder_box.has_focus() && text != self.box_text {
            self.folder_box.set_text(&text);
            self.box_text = text;
        }
        if want == self.box_at {
            return;
        }
        match want {
            Some(rect) => {
                let b = self.border();
                self.folder_box.place(Rect::new(rect.x + b, rect.y + b, rect.w, rect.h).inset(1.0, 1.0), 7.0, self.scale());
                if self.box_at.is_none() {
                    self.folder_box.show();
                }
            }
            None => {
                if self.folder_box.has_focus() {
                    self.folder_box.give_focus_back();
                }
                self.folder_box.hide();
                self.wine_repaint();
            }
        }
        self.box_at = want;
        if self.focus_box_soon && self.box_at.is_some() {
            self.focus_box_soon = false;
            self.folder_box.focus();
            self.folder_box.select_all();
        }
    }

    /// Puts the search box in its frame.
    fn place_search(&mut self) {
        let rect = self.search_rect();
        if self.search_at == Some(rect) {
            return;
        }
        let (b, words) = (self.border(), search_words(rect));
        self.search_box.place(Rect::new(words.x + b, words.y + b, words.w, words.h), 0.0, self.scale());
        if self.search_at.is_none() {
            self.search_box.show();
        }
        self.search_at = Some(rect);
    }

    /// Under Wine a hidden text box stays on screen until a later frame replaces it.
    fn wine_repaint(&mut self) {
        if frame::is_wine() {
            self.repaint_until = self.now() + 0.3;
            self.invalidate();
        }
    }

    // ------------------------------------------------------------ the mouse

    fn target_at(&self, p: Point) -> Option<Hot> {
        if p.y < self.title_h() {
            return self.close_rect().contains(p).then_some(Hot::Close);
        }
        if let Some(i) = (0..PAGES.len()).find(|&i| self.nav_rect(i).contains(p)) {
            return Some(Hot::Nav(i));
        }
        if !self.content_rect().contains(p) {
            return None;
        }
        if let Some(thumb) = self.scroller.thumb(self.track()) {
            if thumb.inset(-4.0, 0.0).contains(p) {
                return Some(Hot::Thumb);
            }
        }
        if self.reset_at.is_some_and(|r| self.on_screen(r).contains(p)) {
            return Some(Hot::Reset);
        }
        if let Some(i) = self.rows.iter().position(|placed| placed.info.is_some_and(|r| self.on_screen(r).inset(-3.0, -3.0).contains(p))) {
            return Some(Hot::Info(i));
        }
        for (i, placed) in self.rows.iter().enumerate() {
            for part in placed.parts() {
                let Some(r) = placed.hit_of(part).map(|r| self.on_screen(r)) else { continue };
                if r.contains(p) {
                    return Some(Hot::Ctl(i, part));
                }
            }
        }
        None
    }

    fn client_point(&self, lparam: LPARAM) -> Point {
        let (s, b) = (self.scale(), self.border());
        Point::new((lparam.0 & 0xffff) as i16 as f32 / s - b, ((lparam.0 >> 16) & 0xffff) as i16 as f32 / s - b)
    }

    fn mouse_move(&mut self, p: Point) {
        if !self.tracking {
            let mut tme = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: self.hwnd, dwHoverTime: 0 };
            // SAFETY: a valid struct for our own window.
            self.tracking = unsafe { TrackMouseEvent(&mut tme) }.is_ok();
        }
        if self.holding.active() {
            self.holding.at = p;
            return;
        }
        if let Some(grab) = self.drag {
            let track = self.track();
            if let Some(thumb) = self.scroller.thumb(track) {
                let to = self.scroller.offset_for_thumb(track, thumb.h, p.y - grab);
                self.scroller.jump_to(to);
                self.invalidate();
            }
            return;
        }
        let hover = self.target_at(p);
        if hover != self.hover {
            self.hover = hover;
            self.invalidate();
        }
    }

    /// Right-click on a shortcut's keys button: the shortcut has no keys any more ("Not set"; RESET
    /// gives them back). Elsewhere it does nothing.
    fn right_click(&mut self, p: Point, app: &mut AppState) -> Vec<Ask> {
        let Some(Hot::Ctl(i, Part::Main)) = self.target_at(p) else { return Vec::new() };
        let Ctl::Shortcut(name, ..) = &self.rows[i].row.ctl else { return Vec::new() };
        let Some(spec) = crate::keymap::ALL.iter().find(|s| s.name == *name) else { return Vec::new() };
        if !self.rows[i].enabled {
            return Vec::new();
        }
        self.stop_waiting();
        self.shortcut_said = None;
        self.set_focus(Spot::Ctl(i, Part::Main));
        let saved = &app.settings.shortcuts;
        let new = crate::keymap::KeyMap::of(saved).remove(saved, spec.action);
        self.set_shortcuts(app, new)
    }

    fn mouse_down(&mut self, p: Point) -> Vec<Ask> {
        self.cues = false;
        self.act_on_char = None;
        // A click anywhere ends waiting for a shortcut's new keys (its own button starts it again).
        self.stop_waiting();
        // An older Windows' scroll bar: an arrow button moves the page a line, the track a page,
        // again and again while the button is held.
        let (place, now) = (self.bar.place(self.content_rect()), self.now());
        if self.holding.press(self.hwnd, place, &mut self.scroller, 0, p, now) {
            self.invalidate();
            return Vec::new();
        }
        // The search box's magnifier and edge belong to it (its text box is only where the words go).
        if self.search_rect().contains(p) {
            self.set_focus(Spot::Search);
            return Vec::new();
        }
        let target = self.target_at(p);
        // SAFETY: focus and capture on our own window.
        unsafe {
            if GetFocus() != self.hwnd {
                crate::frame::testhide::focus(self.hwnd);
            }
            SetCapture(self.hwnd);
        }
        self.pressed = target;
        match target {
            Some(Hot::Nav(i)) => {
                // A page picked while searching: the search is over.
                self.clear_search();
                self.go_to_page(i, false);
                self.focus = Spot::Nav;
            }
            Some(Hot::Thumb) => {
                if let Some(thumb) = self.scroller.thumb(self.track()) {
                    self.drag = Some(p.y - thumb.y);
                }
            }
            Some(Hot::Ctl(i, part)) if self.rows[i].enabled => {
                if self.rows[i].row.ctl == Ctl::Folder && part == Part::Main {
                    self.folder_box.focus();
                }
                self.focus = Spot::Ctl(i, part);
            }
            Some(Hot::Reset) => self.focus = Spot::Reset,
            _ => {}
        }
        self.invalidate();
        Vec::new()
    }

    fn mouse_up(&mut self, p: Point, app: &mut AppState) -> Vec<Ask> {
        if self.holding.release(self.hwnd) {
            // SAFETY: releasing our own capture.
            unsafe {
                let _ = ReleaseCapture();
            }
            self.invalidate();
            return Vec::new();
        }
        let was = self.pressed.take();
        self.drag = None;
        // SAFETY: releasing our own capture.
        unsafe {
            let _ = ReleaseCapture();
        }
        self.invalidate();
        if was.is_none() || was != self.target_at(p) {
            return Vec::new();
        }
        match was {
            Some(Hot::Close) => vec![Ask::Job(Job::Close)],
            Some(Hot::Ctl(i, part)) => self.activate(i, part, app),
            Some(Hot::Reset) => self.reset_page(app),
            Some(Hot::Info(i)) => {
                let key = self.rows[i].row.key;
                self.info_open = if self.info_open == Some(key) { None } else { Some(key) };
                self.layout_dirty = true;
                self.invalidate();
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn wheel(&mut self, notches: f32) {
        if self.scroller.scroll_by(-notches * WHEEL_STEP, self.now()) {
            self.invalidate();
        }
    }

    // ------------------------------------------------------------ the keyboard

    /// The places that can have the keyboard, in Tab order.
    fn spots(&self) -> Vec<Spot> {
        let mut spots = vec![Spot::Search, Spot::Nav];
        spots.extend(self.reset_at.map(|_| Spot::Reset));
        for (i, p) in self.rows.iter().enumerate().filter(|(_, p)| p.enabled) {
            let usable = |part: &Part| match (&p.row.ctl, part) {
                (Ctl::Several(picks), Part::Option(n)) => picks.get(*n).is_none_or(|pick| pick_usable(&self.values, pick)),
                _ => true,
            };
            spots.extend(p.parts().into_iter().filter(usable).map(|part| Spot::Ctl(i, part)));
        }
        spots
    }

    /// Moves the keyboard `step` places on (Tab, Shift+Tab, the arrows), round the ends when `wrap`.
    fn move_focus(&mut self, step: i32, wrap: bool) {
        let spots = self.spots();
        let at = spots.iter().position(|s| *s == self.focus).unwrap_or(0) as i32;
        let n = spots.len() as i32;
        let next = if wrap { (at + step).rem_euclid(n) } else { (at + step).clamp(0, n - 1) };
        self.set_focus(spots[next as usize]);
    }

    /// The choice right or left of the one with the keyboard, among those side by side.
    fn beside(&self, right: bool) -> Option<Spot> {
        let Spot::Ctl(i, Part::Option(n)) = self.focus else { return None };
        let n = if right { n + 1 } else { n.checked_sub(1)? };
        self.rows.get(i)?.options.get(n).map(|_| Spot::Ctl(i, Part::Option(n)))
    }

    /// Up or Down: to the control above or below. Choices side by side are one place, at the one in
    /// use (or the first of several to pick from).
    fn move_line(&mut self, down: bool) {
        let spots = self.spots();
        let line = |s: &Spot| match s {
            Spot::Ctl(i, Part::Option(_)) if self.rows[*i].shape != Shape::Radios => Some(*i),
            _ => None,
        };
        let at = spots.iter().position(|s| *s == self.focus).unwrap_or(0);
        let from = line(&spots[at]);
        let next = if down { spots[at..].iter().skip(1).find(|s| from.is_none() || line(s) != from) } else { spots[..at].iter().rev().find(|s| from.is_none() || line(s) != from) };
        let Some(&next) = next else { return };
        self.set_focus(match line(&next) {
            Some(i) => Spot::Ctl(i, Part::Option(self.chosen(&self.rows[i].row.ctl).unwrap_or(0))),
            None => next,
        });
    }

    /// Gives the keyboard to `spot` and scrolls it into view.
    fn set_focus(&mut self, spot: Spot) {
        self.focus = spot;
        self.cues = true;
        if spot != Spot::Search && self.search_box.has_focus() {
            self.search_box.give_focus_back();
        }
        match spot {
            Spot::Search => {
                self.search_box.focus();
                self.search_box.select_all();
            }
            Spot::Ctl(i, part) => {
                let row = self.rows[i].rect;
                if self.rows[i].row.ctl == Ctl::Folder && part == Part::Main {
                    // The text box takes the keyboard itself: bring it into view at once.
                    if row.y < self.scroller.offset || row.bottom() > self.scroller.offset + self.content_rect().h {
                        self.scroller.jump_to(row.y - 40.0);
                    }
                    self.focus_box_soon = true;
                    self.box_at = None; // placed again (and focused) on the next frame
                } else {
                    if self.folder_box.has_focus() {
                        self.folder_box.give_focus_back();
                    }
                    let shown = self.rows[i].rect_of(part).unwrap_or(row);
                    self.scroller.reveal(shown.y.min(row.y), shown.bottom(), 16.0, self.now());
                }
            }
            Spot::Reset | Spot::Nav => {
                if self.folder_box.has_focus() {
                    self.folder_box.give_focus_back();
                }
                if spot == Spot::Reset {
                    self.scroller.scroll_to(0.0, self.now());
                }
            }
        }
        self.invalidate();
    }

    /// Back from what a search found to the page. False when there's nothing to go back from.
    pub fn back(&mut self) -> bool {
        if self.query.trim().is_empty() {
            return false;
        }
        self.clear_search();
        self.set_focus(Spot::Nav);
        true
    }

    fn go_to_page(&mut self, page: usize, keyboard: bool) {
        let page = page.min(PAGES.len() - 1);
        if page != self.page {
            self.page = page;
            self.stop_waiting();
            self.layout_dirty = true;
            self.scroller.jump_to(0.0);
            self.hover = None;
            self.reset_asked_at = None;
        }
        self.focus = Spot::Nav;
        self.cues = keyboard;
        if self.folder_box.has_focus() {
            self.folder_box.give_focus_back();
        }
        self.invalidate();
    }

    /// Empties the search box (the page shows again).
    fn clear_search(&mut self) {
        if !self.query.is_empty() {
            self.query.clear();
            self.search_box.set_text("");
            self.layout_dirty = true;
            self.scroller.jump_to(0.0);
            self.invalidate();
        }
    }

    /// A key, when the window (not a text box) has the keyboard. Returns whether it was used.
    fn key(&mut self, vk: u16, app: &mut AppState, asks: &mut Vec<Ask>) -> bool {
        // SAFETY: plain key-state queries.
        let (ctrl, shift, alt) = unsafe { (GetKeyState(VK_CONTROL.0 as i32) < 0, GetKeyState(VK_SHIFT.0 as i32) < 0, GetKeyState(VK_MENU.0 as i32) < 0) };
        let is = |k: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY| vk == k.0;
        let n = PAGES.len();
        self.act_on_char = None; // a new key: an earlier one's character won't come any more
        if let Some(name) = self.waiting {
            asks.extend(self.take_shortcut(name, vk, ctrl, shift, alt, app));
            return true;
        }
        // Light/dark mode, with its shortcut as in the main window (an Alt one too).
        let theme_key = crate::keymap::KeyMap::of_settings(&app.settings).find(crate::keymap::Chord::new(vk, ctrl, shift, alt)) == Some(crate::keymap::Action::LightDarkMode);
        // As a tab: the main window's shortcuts (Back, the tabs, Ctrl+W) are the main window's to
        // carry out (`Window::settings_key`).
        let tab = self.is_tab();
        if alt && !is(VK_DOWN) && !theme_key {
            return false; // Alt+F4, Alt+Space: Windows
        }
        let view = self.content_rect().h;
        let now = self.now();
        match () {
            _ if tab && is(VK_BACK) && !ctrl && !shift => {
                self.back();
            }
            _ if is(VK_ESCAPE) || (ctrl && vk == 'W' as u16 && !tab) => asks.push(Ask::Job(Job::Close)),
            _ if tab && ctrl && is(VK_TAB) => return false,
            _ if (ctrl && is(VK_TAB) && !shift) || (ctrl && is(VK_NEXT)) => self.go_to_page((self.page + 1) % n, true),
            _ if (ctrl && is(VK_TAB) && shift) || (ctrl && is(VK_PRIOR)) => self.go_to_page((self.page + n - 1) % n, true),
            _ if ctrl && vk == 'F' as u16 => self.set_focus(Spot::Search),
            _ if is(VK_TAB) => self.move_focus(if shift { -1 } else { 1 }, true),
            _ if theme_key => asks.push(Ask::Command(Command::ToggleTheme)),
            _ if ctrl && is(VK_OEM_COMMA) => {}
            _ if self.focus == Spot::Nav && !alt && (is(VK_UP) || is(VK_DOWN)) => {
                self.clear_search();
                let page = if is(VK_UP) { self.page.saturating_sub(1) } else { (self.page + 1).min(n - 1) };
                self.go_to_page(page, true);
            }
            _ if self.focus == Spot::Nav && (is(VK_RIGHT) || is(VK_RETURN)) => {
                // Into the page: its first setting, past "Reset this page".
                if let Some(&first) = self.spots().iter().find(|s| matches!(s, Spot::Ctl(..))) {
                    self.set_focus(first);
                }
            }
            // Left and Right go along choices side by side.
            _ if (is(VK_LEFT) || is(VK_RIGHT)) && self.beside(is(VK_RIGHT)).is_some() => {
                if let Some(spot) = self.beside(is(VK_RIGHT)) {
                    self.set_focus(spot);
                }
            }
            // (Not Alt+Down: that opens a drop-down, below.)
            _ if !alt && (is(VK_UP) || is(VK_DOWN)) => self.move_line(is(VK_DOWN)),
            _ if is(VK_LEFT) && self.focus != Spot::Nav => self.set_focus(Spot::Nav),
            _ if is(VK_SPACE) || is(VK_RETURN) || is(VK_F4) || (alt && is(VK_DOWN)) => {
                self.cues = true;
                let press = is(VK_SPACE) || is(VK_RETURN);
                match self.focus {
                    Spot::Ctl(i, part) => {
                        let dropdown = matches!(self.rows.get(i).map(|p| (&p.row.ctl, part)), Some((Ctl::Choice(..), Part::Main)));
                        if dropdown && press {
                            // The character Windows makes from Space or Enter is already on its way;
                            // in the drop-down's menu it would close the menu again. Open it when the
                            // character has come (WM_CHAR).
                            self.act_on_char = Some((i, part));
                        } else if dropdown || !(is(VK_F4) || alt) {
                            asks.extend(self.activate(i, part, app));
                        }
                    }
                    Spot::Reset if press => asks.extend(self.reset_page(app)),
                    _ => {}
                }
                self.invalidate();
            }
            _ if is(VK_NEXT) || is(VK_PRIOR) => {
                let step = (view - 40.0).max(40.0);
                if self.scroller.scroll_by(if is(VK_NEXT) { step } else { -step }, now) {
                    self.invalidate();
                }
            }
            _ if is(VK_HOME) || is(VK_END) => {
                let to = if is(VK_HOME) { 0.0 } else { self.scroller.max() };
                if self.scroller.scroll_to(to, now) {
                    self.invalidate();
                }
            }
            _ => return false,
        }
        true
    }

    // ------------------------------------------------------------ changing things

    /// A key pressed while a shortcut waits for its new keys: Esc stops waiting; Ctrl, Shift or
    /// Alt alone go on waiting; other keys become the shortcut at once, or are refused with a line
    /// saying why (and it goes on waiting). What each key means is keymap.rs's to say.
    fn take_shortcut(&mut self, name: &'static str, vk: u16, ctrl: bool, shift: bool, alt: bool, app: &mut AppState) -> Vec<Ask> {
        use crate::keymap::{KeyMap, Pressed, ALL};
        let Some(spec) = ALL.iter().find(|s| s.name == name) else {
            self.stop_waiting();
            return Vec::new();
        };
        let saved = app.settings.shortcuts.clone();
        // (Read as the main window reads its keys: Ctrl+\ is the key that types "\" here.)
        let keys = crate::window::pressed_chord(vk, crate::ui::Mods { ctrl, shift, alt }, &KeyMap::of(&saved));
        match crate::keymap::pressed_while_waiting(&saved, spec.action, keys) {
            Pressed::Wait => Vec::new(),
            Pressed::Stop => {
                self.stop_waiting();
                Vec::new()
            }
            Pressed::Set(new) => {
                self.stop_waiting();
                self.set_shortcuts(app, new)
            }
            Pressed::Refused(why) => {
                self.shortcut_said = Some((name, why));
                self.layout_dirty = true;
                self.invalidate();
                Vec::new()
            }
        }
    }

    /// No shortcut waits for its keys any more (and what was said about the last ones goes).
    fn stop_waiting(&mut self) {
        if self.waiting.is_some() || self.shortcut_said.is_some() {
            self.waiting = None;
            self.shortcut_said = None;
            self.layout_dirty = true;
            self.invalidate();
        }
    }

    /// Saves the changed shortcuts (settings.json's "Shortcuts"): they work at once.
    fn set_shortcuts(&mut self, app: &mut AppState, saved: std::collections::BTreeMap<String, String>) -> Vec<Ask> {
        let map: Map<String, Value> = saved.into_iter().map(|(k, v)| (k, Value::String(v))).collect();
        self.set_value(app, "Shortcuts", Value::Object(map))
    }

    /// Gives `key` a new value in `app.settings`, then does what that setting does right away.
    fn set_value(&mut self, app: &mut AppState, key: &'static str, value: Value) -> Vec<Ask> {
        let before = app.settings.clone();
        if !set_in(&mut app.settings, key, value.clone()) {
            log::error(&format!("Failed to give {key} the value {value} in the Settings window"));
            return Vec::new();
        }
        self.values = values_of(&app.settings);
        self.layout_dirty = true;
        self.invalidate();
        let mut asks = vec![Ask::RedrawMain];
        asks.extend(pages::after_change(key, &before, app).map(Ask::Command));
        // The messages that name a shortcut follow too (a change here, or RESET THIS PAGE).
        if key == "Shortcuts" {
            crate::keymap::remember(&app.settings.shortcuts);
        }
        // A window of its own instead of a tab, or the other way round: another kind of window, so this
        // one closes and the new one opens at the same row.
        if key == "SettingsOpens" && (app.settings.settings_opens == SettingsOpens::Tab) != self.is_tab() {
            asks.push(Ask::Job(Job::Close));
            asks.push(Ask::Command(Command::OpenSetting(self.page, pages::title_of(key).unwrap_or_default())));
        }
        asks
    }

    /// A control was clicked, or Space / Enter was pressed on it.
    fn activate(&mut self, i: usize, part: Part, app: &mut AppState) -> Vec<Ask> {
        let Some(p) = self.rows.get(i) else { return Vec::new() };
        if !p.enabled {
            return Vec::new();
        }
        let ctl = p.row.ctl.clone();
        let anchor = p.main.map(|m| self.on_screen(m));
        // A tick flipped by the person fades to its new look (if its value really changes; one
        // that changes later, Portable's, just shows its new look then).
        if let Some(id) = flip_id(&ctl, part) {
            let now = self.now();
            self.flips.start(&id, !toggle_on(&ctl, &self.values), now, kit::CHECK_TIME);
        }
        match (ctl, part) {
            // One of the choices shown: that one.
            (Ctl::Choice(k, choices), Part::Option(n)) => {
                let Some((v, _)) = choices.get(n) else { return Vec::new() };
                if self.values.get(k) == Some(&v.json()) {
                    return Vec::new();
                }
                self.set_value(app, k, v.json())
            }
            (Ctl::Toggle("@Portable"), _) => self.switch_portable(),
            (Ctl::Toggle(k), _) if k.starts_with('@') => {
                if let Err(e) = pages::set_outside(k, !bool_of(&self.values, k)) {
                    app.say(e);
                }
                // Laid out again: a row that needs this switch ("Temp Win+E Fix") is usable now, or not.
                self.layout_dirty = true;
                self.invalidate();
                Vec::new()
            }
            (Ctl::Toggle(k), _) | (Ctl::ButtonToggle(_, _, k), Part::Second) => {
                let on = bool_of(&self.values, k);
                self.set_value(app, k, Value::Bool(!on))
            }
            (Ctl::ToggleNot(k), _) => {
                let stored = bool_of(&self.values, k);
                self.set_value(app, k, Value::Bool(!stored))
            }
            (Ctl::ToggleIn(k, item), _) => self.flip_in_list(app, k, item),
            (Ctl::Several(picks), Part::Option(n)) => {
                let Some(pick) = picks.get(n).filter(|p| pick_usable(&self.values, p)) else { return Vec::new() };
                match pick.item {
                    Some(item) => self.flip_in_list(app, pick.key, item),
                    None => {
                        let on = bool_of(&self.values, pick.key);
                        self.set_value(app, pick.key, Value::Bool(!on))
                    }
                }
            }
            (Ctl::Choice(k, choices), _) => {
                let Some(at) = anchor else { return Vec::new() };
                let current = self.values.get(k).cloned();
                let mut items: Vec<MenuItem> = choices.iter().enumerate().map(|(n, (v, label))| MenuItem::new(n as u32 + 1, label).checked(Some(v.json()) == current)).collect();
                if k == "Skin" {
                    // The skin in use stands out: ticked and in bold.
                    for item in &mut items {
                        item.bold = item.checked;
                    }
                    items = skin_groups(&choices, items);
                }
                self.menu_for = Some((k, choices.iter().map(|(v, _)| *v).collect()));
                let b = self.border();
                let list = droplist::DropList { items, under: RECT::default(), look: droplist::DropLook::of(&app.theme), menu: false, right: false, keyboard: false };
                vec![Ask::Job(Job::Drop(list, Rect::new(at.x + b, at.y + b, at.w, at.h)))]
            }
            (Ctl::Button(_, act), _) | (Ctl::ButtonToggle(_, act, _), Part::Main) => self.act(act),
            // A shortcut's button: it waits for the new keys (see `key`). RESET: back to its default.
            (Ctl::Shortcut(name, ..), Part::Main) => {
                self.waiting = Some(name);
                self.shortcut_said = None;
                self.set_focus(Spot::Ctl(i, Part::Main));
                self.layout_dirty = true;
                self.invalidate();
                Vec::new()
            }
            (Ctl::Shortcut(name, ..), Part::Second) => {
                let Some(spec) = crate::keymap::ALL.iter().find(|s| s.name == name) else { return Vec::new() };
                let mut saved = app.settings.shortcuts.clone();
                saved.remove(spec.name);
                self.stop_waiting();
                // The keyboard stays on the row: its keys button (RESET goes now).
                self.set_focus(Spot::Ctl(i, Part::Main));
                match crate::keymap::KeyMap::of(&app.settings.shortcuts).change(&saved, spec.action, crate::keymap::Chord::parse(spec.default).unwrap_or_default()) {
                    Ok(new) => self.set_shortcuts(app, new),
                    // Its default went to another shortcut meanwhile: say so, as for a key pressed.
                    Err(why) => {
                        self.shortcut_said = Some((name, why));
                        self.layout_dirty = true;
                        self.invalidate();
                        Vec::new()
                    }
                }
            }
            (Ctl::Folder, Part::Main) => {
                self.set_focus(Spot::Ctl(i, Part::Main));
                Vec::new()
            }
            (Ctl::Folder, Part::Second) => {
                let start = self.values.get("StartupFolder").and_then(Value::as_str).unwrap_or("").to_string();
                vec![Ask::Job(Job::PickFolder(start))]
            }
            (Ctl::Text(_) | Ctl::None | Ctl::Several(_), _) | (_, Part::Option(_)) => Vec::new(),
        }
    }

    /// Puts `item` in the list setting `key` ("Columns"), or takes it out.
    fn flip_in_list(&mut self, app: &mut AppState, key: &'static str, item: &str) -> Vec<Ask> {
        let mut list: Vec<String> = self.values.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default();
        if let Some(at) = list.iter().position(|c| c == item) {
            list.remove(at);
        } else {
            list.push(item.to_string());
        }
        // Always in the order the columns are shown.
        let ordered: Vec<Value> = settings::COLUMN_NAMES.iter().filter(|c| list.iter().any(|l| l == *c)).map(|c| Value::String(c.to_string())).collect();
        self.set_value(app, key, Value::Array(ordered))
    }

    /// RESET THIS PAGE: every setting on the page back to its default - once it's pressed a second
    /// time (the first press asks for that). What Windows keeps ("@" names) stays as it is.
    fn reset_page(&mut self, app: &mut AppState) -> Vec<Ask> {
        let now = self.now();
        if !self.reset_asked_at.is_some_and(|t| now - t < CLEAR_CONFIRM_SECONDS) {
            self.reset_asked_at = Some(now);
            self.layout_dirty = true;
            self.invalidate();
            return Vec::new();
        }
        self.reset_asked_at = None;
        let mut keys: Vec<&'static str> = Vec::new();
        for item in self.page_items(self.page) {
            let Item::Card(rows) = item else { continue };
            for row in rows {
                let its = match row.ctl {
                    Ctl::Toggle(k) | Ctl::ToggleNot(k) | Ctl::ToggleIn(k, _) | Ctl::ButtonToggle(_, _, k) | Ctl::Choice(k, _) => vec![k],
                    Ctl::Several(picks) => picks.iter().map(|p| p.key).collect(),
                    Ctl::Folder => vec!["StartupFolder"],
                    Ctl::Shortcut(..) => vec!["Shortcuts"],
                    _ => continue,
                };
                for key in its {
                    if !key.starts_with('@') && !keys.contains(&key) {
                        keys.push(key);
                    }
                }
            }
        }
        let mut asks = Vec::new();
        for key in keys {
            let Some(default) = self.defaults.get(key).cloned() else { continue };
            if self.values.get(key) != Some(&default) {
                asks.extend(self.set_value(app, key, default));
            }
        }
        self.apply_theme(&app.theme);
        app.say(&format!("The {} page is back to its defaults.", PAGES[self.page]));
        self.layout_dirty = true;
        self.invalidate();
        asks
    }

    /// A button's job.
    fn act(&mut self, act: Act) -> Vec<Ask> {
        let to = self.poster();
        match act {
            Act::OpenSettingsFolder | Act::OpenLogsFolder => {
                let dir = if act == Act::OpenSettingsFolder { settings::config_now() } else { settings::folders().logs.clone() };
                // Made first if it isn't there yet (nothing was saved or logged so far), away from
                // this thread: it may be on a slow or redirected drive.
                shell::background("settings: open folder", move || {
                    let _ = std::fs::create_dir_all(&dir);
                    post(to, Bg::Open(dir.display().to_string()));
                });
            }
            Act::ReportBug => shell::open_link(&format!("https://github.com/{}/issues", settings::UPDATE_REPO)),
            Act::CopyBugInfo => {
                let text = bugreport::text(&self.values, &self.skins, &bugreport::machine());
                self.bug_said = Some(if shell::copy_text(self.hwnd, &text) { "Copied.".into() } else { "Failed to copy. Try again in a moment.".into() });
                self.layout_dirty = true;
                self.invalidate();
            }
            Act::Licenses => shell::open_link(&settings::license_page()),
            Act::ClearCache => {
                // Deleting files asks twice: the cache folder is next to glint.exe when portable,
                // where a folder called "cache" might not be only Glint's.
                let now = self.now();
                if self.clearing {
                    return Vec::new(); // already under way
                }
                if self.cache_size == Some(0) {
                    self.cache_said = Some("The cache is already empty.".into());
                } else if self.clear_asked_at.is_some_and(|t| now - t < CLEAR_CONFIRM_SECONDS) {
                    self.clear_asked_at = None;
                    self.clearing = true;
                    self.cache_said = Some("Clearing…".into());
                    self.cache_size = None;
                    let started = shell::background("settings: clear cache", move || post(to, Bg::Cleared(settings::clear_cache())));
                    if !started {
                        self.clearing = false;
                        self.cache_said = Some("Failed to do that. Try again.".into());
                    }
                } else {
                    // The button itself asks: it says PRESS AGAIN for a moment.
                    self.clear_asked_at = Some(now);
                    self.cache_said = None;
                }
                self.layout_dirty = true;
            }
            // The skin editor (skinwin.rs), a window of its own.
            Act::SkinEditor => return vec![Ask::Command(Command::OpenSkinEditor)],
            // Look for a new version now (the main window does it; the row says how it went).
            Act::Update => {
                self.layout_dirty = true;
                self.invalidate();
                return vec![Ask::Command(Command::CheckForUpdates)];
            }
            Act::SortEditor => return vec![Ask::Command(Command::OpenSortEditor)],
        }
        self.invalidate();
        Vec::new()
    }

    /// Settings > About > Portable: moves Glint's files next to Glint.exe or back, right away, on a
    /// background thread (copying files may take a moment); the row says what happened.
    fn switch_portable(&mut self) -> Vec<Ask> {
        if self.portable_busy {
            return Vec::new();
        }
        let on = !settings::portable_now();
        self.portable_busy = true;
        self.portable_said = Some("Moving Glint's files…".into());
        self.layout_dirty = true;
        self.invalidate();
        let to = self.poster();
        let started = shell::background("settings: portable", move || post(to, Bg::Portable(settings::set_portable(on))));
        if !started {
            self.portable_busy = false;
            self.portable_said = Some("Failed to do that. Try again.".into());
        }
        Vec::new()
    }

    /// Takes in what background work found.
    fn take_results(&mut self, app: &mut AppState) -> Vec<Ask> {
        // Only one Settings window is ever open: results for another number are for one that was
        // closed, and go.
        let mine = self.serial;
        let results: Vec<Bg> = std::mem::take(&mut *RESULTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
            .into_iter()
            .filter(|(serial, _)| *serial == mine)
            .map(|(_, b)| b)
            .collect();
        let mut asks = Vec::new();
        for bg in results {
            match bg {
                Bg::Terminals(found) => self.terminals = Some(found),
                // (A size measured before CLEAR was pressed is out of date while clearing.)
                Bg::CacheSize(bytes) => {
                    if !self.clearing {
                        self.cache_size = Some(bytes);
                    }
                }
                Bg::Cleared(bytes) => {
                    self.clearing = false;
                    self.cache_size = Some(bytes);
                    self.cache_said = Some(if bytes == 0 {
                        "Cleared.".to_string()
                    } else {
                        format!("Cleared. {} is in use and was kept.", crate::folder::format_size(bytes))
                    });
                }
                Bg::Portable(result) => {
                    self.portable_busy = false;
                    self.portable_said = Some(match result {
                        Ok(said) => {
                            // The tags and the skins are read from the new place from now on.
                            app.files_moved();
                            app.tags_refresh();
                            said
                        }
                        Err(why) => format!("Failed to move Glint's files: {why}"),
                    });
                }
                Bg::Open(dir) => {
                    // The folder opens in Glint, and this window closes so it shows (a tab just
                    // isn't the current one any more).
                    asks.push(Ask::Command(Command::NewTabAt(dir)));
                    if !self.is_tab() {
                        asks.push(Ask::Job(Job::Close));
                    }
                }
            }
        }
        self.layout_dirty = true;
        self.invalidate();
        if frame::is_wine() {
            // Wine shows a frame painted for news from another thread only once a later one is.
            self.repaint_until = self.now() + 0.1;
        }
        asks
    }

    /// The start folder's text box: what's typed is saved as it goes (a moment later, like every
    /// choice); Enter or Esc gives the keyboard back to the window.
    fn text_event(&mut self, ev: TextEvent, app: &mut AppState) -> Vec<Ask> {
        if ev.id == SEARCH_BOX {
            self.search_event(ev.kind, &app.theme);
            return Vec::new();
        }
        if ev.id != FOLDER_BOX {
            return Vec::new();
        }
        match ev.kind {
            TextEventKind::Changed => {
                let text = self.folder_box.text();
                self.box_text = text.clone();
                self.set_value(app, "StartupFolder", clean_folder(&text))
            }
            TextEventKind::Enter | TextEventKind::Escape => {
                self.folder_box.give_focus_back();
                self.cues = true;
                self.invalidate();
                Vec::new()
            }
            TextEventKind::LostFocus => {
                self.invalidate();
                Vec::new()
            }
            // (The down arrow just moves the caret here; Windows' suggestions use it too.)
            TextEventKind::Down | TextEventKind::Tab => Vec::new(),
        }
    }

    /// The search box: what's typed shows what matches on every page at once; Enter or Down go to
    /// the first thing found; Esc empties it, or (empty) gives the keyboard back to the window.
    fn search_event(&mut self, kind: TextEventKind, theme: &Theme) {
        match kind {
            TextEventKind::Changed => {
                let text = self.search_box.text();
                if text != self.query {
                    self.query = text;
                    self.layout_dirty = true;
                    self.scroller.jump_to(0.0);
                    self.hover = None;
                }
            }
            TextEventKind::Enter | TextEventKind::Down => {
                if self.layout_dirty {
                    self.layout(theme);
                }
                let first = self.spots().into_iter().find(|s| matches!(s, Spot::Ctl(..)));
                if let Some(spot) = first {
                    self.set_focus(spot);
                }
            }
            TextEventKind::Escape if !self.query.is_empty() => self.clear_search(),
            TextEventKind::Escape => {
                self.search_box.give_focus_back();
                self.set_focus(Spot::Nav);
            }
            TextEventKind::LostFocus | TextEventKind::Tab => {}
        }
        self.invalidate();
    }

    /// What a job brought back (a drop-down's pick, a folder from the picker).
    pub fn job_done(&mut self, done: JobDone, app: &mut AppState) -> Vec<Ask> {
        match done {
            JobDone::Nothing => Vec::new(),
            JobDone::Picked(id) => {
                let Some((key, values)) = self.menu_for.take() else { return Vec::new() };
                let Some(v) = id.checked_sub(1).and_then(|n| values.get(n as usize)) else { return Vec::new() };
                let asks = self.set_value(app, key, v.json());
                if key == "Skin" {
                    // The window takes the new skin at once.
                    self.apply_theme(&app.theme);
                }
                // "A specific folder" with no folder yet: the keyboard goes to the folder box.
                if key == "Startup" && *v == pages::Val::S("folder") && app.settings.startup_folder.is_none() {
                    self.layout(&app.theme);
                    if let Some(i) = self.rows.iter().position(|p| p.row.ctl == Ctl::Folder) {
                        self.set_focus(Spot::Ctl(i, Part::Main));
                    }
                }
                asks
            }
            JobDone::Folder(path) => {
                self.box_text.clear(); // the box shows the new folder on the next frame
                self.set_value(app, "StartupFolder", clean_folder(&path))
            }
        }
    }

    // ------------------------------------------------------------ messages

    /// Handles one message of this window, with the app's state. None: Windows' default.
    pub fn handle(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM, app: &mut AppState) -> (Option<LRESULT>, Vec<Ask>) {
        let mut asks = Vec::new();
        let result = match msg {
            WM_PAINT => {
                // SAFETY: marks our own window as painted (anything invalidated while painting
                // then asks for one more frame).
                unsafe {
                    let _ = ValidateRect(Some(self.hwnd), None);
                }
                self.paint(app);
                Some(LRESULT(0))
            }
            WM_SIZE if wparam.0 == SIZE_MINIMIZED as usize => {
                self.renderer.drop_backdrops();
                Some(LRESULT(0))
            }
            // Moved or resized: remembered where it was left.
            WM_EXITSIZEMOVE => {
                let mut r = RECT::default();
                // SAFETY: plain queries on our own window.
                if !self.is_tab() && unsafe { !IsZoomed(self.hwnd).as_bool() && GetWindowRect(self.hwnd, &mut r).is_ok() } {
                    app.settings.settings_place = Some([r.left, r.top, r.right - r.left, r.bottom - r.top]);
                }
                Some(LRESULT(0))
            }
            WM_SIZE => {
                let (w, h) = (lo_word(lparam.0 as usize), hi_word(lparam.0 as usize));
                self.renderer.resize(w, h);
                if w > 0 && h > 0 {
                    self.size = self.inner_size(w, h);
                    self.layout_dirty = true;
                    self.search_at = None;
                }
                self.invalidate();
                Some(LRESULT(0))
            }
            WM_DPICHANGED => {
                self.dpi = lo_word(wparam.0).max(96);
                self.renderer.set_dpi(self.dpi);
                let mut rc = RECT::default();
                // SAFETY: our own window and a valid out-struct.
                if unsafe { GetClientRect(self.hwnd, &mut rc) }.is_ok() && rc.right > rc.left {
                    self.size = self.inner_size((rc.right - rc.left) as u32, (rc.bottom - rc.top) as u32);
                }
                self.layout_dirty = true;
                self.box_at = None;
                self.invalidate();
                // SAFETY: lparam points to the suggested window rectangle.
                let suggested = unsafe { *(lparam.0 as *const RECT) };
                asks.push(Ask::Job(Job::Place(suggested)));
                Some(LRESULT(0))
            }
            WM_MOUSEMOVE => {
                let p = self.client_point(lparam);
                self.mouse_move(p);
                Some(LRESULT(0))
            }
            WM_MOUSELEAVE => {
                self.tracking = false;
                if self.drag.is_none() && self.hover.take().is_some() {
                    self.invalidate();
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                let p = self.client_point(lparam);
                asks.extend(self.mouse_down(p));
                Some(LRESULT(0))
            }
            WM_LBUTTONUP => {
                let p = self.client_point(lparam);
                asks.extend(self.mouse_up(p, app));
                Some(LRESULT(0))
            }
            WM_RBUTTONUP => {
                let p = self.client_point(lparam);
                asks.extend(self.right_click(p, app));
                Some(LRESULT(0))
            }
            // As a tab: the mouse's Back button goes back up, then to the folder (`run_command`).
            WM_XBUTTONUP if self.is_tab() => {
                if hi_word(wparam.0) == 1 {
                    asks.push(Ask::Command(Command::Back));
                }
                Some(LRESULT(1))
            }
            WM_CAPTURECHANGED => {
                self.pressed = None;
                self.drag = None;
                self.holding.release(self.hwnd);
                self.invalidate();
                Some(LRESULT(0))
            }
            WM_MOUSEWHEEL => {
                self.wheel(hi_word(wparam.0) as u16 as i16 as f32 / 120.0);
                Some(LRESULT(0))
            }
            // (A key held down from pressing a shortcut's button isn't its new keys.)
            WM_KEYDOWN | WM_SYSKEYDOWN if self.waiting.is_some() && (lparam.0 >> 30) & 1 != 0 => Some(LRESULT(0)),
            WM_KEYDOWN | WM_SYSKEYDOWN => self.key(wparam.0 as u16, app, &mut asks).then_some(LRESULT(0)),
            // Space or Enter's character, after the key opened a drop-down (see `key`). Other
            // letters typed at the window do nothing (and don't beep), nor Alt+letter (there is
            // no menu bar).
            WM_CHAR => {
                if let Some((i, part)) = self.act_on_char.take() {
                    asks.extend(self.activate(i, part, app));
                }
                Some(LRESULT(0))
            }
            WM_SYSCHAR if wparam.0 != ' ' as usize => Some(LRESULT(0)),
            WM_ACTIVATE => {
                self.active = lo_word(wparam.0) != WA_INACTIVE;
                self.invalidate();
                if !self.active {
                    self.box_had_focus = if self.folder_box.has_focus() {
                        Some(FOLDER_BOX)
                    } else if self.search_box.has_focus() {
                        Some(SEARCH_BOX)
                    } else {
                        None
                    };
                    None
                } else {
                    // Typing goes on where it was, instead of Windows giving the keyboard to the window.
                    match self.box_had_focus.take() {
                        Some(FOLDER_BOX) if self.box_at.is_some() => {
                            self.folder_box.focus();
                            Some(LRESULT(0))
                        }
                        Some(SEARCH_BOX) if self.search_at.is_some() => {
                            self.search_box.focus();
                            Some(LRESULT(0))
                        }
                        _ => None,
                    }
                }
            }
            WM_CLOSE => {
                // Destroyed after this message, outside the guard, so the state goes with it.
                asks.push(Ask::Job(Job::Close));
                Some(LRESULT(0))
            }
            WM_TIMER if wparam.0 == RETRY_TIMER => {
                // SAFETY: stops our own one-off timer.
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), RETRY_TIMER);
                }
                self.invalidate();
                Some(LRESULT(0))
            }
            WM_TIMER if wparam.0 == kit::REPEAT_TIMER => {
                let (place, now) = (self.bar.place(self.content_rect()), self.now());
                if self.holding.fire(self.hwnd, place, &mut self.scroller, now) {
                    self.invalidate();
                }
                Some(LRESULT(0))
            }
            WM_APP_TEXT => {
                let ev = TextEvent { id: wparam.0 as u16, kind: TextEventKind::from_number(lparam.0) };
                asks.extend(self.text_event(ev, app));
                Some(LRESULT(0))
            }
            WM_COMMAND => {
                // EN_CHANGE (0x0300) from the text box, unless the text was set here.
                if hi_word(wparam.0) == 0x0300 && !textbox::setting_text() {
                    asks.extend(self.text_event(TextEvent { id: lo_word(wparam.0) as u16, kind: TextEventKind::Changed }, app));
                }
                // EN_SETFOCUS (0x0100): clicked into, so Tab goes on from there.
                if hi_word(wparam.0) == 0x0100 && lo_word(wparam.0) == FOLDER_BOX as u32 {
                    if let Some(i) = self.rows.iter().position(|p| p.row.ctl == Ctl::Folder) {
                        self.focus = Spot::Ctl(i, Part::Main);
                    }
                    self.invalidate();
                }
                if hi_word(wparam.0) == 0x0100 && lo_word(wparam.0) == SEARCH_BOX as u32 {
                    self.focus = Spot::Search;
                    if self.folder_box.has_focus() {
                        self.folder_box.give_focus_back();
                    }
                    self.invalidate();
                }
                Some(LRESULT(0))
            }
            WM_APP_TAB => {
                if self.search_box.has_focus() {
                    self.focus = Spot::Search;
                    self.search_box.give_focus_back();
                }
                self.folder_box.give_focus_back();
                self.move_focus(if wparam.0 != 0 { -1 } else { 1 }, true);
                Some(LRESULT(0))
            }
            WM_APP_BG => {
                asks.extend(self.take_results(app));
                Some(LRESULT(0))
            }
            _ => None,
        };
        (result, asks)
    }
}

impl Drop for SettingsWindow {
    fn drop(&mut self) {
        let brush = EDIT_COLORS.with(|c| c.replace((0, 0, 0))).2;
        if brush != 0 {
            // SAFETY: the brush is ours, and the text box that used it is gone with the window.
            unsafe {
                let _ = DeleteObject(HGDIOBJ(brush as *mut _));
            }
        }
    }
}

/// A shortcut's button while it waits for the new keys.
const WAITING: &str = "Press the new shortcut";
/// The button beside a changed shortcut that puts it back.
const RESET_ONE: &str = "RESET";
/// The button beside the start folder's text box.
const BROWSE: &str = "BROWSE";
/// The keys a shortcut's button is at least as wide as.
const KEYS_SPAN: &str = "Ctrl+Shift+Tab";
/// The button that puts a page's settings back, and what it says once pressed.
const RESET_PAGE: &str = "Reset this page";
const RESET_SURE: &str = "Press again to reset";
/// The (i)'s size, and that of the picture in "Reset this page".
const INFO: f32 = 14.0;
const RESET_ICON: f32 = 14.0;

/// Where the words go in the search box framed in `rect`: after the magnifier.
fn search_words(rect: Rect) -> Rect {
    Rect::new(rect.x + 31.0, rect.y + 2.0, (rect.w - 39.0).max(0.0), rect.h - 4.0)
}

/// Whether one of several to pick from can be used now.
fn pick_usable(values: &Map<String, Value>, pick: &pages::Pick) -> bool {
    pick.needs.is_none_or(|n| bool_of(values, n))
}

/// In an older Windows' group box: several to pick from as a tick each, under their row's title (left
/// out when the box says the same).
fn one_by_one(row: Row, heading: &str) -> Vec<Row> {
    let Ctl::Several(picks) = &row.ctl else { return vec![row] };
    let titled = row.title != heading;
    let mut rows: Vec<Row> = picks
        .iter()
        .map(|pick| {
            let tick = Row::new(pick.key, pick.label, None, pick.ctl());
            Row { indent: titled, needs: pick.needs.or(row.needs), ..tick }
        })
        .collect();
    if titled {
        rows.insert(0, Row { ctl: Ctl::None, ..row });
    }
    rows
}

/// Whether a row is something searched for (`query`, in small letters): its title, its note, its
/// choices, what a shortcut does, or its group's heading.
fn row_matches(row: &Row, heading: &str, query: &str) -> bool {
    let has = |text: &str| text.to_lowercase().contains(query);
    has(&row.title)
        || row.note.as_deref().is_some_and(has)
        || has(heading)
        || match &row.ctl {
            Ctl::Choice(_, choices) => choices.iter().any(|(_, label)| has(label)),
            Ctl::Text(what) => has(what),
            Ctl::Shortcut(_, keys, _) => has(keys),
            Ctl::Several(picks) => picks.iter().any(|p| has(p.label)),
            _ => false,
        }
}

/// How a row's control is shown.
fn shape_of(row: &Row, style: Style) -> Shape {
    match &row.ctl {
        Ctl::Toggle(_) | Ctl::ToggleNot(_) | Ctl::ToggleIn(..) | Ctl::ButtonToggle(..) => {
            if style.cards {
                Shape::Switch
            } else {
                Shape::Tick
            }
        }
        // (The skins stay a list: people add their own.)
        Ctl::Choice(key, choices) if style.buttons && *key != "Skin" && options::side_by_side(choices.iter().map(|(_, l)| l.as_str()), 3) => {
            if style.cards {
                Shape::Choices
            } else {
                Shape::Radios
            }
        }
        Ctl::Several(_) => Shape::Picks,
        Ctl::Folder => Shape::Folder,
        Ctl::Text(_) => Shape::Keys,
        _ => Shape::Plain,
    }
}

/// The sizes a row is laid out with: on a card, or in an older Windows' group box.
#[derive(Clone, Copy)]
struct Sizes {
    /// The space at a row's sides, over and under its words, and over and under its control.
    side: f32,
    words: f32,
    around: f32,
    /// A row's least height, a control's, and how far a row that belongs to the one above is pulled in.
    row: f32,
    ctl: f32,
    indent: f32,
}

const ON_CARD: Sizes = Sizes { side: CARD_PAD, words: CARD_PAD_Y + 4.0, around: CARD_PAD_Y, row: CARD_ROW_H, ctl: options::H, indent: CARD_INDENT };
const IN_BOX: Sizes = Sizes { side: 0.0, words: 4.0, around: 2.0, row: BOX_ROW_H, ctl: BOX_CTL_H, indent: INDENT };

/// Lays out one row at `y` (page coordinates), `w` wide from `left`: its words on the left, its
/// control on the right in the middle of the row - or, when that leaves too little room for the
/// words, under them.
#[allow(clippy::too_many_arguments)]
fn place_row(r: &mut Renderer, theme: &Theme, row: Row, shape: Shape, s: Sizes, left: f32, y: f32, w: f32, enabled: bool) -> Placed {
    let lx = left + s.side + if row.indent { s.indent } else { 0.0 };
    let right = left + w - s.side;
    let title_style = TextStyle::new(Color::hex(0)).size(TITLE_FONT);
    let note_style = TextStyle::new(Color::hex(0)).size(ksize::NOTE_FONT);
    let labels: Vec<&str> = match &row.ctl {
        Ctl::Choice(_, choices) => choices.iter().map(|(_, l)| l.as_str()).collect(),
        Ctl::Several(picks) => picks.iter().map(|p| p.label).collect(),
        _ => Vec::new(),
    };
    // Choices side by side that are wider than the row are a drop-down after all.
    let shape = if shape == Shape::Choices && options::place(r, &labels, 0.0, 0.0).0.w > right - lx { Shape::Plain } else { shape };
    let title_w = r.measure(&row.title, &title_style).ceil();

    // The controls, at the right end of a line at 0 (moved to their place below): how much of it
    // they take, and how tall they are.
    let (mut main, mut second, mut strip, mut hit) = (None, None, None, None);
    let mut spots: Vec<Rect> = Vec::new();
    let (mut ctl_w, mut ctl_h) = (0.0, s.ctl);
    let button = |r: &mut Renderer, label: &str| options::button_width(r, theme, label);
    match (&row.ctl, shape) {
        (Ctl::ButtonToggle(label, ..), _) => {
            let bw = button(r, label);
            let switch = if shape == Shape::Switch { options::SWITCH_W + CONTROL_GAP } else { 0.0 };
            main = Some(Rect::new(right - switch - bw, 0.0, bw, s.ctl));
            ctl_w = switch + bw;
            if shape == Shape::Switch {
                second = Some(Rect::new(right - options::SWITCH_W, ((s.ctl - options::SWITCH_H) / 2.0).round(), options::SWITCH_W, options::SWITCH_H));
            }
        }
        (_, Shape::Switch) => {
            (ctl_w, ctl_h) = (options::SWITCH_W, options::SWITCH_H);
            main = Some(Rect::new(right - ctl_w, 0.0, ctl_w, ctl_h));
        }
        (_, Shape::Choices) => {
            let (all, each) = options::place(r, &labels, right, 0.0);
            (ctl_w, ctl_h) = (all.w, all.h);
            (strip, spots) = (Some(all), each);
        }
        (_, Shape::Picks) => {
            // Beside the title while there's room for a few to a line; else the title is over them.
            let from = lx + title_w + CONTROL_GAP + 10.0;
            let beside = right - from >= PICKS_MIN;
            spots = options::place_picks(r, &labels, if beside { from } else { lx }, right, 0.0);
            if !beside {
                // (Under the title every line starts where the title does.)
                let mut line = (f32::NAN, 0.0);
                for p in &mut spots {
                    if p.y != line.0 {
                        line = (p.y, p.x - lx);
                    }
                    p.x -= line.1;
                }
            }
            ctl_w = if beside { right - from + 10.0 } else { right - lx };
            ctl_h = spots.last().map_or(0.0, |l| l.bottom());
        }
        (Ctl::Choice(..), Shape::Plain) => {
            ctl_w = options::dropdown_width(r, theme, labels.iter().copied(), DROPDOWN_MIN, DROPDOWN_MAX).min(right - lx);
            main = Some(Rect::new(right - ctl_w, 0.0, ctl_w, s.ctl));
        }
        (Ctl::Button(label, _), _) => {
            ctl_w = button(r, label);
            main = Some(Rect::new(right - ctl_w, 0.0, ctl_w, s.ctl));
        }
        // A shortcut's keys (the buttons as wide as most, so they line up), RESET before them.
        (Ctl::Shortcut(_, keys, changed), _) => {
            ctl_w = button(r, keys).max(button(r, KEYS_SPAN));
            main = Some(Rect::new(right - ctl_w, 0.0, ctl_w, s.ctl));
            if *changed {
                let reset = button(r, RESET_ONE);
                second = Some(Rect::new(right - ctl_w - PAIR_GAP - reset, 0.0, reset, s.ctl));
                ctl_w += PAIR_GAP + reset;
            }
        }
        (Ctl::Folder, _) => {
            let browse = button(r, BROWSE);
            main = Some(Rect::new(lx, 0.0, (right - browse - PAIR_GAP - lx).max(80.0), s.ctl));
            second = Some(Rect::new(right - browse, 0.0, browse, s.ctl));
            ctl_w = right - lx;
        }
        (Ctl::Text(keys), _) => {
            ctl_w = r.measure(keys, &title_style.semibold()).ceil();
            ctl_h = TITLE_LINE;
            hit = Some(Rect::new(right - ctl_w, 0.0, ctl_w, ctl_h));
        }
        _ => {}
    }

    // The words: beside the control, or over it.
    let text_x = if shape == Shape::Tick { lx + CHECK + CHECK_GAP } else { lx };
    let info = if row.info { 10.0 + INFO } else { 0.0 };
    let beside = right - text_x - if ctl_w > 0.0 { ctl_w + CONTROL_GAP } else { 0.0 };
    let words = !row.title.is_empty();
    let under = words && ctl_w > 0.0 && beside < WORDS_MIN.min(title_w + info);
    let text_w = if under { right - text_x } else { beside }.max(40.0);
    let title = if words { kit::wrap(r, &row.title, &title_style, (text_w - info).max(40.0)) } else { Vec::new() };
    let mut note = row.note.as_ref().map_or_else(Vec::new, |note| kit::wrap(r, note, &note_style, text_w));
    // What About says about updates changes while you look ("Looking for a new version…", then what
    // was found): room for two lines from the start, so the rows under it don't jump down under the
    // mouse.
    while row.key == "@Update" && note.len() < 2 {
        note.push(String::new());
    }
    let text_h = title.len() as f32 * TITLE_LINE + note.len() as f32 * NOTE_LINE;
    let shown_h = text_h - note.iter().filter(|l| l.is_empty()).count() as f32 * NOTE_LINE;
    let (h, text_y, ctl_y) = if under {
        let ctl_y = s.words + text_h + 6.0;
        ((ctl_y + ctl_h + s.around + 3.0).max(s.row).ceil(), s.words, ctl_y)
    } else {
        let h = (text_h + 2.0 * s.words).max(ctl_h + 2.0 * s.around).max(s.row).ceil();
        (h, ((h - shown_h) / 2.0).round(), ((h - ctl_h) / 2.0).round())
    };
    let mut placed = Placed { shape, rect: Rect::new(left, y, w, h), title, note, text_x, text_y, text_w, main, second, hit, options: spots, option_hits: Vec::new(), strip, enabled, info: None, row };
    // (Under the words, a control starts where they do.)
    let dx = if under && !matches!(shape, Shape::Switch | Shape::Picks) { lx - (right - ctl_w) } else { 0.0 };
    for c in [&mut placed.main, &mut placed.second, &mut placed.strip, &mut placed.hit].into_iter().flatten().chain(&mut placed.options) {
        *c = Rect::new(c.x + dx, c.y + y + ctl_y, c.w, c.h);
    }
    placed.option_hits = placed.options.clone();
    match shape {
        // A click anywhere on the row flips its switch.
        Shape::Switch => placed.hit = Some(placed.rect),
        // The tick, before its title: a click on either flips it.
        Shape::Tick => {
            let tick = Rect::new(lx, y + text_y + ((TITLE_LINE - CHECK) / 2.0).round(), CHECK, CHECK);
            let widest = placed.title.iter().map(|l| r.measure(l, &title_style).ceil()).fold(0.0, f32::max);
            placed.hit = Some(Rect::new(lx - 3.0, y + 1.0, CHECK + CHECK_GAP + widest + 6.0, h - 2.0));
            if placed.main.is_some() {
                placed.second = Some(tick);
            } else {
                placed.main = Some(tick);
            }
        }
        // A round button for each choice, under the title.
        Shape::Radios => {
            let top = y + s.words + text_h + 2.0;
            placed.text_y = s.words;
            let Ctl::Choice(_, choices) = &placed.row.ctl else { return placed };
            for (n, (_, label)) in choices.iter().enumerate() {
                let (x, oy) = (lx + s.indent, top + n as f32 * OPTION_H);
                let words = r.measure(label, &title_style).ceil().min((right - x - CHECK - CHECK_GAP).max(0.0));
                placed.options.push(Rect::new(x, oy + ((OPTION_H - CHECK) / 2.0).round(), CHECK, CHECK));
                placed.option_hits.push(Rect::new(x - 3.0, oy, CHECK + CHECK_GAP + words + 6.0, OPTION_H));
            }
            placed.rect.h = (top + choices.len() as f32 * OPTION_H + 4.0 - y).ceil();
        }
        _ => {}
    }
    // The (i) right after the title's last line.
    if placed.row.info {
        if let Some(last) = placed.title.last() {
            let w = r.measure(last, &title_style).ceil();
            let line_y = y + placed.text_y + (placed.title.len() - 1) as f32 * TITLE_LINE;
            placed.info = Some(Rect::new(placed.text_x + w + 10.0, line_y + ((TITLE_LINE - INFO) / 2.0).round(), INFO, INFO));
        }
    }
    placed
}

/// The skin list in two groups under greyed headings: Glint's own skins under "Default", the
/// person's skin files under "Your skins" (a heading only shows when its group has skins).
fn skin_groups(choices: &[(pages::Val, String)], items: Vec<MenuItem>) -> Vec<MenuItem> {
    let theirs = |v: &pages::Val| matches!(v, pages::Val::S(id) if id.starts_with(crate::skin::FILE_PREFIX));
    let (mine, yours): (Vec<_>, Vec<_>) = choices.iter().zip(items).partition(|((v, _), _)| !theirs(v));
    let mut out = Vec::new();
    for (title, group) in [("Default", mine), ("Your skins", yours)] {
        if group.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(MenuItem::separator());
        }
        out.push(MenuItem::new(0, title).disabled(true));
        out.extend(group.into_iter().map(|(_, item)| item));
    }
    out
}

// ---------------------------------------------------------------- icons

// The one-colour pictures beside the pages' names, and the gear on Settings' own tab (lucide.rs),
// each centred on a point.

const SIDE: f32 = 16.0;

/// The picture of page `page` (`pages::PAGES`).
fn page_icon(r: &mut Renderer, page: usize, c: Point, ink: Color) {
    let icon = match page {
        0 => lucide::POWER,
        1 => lucide::PALETTE,
        2 => lucide::LIST,
        3 => lucide::MOUSE_POINTER_CLICK,
        4 => lucide::WRENCH,
        pages::KEYS => lucide::KEYBOARD,
        _ => lucide::INFO,
    };
    lucide::draw_at(r, icon, c, SIDE, ink);
}

pub fn gear(r: &mut Renderer, c: Point, ink: Color) {
    lucide::draw_at(r, lucide::SETTINGS, c, SIDE, ink);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setting_changes_by_its_name() {
        let mut s = Settings::default();
        assert!(set_in(&mut s, "ShowHidden", Value::Bool(true)));
        assert!(s.show_hidden);
        assert!(set_in(&mut s, "ConfirmDelete", Value::String("never".into())));
        assert_eq!(s.confirm_delete, settings::ConfirmDelete::Never);
        assert!(set_in(&mut s, "StartupFolder", Value::String("D:\\Work".into())));
        assert_eq!(s.startup_folder.as_deref(), Some("D:\\Work"));
        // A value that doesn't fit changes nothing.
        assert!(!set_in(&mut s, "ConfirmDelete", Value::String("sometimes".into())));
        assert_eq!(s.confirm_delete, settings::ConfirmDelete::Never);
        // Everything else stays as it was, the remembered state too.
        let mut before = Settings { bounds: Some([1, 2, 3, 4]), column_width_map: [("size".to_string(), 99.5)].into(), sort_column: 2, ..Default::default() };
        before.tabs = vec![settings::SavedTab { path: "C:\\x".into(), sort_column: 1, sort_descending: true, view: None, pinned: false, back: Vec::new(), forward: Vec::new(), group: Default::default() }];
        let mut after = before.clone();
        assert!(set_in(&mut after, "Terminal", Value::String("cmd".into())));
        after.terminal = before.terminal;
        assert_eq!(after, before);
    }

    #[test]
    fn start_folders_are_cleaned() {
        assert_eq!(clean_folder("  \"D:\\My Work\"  "), Value::String("D:\\My Work".into()));
        assert_eq!(clean_folder("   "), Value::Null);
    }

    #[test]
    fn skins_are_grouped_under_default_and_your_skins() {
        use pages::Val::S;
        let choices = vec![(S("nvidia"), "NVIDIA".to_string()), (S("file:Pink"), "Pink".to_string()), (S("amd"), "AMD Radeon".to_string()), (S("file:Blue"), "Blue".to_string())];
        let items: Vec<MenuItem> = choices.iter().enumerate().map(|(n, (_, l))| MenuItem::new(n as u32 + 1, l).checked(n == 1)).collect();
        let out = skin_groups(&choices, items);
        let labels: Vec<&str> = out.iter().map(|m| m.label.as_str()).collect();
        assert_eq!(labels, ["Default", "NVIDIA", "AMD Radeon", "", "Your skins", "Pink", "Blue"]);
        // Headings can't be picked; each skin keeps its own number (the pick finds its choice).
        assert!(out[0].disabled && out[4].disabled);
        assert_eq!(out.iter().filter(|m| !m.label.is_empty() && !m.disabled).map(|m| m.id).collect::<Vec<_>>(), [1, 3, 2, 4]);
        assert!(out[5].checked);
        // Only Glint's own skins: no "Your skins" heading, no line.
        let only = vec![(S("nvidia"), "NVIDIA".to_string())];
        let out = skin_groups(&only, vec![MenuItem::new(1, "NVIDIA")]);
        assert_eq!(out.iter().map(|m| m.label.as_str()).collect::<Vec<_>>(), ["Default", "NVIDIA"]);
    }

    /// The row of the setting `key`, whichever page it's on.
    fn row_of(key: &str) -> Row {
        let values = values_of(&Settings::default());
        let facts = pages::plain_facts(&values);
        (0..PAGES.len())
            .flat_map(|page| pages::page(page, &facts))
            .flat_map(|i| match i {
                Item::Card(rows) => rows,
                Item::Heading(_) => Vec::new(),
            })
            .find(|r| r.key == key)
            .unwrap_or_else(|| panic!("no page has {key}"))
    }

    /// On cards: switches, and short choices side by side (or in drop-downs, as "Option style"
    /// says). In an older Windows' group boxes: ticks and round buttons.
    #[test]
    fn each_row_has_its_shape() {
        let cards = Style { cards: true, buttons: true };
        let lists = Style { buttons: false, ..cards };
        let boxes = Style { cards: false, ..cards };
        let shapes = |key: &str| [cards, lists, boxes].map(|style| shape_of(&row_of(key), style));
        assert_eq!(shapes("NewTab"), [Shape::Choices, Shape::Plain, Shape::Radios]);
        assert_eq!(shapes("Startup"), [Shape::Plain; 3], "more than three choices");
        assert_eq!(shapes("ConfirmDelete"), [Shape::Plain; 3], "a long choice");
        assert_eq!(shapes("Skin"), [Shape::Plain; 3], "the skins are always a list");
        assert_eq!(shapes("ShowHidden"), [Shape::Switch, Shape::Switch, Shape::Tick]);
        assert_eq!(shapes("CustomSort"), [Shape::Switch, Shape::Switch, Shape::Tick], "with EDIT beside it");
        assert_eq!(shapes("Columns"), [Shape::Picks; 3]);
        assert_eq!(shapes("StartupFolder"), [Shape::Folder; 3]);
    }

    /// In a group box, several to pick from are a tick each, under their title - unless the box has
    /// that title already.
    #[test]
    fn several_become_ticks_in_a_group_box() {
        let columns = one_by_one(row_of("Columns"), "Columns");
        assert_eq!(columns.len(), 7);
        assert_eq!((columns[0].title.as_str(), &columns[0].ctl, columns[0].indent), ("Date modified", &Ctl::ToggleIn("Columns", "modified"), false));
        assert_eq!((columns[6].key, columns[6].needs), ("GitColumn", Some("GitStatus")));
        let status = one_by_one(row_of("@StatusShows"), "Parts of the window");
        assert_eq!((status.len(), status[0].title.as_str(), &status[0].ctl), (8, "Status bar shows", &Ctl::None));
        assert!(status[1..].iter().all(|r| r.indent && r.needs == Some("ShowStatusBar")));
        assert_eq!(one_by_one(row_of("ShowHidden"), "Show"), [row_of("ShowHidden")]);
    }

    /// The search finds a setting by its title, its note, one of its choices or its group, in any
    /// case; a shortcut by what it does.
    #[test]
    fn the_search_finds_settings() {
        let hidden = row_of("ShowHidden");
        assert!(row_matches(&hidden, "Show", "hidden"));
        assert!(row_matches(&hidden, "Show", "show"), "its group");
        assert!(!row_matches(&hidden, "Show", "tray"));
        assert!(row_matches(&row_of("NewTab"), "Home and tabs", "this pc"), "a choice");
        assert!(row_matches(&row_of("@StatusShows"), "Parts of the window", "memory"), "one of several");
        let keys = Row::new("@Keys", "Show or hide hidden files", None, Ctl::Text("Ctrl+H"));
        assert!(row_matches(&keys, "Shortcuts", "hidden") && row_matches(&keys, "Shortcuts", "ctrl+h"));
        // The Keyboard shortcuts page's own: F2 finds Rename.
        let values = values_of(&Settings::default());
        let facts = pages::plain_facts(&values);
        let f2: Vec<Row> = pages::page(pages::KEYS, &facts)
            .into_iter()
            .flat_map(|i| match i {
                Item::Card(rows) => rows,
                Item::Heading(_) => Vec::new(),
            })
            .filter(|r| row_matches(r, "Shortcuts", "f2"))
            .collect();
        assert_eq!(f2.len(), 1);
        assert_eq!((f2[0].title.as_str(), &f2[0].ctl), ("Rename", &Ctl::Shortcut("Rename", "F2".into(), false)));
    }

    #[test]
    fn rows_need_their_switch() {
        let mut values = values_of(&Settings::default());
        let tray = row_of("TrayIcon");
        assert_eq!(tray.needs, Some("StayRunning"));
        // "Protected system files" works only while hidden files are shown.
        let system = row_of("ShowSystem");
        assert!(!usable(&values, &system, false));
        values.insert("ShowHidden".into(), Value::Bool(true));
        assert!(usable(&values, &system, false));
        // One of several that has a switch of its own.
        let Ctl::Several(columns) = row_of("Columns").ctl else { panic!() };
        let git = columns.iter().find(|p| p.key == "GitColumn").unwrap();
        values.insert("GitStatus".into(), Value::Bool(false));
        assert!(!pick_usable(&values, git) && pick_usable(&values, &columns[0]));
        values.insert("GitStatus".into(), Value::Bool(true));
        assert!(pick_usable(&values, git));
    }
}
