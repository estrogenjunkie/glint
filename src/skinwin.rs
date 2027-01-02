//! The skin editor (Settings > Appearance > "Edit skins"): a window of its own for picking a skin, and
//! for changing one in plain words while the main window shows every change at once.
//!
//! - **Skins:** every skin as a small picture of Glint. Clicking one uses it; from there it can be
//!   edited, copied, renamed, exported and deleted, and new ones made or imported.
//! - **Edit:** a picture of Glint beside the settings. A click on a part of the picture goes to that
//!   part's settings (rows.rs has them all, by part). "Simple" has only the main ones.
//! - **Live, and saved by itself.** Every change goes into the skin's text (`skin::with_value`, so the
//!   rest of the text stays as it was), the main window shows it at once (`AppState::apply_skin`), and
//!   the file is written a moment later (SAVE_TIMER) by the skin file worker. A skin that comes with
//!   Glint is never changed: the first change makes a copy, "My skin", and goes there.
//!
//! The pieces: rows.rs (the settings and their names), values.rs (what they are in a skin and what a
//! change writes), mini.rs (the small picture of Glint), picker.rs (the colour picker), layout.rs (where
//! everything goes), draw.rs, input.rs (the mouse and the keyboard), change.rs (changing skins),
//! pictures.rs (wallpapers, read small) and jobs.rs (lists, dialogs, background work).
//!
//! Its state lives in the main window's state and its messages go through the main window's guard
//! (`window::skin_message`); what runs a message loop of its own comes back to the main window as a
//! [`Job`] that runs after the message.

mod change;
mod draw;
mod glyphs;
mod input;
mod jobs;
mod layout;
mod mini;
mod picker;
mod pictures;
mod rows;
mod values;

pub(crate) use glyphs::{caption_icon, Glyph, TOP_BTN_W};
pub use jobs::{closed, run_job, take_left_imports, Ask, Job, JobDone};

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::time::Instant;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, InvalidateRect, RedrawWindow, ScreenToClient, SetBkColor, SetTextColor, ValidateRect, COLOR_WINDOW, HDC, HGDIOBJ,
    RDW_ALLCHILDREN, RDW_INVALIDATE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindow, IsIconic, KillTimer, LoadCursorW, LoadIconW, RegisterClassExW, SetTimer, SetWindowPos,
    CS_DBLCLKS, GW_OWNER, HTCAPTION, HTCLIENT, IDC_ARROW, MINMAXINFO, SIZE_MINIMIZED, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    WA_INACTIVE, WINDOW_EX_STYLE, WM_ACTIVATE, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_DPICHANGED, WM_ERASEBKGND,
    WM_EXITSIZEMOVE, WM_GETMINMAXINFO, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCALCSIZE,
    WM_NCHITTEST, WM_PAINT, WM_SIZE, WM_SYSCHAR, WM_SYSKEYDOWN, WM_TIMER, WNDCLASSEXW, WS_CAPTION, WS_CLIPCHILDREN, WS_SYSMENU, WS_THICKFRAME,
};

use crate::app::AppState;
use crate::frame::{self, hi_word, lo_word, visible_rect};
use crate::kit::ask::AskBox;
use crate::kit::textbox::{self, TextBox, TextEvent, TextEventKind, WM_APP_TEXT};
use crate::kit::{self, options, Scroller};
use crate::log;
use crate::render::Renderer;
use crate::theme::{Color, Theme};
use crate::ui::{Point, Rect};

use draw::{slider, swatch};
use jobs::WM_APP_BG;
use layout::Page;
use picker::{Pick, Picker};
use pictures::Small;
use rows::At;
use values::Shown;

pub const TITLE: &str = "Skin editor";
/// The window gets no smaller than this (DIPs).
const MIN_W: f32 = 900.0;
const MIN_H: f32 = 540.0;
/// The text box's id (500-599 and 700 up are the other windows').
const EDIT_BOX: u16 = 600;
const SAVE_TIMER: usize = 1;
const RETRY_TIMER: usize = 2;
const SAVE_DELAY_MS: u32 = 600;

thread_local! {
    /// The text box's colours (background COLORREF, text COLORREF, brush), for WM_CTLCOLOREDIT.
    static EDIT_COLORS: Cell<(u32, u32, isize)> = const { Cell::new((0, 0, 0)) };
    /// The title bar's height, and what in it is clicked (client DIPs), for WM_NCHITTEST: the rest of
    /// it moves the window.
    static DRAG_BAR: RefCell<(f32, Vec<Rect>)> = const { RefCell::new((0.0, Vec::new())) };
    /// Whether "Edit" was open last, and at which part (while Glint runs).
    static LAST: Cell<(bool, usize)> = const { Cell::new((true, 0)) };
}

/// Everything that can be clicked, or have the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hot {
    Close,
    Undo,
    Redo,
    /// "Skins" and "Edit" (true).
    View(bool),
    /// "Simple" and "Everything" (true).
    All(bool),
    Search,
    /// The × that empties the search.
    SearchClear,
    /// A part's button.
    Part(usize),
    /// A part in the picture.
    Picture(usize),
    /// "Hold to see before".
    Before,
    /// One of a row's colours.
    Colour(At, usize),
    Choice(At, usize),
    Drop(At),
    Switch(At),
    Slide(At),
    Number(At),
    Auto(At),
    Text(At),
    /// The wallpapers to pick from (0: none).
    Thumb(At, usize),
    Browse(At),
    /// The wallpaper's place: the picture to drag, and its nine squares.
    Pad(At),
    Grid(At, usize),
    /// "Make it readable" for one of a row's colours.
    Fix(At, usize),
    Pick(Pick),
    Card(usize),
    CardEdit(usize),
    CardMore(usize),
    New,
    Import,
    Folder,
    /// The scroll bar's thumb.
    Bar,
}

/// What the text box is for while it's shown.
#[derive(Clone, Debug, PartialEq)]
enum Typing {
    Search,
    Number(At),
    /// The open picker's colour.
    Code,
    Logo(At),
    /// A skin's name, and who made it (its id).
    Rename(String),
    Author(String),
}

/// What the mouse drags.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Grab {
    /// A slider, and how far right of its knob's middle it was grabbed.
    Slide(At, f32),
    /// The wallpaper's picture: where it was grabbed, its place then (0 to 100 each way), and the room
    /// it has to move each way.
    Pad { from: Point, place: (f32, f32), room: (f32, f32) },
    Pick(Pick),
}

#[derive(Clone, Debug, PartialEq)]
struct Dragging {
    grab: Grab,
    /// The skin's id and its text before the drag changed it: Esc puts it back.
    before: Option<(String, String)>,
}

impl Dragging {
    fn new(grab: Grab) -> Dragging {
        Dragging { grab, before: None }
    }

    /// The drag is about to change skin `id`, whose text is `text` now: kept, the first time.
    fn changing(&mut self, id: &str, text: &str) {
        if self.before.is_none() {
            self.before = Some((id.to_string(), text.to_string()));
        }
    }

    /// What Esc puts back: only into the skin it was taken from, if that's still the one in use.
    fn put_back(&self, in_use: &str) -> Option<(&str, &str)> {
        self.before.as_ref().filter(|(id, _)| id.eq_ignore_ascii_case(in_use)).map(|(id, t)| (id.as_str(), t.as_str()))
    }
}

/// What a card's menu can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    Copy,
    Rename,
    Author,
    Export,
    Delete,
}

/// The list that is open.
#[derive(Clone, Debug, PartialEq)]
enum MenuFor {
    Row(At),
    /// A card's menu (the skin's id).
    Card(String),
}

/// A skin that can be another's light or dark half: its id, its name, and how a `twin` line names it
/// (its name, or its id when another skin is called the same).
#[derive(Clone, Debug, PartialEq)]
struct Partner {
    id: String,
    name: String,
    written: String,
}

/// A skin's card.
#[derive(Clone, Debug)]
struct Card {
    id: String,
    name: String,
    built_in: bool,
    author: String,
    theme: Theme,
}

pub struct SkinWindow {
    hwnd: HWND,
    serial: u64,
    /// Where it opens (screen pixels).
    opens: RECT,
    renderer: Renderer,
    dpi: u32,
    /// Client size in DIPs (inside 98 / 2000's window frame, when the skin draws one).
    size: (f32, f32),
    /// The skin is 98 / 2000's: the window has their raised frame (frame.rs).
    classic: bool,
    started: Instant,
    active: bool,
    tracking: bool,
    mouse: Option<Point>,
    hover: Option<Hot>,
    pressed: Option<Hot>,
    focus: Option<Hot>,
    /// Show the keyboard's outline (after a key was used).
    cues: bool,
    /// The scroll bar's thumb being dragged: where in it it was grabbed.
    thumb: Option<f32>,
    dragging: Option<Dragging>,
    /// "Edit" shows, not "Skins"; the part whose settings show; what's searched for.
    edit: bool,
    part: usize,
    query: String,
    /// Where everything is, and what it was laid out for.
    page: Page,
    layout_dirty: bool,
    seen: (u64, u64, String, bool, bool),
    scroller: Scroller,
    bar: kit::Bar,
    holding: kit::Holding,
    /// The text box, what it's typing, the skin that is for with its text before, and where the box is.
    edit_box: TextBox,
    typing: Option<Typing>,
    typing_for: Option<(String, String)>,
    box_at: Option<Rect>,
    /// It was just given its text and isn't in its place yet.
    box_fresh: bool,
    /// Skins changed and waiting for SAVE_TIMER to save them.
    save_due: Vec<String>,
    /// Undo and redo: a skin's text before a change, with its id; newest last.
    undo: Vec<(String, String)>,
    redo: Vec<(String, String)>,
    /// The group of the last undo step: changes of one group (a drag, a box typed in) are one step.
    undo_group: Option<u64>,
    /// The group changes join now.
    edit_group: Option<u64>,
    next_group: u64,
    /// The group a key held down joins (Windows repeating it).
    key_group: Option<u64>,
    /// The group of the last press on a slider: a double-click's reset joins it, so one undo puts back
    /// what was there before the first click moved the knob.
    press_group: Option<u64>,
    /// Each changed skin's text before its first change in this window ("Hold to see before").
    firsts: Vec<(String, String)>,
    /// "Before" is shown now: the skin, and its text to go back to.
    before: Option<(String, String)>,
    /// What just happened (a copy made, a problem), and whether it's this window's own word.
    status: Option<(String, bool)>,
    status_mine: bool,
    menu_for: Option<MenuFor>,
    /// The fonts installed, and which are fonts of signs (read when a font's list first opens).
    fonts: Vec<(String, bool)>,
    partners: Vec<Partner>,
    /// The skin a file dialog was opened for (the one in use can change meanwhile).
    dialog_for: Option<String>,
    /// "Delete this skin?": the question, and the skin it's about.
    ask: AskBox,
    asking: Option<(u64, String)>,
    next_question: u64,
    /// Space or Enter on a drop-down: its list opens when that key's character arrives.
    act_on_char: Option<Hot>,
    /// Under Wine a hidden text box stays on screen until a later frame: paint until then.
    repaint_until: f64,
    flips: kit::Flips,
    picker: Option<Picker>,
    /// The skin's text, its colours and the ones it uses most, and what they were read for.
    text: String,
    colours: Vec<Shown>,
    used: Vec<Color>,
    colours_for: (u64, u64, String),
    /// The ones that are hard to read where they are.
    hard: Vec<(At, usize)>,
    /// What each slider is without the skin saying, for that text.
    standards: Vec<(&'static str, f32)>,
    /// The pictures next to the skin, and the folder they were looked for in.
    nearby: Vec<PathBuf>,
    nearby_for: Option<PathBuf>,
    /// Pictures read small: the path, the longest side, and the picture (None: being read, or it can't
    /// be).
    small: Vec<(String, u32, Option<Small>)>,
    /// The main window's size (DIPs).
    real: (f32, f32),
    /// How big the room its wallpaper lies in is (`AppState::wallpaper_room`, as it was drawn last).
    room: (f32, f32),
    /// Where the parts are in the picture, as last drawn.
    spots: Vec<(usize, Rect)>,
    cards: Vec<Card>,
    cards_for: Option<u64>,
    /// The wallpaper and the waves as the main window drew them last.
    drawn_behind: (u64, f32),
}

/// Registers the window class (once; registering again just fails harmlessly).
fn register_class() {
    // SAFETY: plain class registration with a static name and our own window procedure.
    unsafe {
        let Ok(instance) = GetModuleHandleW(None) else { return };
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            // (Double-clicks come as such: one on a slider puts it back.)
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            hIcon: LoadIconW(Some(instance.into()), PCWSTR(std::ptr::without_provenance(1))).unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("GlintSkinWindow"),
            ..Default::default()
        };
        RegisterClassExW(&class);
    }
}

/// Makes the skin editor's window (hidden: show it with [`SkinWindow::show`] once its state is kept),
/// owned by `owner`, where it was last (`bounds`, screen pixels). None if Windows can't make it.
pub fn create(owner: HWND, theme: &Theme, bounds: Option<[i32; 4]>) -> Option<SkinWindow> {
    register_class();
    let title: Vec<u16> = TITLE.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: window creation and plain queries on our own windows; all structs are valid.
    unsafe {
        let scale = GetDpiForWindow(owner).max(96) as f32 / 96.0;
        let opens = jobs::opens_at(owner, bounds, scale);
        let instance = GetModuleHandleW(None).ok()?;
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("GlintSkinWindow"),
            PCWSTR(title.as_ptr()),
            WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_CLIPCHILDREN,
            opens.left,
            opens.top,
            opens.right - opens.left,
            opens.bottom - opens.top,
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
                log::error(&format!("Failed to draw the skin editor: {e}"));
                let _ = DestroyWindow(hwnd);
                return None;
            }
        };
        frame::init(hwnd);
        let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        let edit_box = TextBox::new(hwnd, EDIT_BOX);
        let (edit, part) = LAST.with(Cell::get);
        let mut window = SkinWindow {
            hwnd,
            serial: jobs::open(),
            opens,
            renderer,
            dpi,
            size: (0.0, 0.0),
            classic: false,
            started: Instant::now(),
            active: true,
            tracking: false,
            mouse: None,
            hover: None,
            pressed: None,
            focus: None,
            cues: false,
            thumb: None,
            dragging: None,
            edit,
            part,
            query: String::new(),
            page: Page::default(),
            layout_dirty: true,
            seen: (0, 0, String::new(), false, false),
            scroller: Scroller::default(),
            bar: kit::Bar::default(),
            holding: kit::Holding::default(),
            edit_box,
            typing: None,
            typing_for: None,
            box_at: None,
            box_fresh: false,
            save_due: Vec::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            undo_group: None,
            edit_group: None,
            next_group: 1,
            key_group: None,
            press_group: None,
            firsts: Vec::new(),
            before: None,
            status: None,
            status_mine: false,
            menu_for: None,
            fonts: Vec::new(),
            partners: Vec::new(),
            dialog_for: None,
            ask: AskBox::default(),
            asking: None,
            next_question: 1,
            act_on_char: None,
            repaint_until: 0.0,
            flips: kit::Flips::default(),
            picker: None,
            text: String::new(),
            colours: Vec::new(),
            used: Vec::new(),
            colours_for: (0, 0, String::new()),
            hard: Vec::new(),
            standards: Vec::new(),
            nearby: Vec::new(),
            nearby_for: None,
            small: Vec::new(),
            real: (1100.0, 700.0),
            room: (900.0, 560.0),
            spots: Vec::new(),
            cards: Vec::new(),
            cards_for: None,
            drawn_behind: (0, 0.0),
        };
        window.apply_theme(theme);
        window.read_size();
        Some(window)
    }
}

/// The window procedure. Messages that need no state are answered here; the rest go to the state,
/// which the main window keeps, through its guard (window::skin_message).
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // The skin's own menus (skinmenu.rs).
    if let Some(r) = crate::retro::skinmenu::handle(hwnd, msg, wparam, lparam) {
        return r;
    }
    match msg {
        // SAFETY: lparam is the NCCALCSIZE_PARAMS Windows passed with this message.
        WM_NCCALCSIZE if wparam.0 != 0 => return unsafe { frame::nc_calc_size(hwnd, wparam, lparam) },
        WM_ERASEBKGND => return LRESULT(1),
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => return edit_colors(HDC(wparam.0 as *mut _)),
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
        _ => {}
    }
    // SAFETY: plain query; the owner is the main window (set when this window was made).
    let owner = unsafe { GetWindow(hwnd, GW_OWNER) }.unwrap_or_default();
    if let Some(r) = crate::window::skin_message(owner, hwnd, msg, wparam, lparam) {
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
        return LRESULT(0); // closing goes through the state (see settingswin.rs)
    }
    // SAFETY: default handling.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// WM_NCHITTEST: the edges resize, the title bar moves the window (outside what is clicked in it), the
/// rest is ours.
fn hit_test(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if let Some(edge) = frame::resize_edge(hwnd, wparam, lparam) {
        return LRESULT(edge as isize);
    }
    let mut pt = POINT { x: (lparam.0 & 0xffff) as i16 as i32, y: ((lparam.0 >> 16) & 0xffff) as i16 as i32 };
    // SAFETY: plain queries on our own window with a valid out-struct.
    let scale = unsafe {
        let _ = ScreenToClient(hwnd, &mut pt);
        GetDpiForWindow(hwnd).max(96) as f32 / 96.0
    };
    let p = Point::new(pt.x as f32 / scale, pt.y as f32 / scale);
    let moves = DRAG_BAR.with(|d| {
        let d = d.borrow();
        (0.0..d.0).contains(&p.y) && !d.1.iter().any(|r| r.contains(p))
    });
    LRESULT(if moves { HTCAPTION } else { HTCLIENT } as isize)
}

/// WM_CTLCOLOREDIT: the text box in the skin's colours.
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

/// What the page's controls lie on, for the text box's own colour (Windows' boxes can't be see-through).
fn ground(theme: &Theme) -> Color {
    if options::plain(theme) {
        let over = theme.panel_paint.base();
        theme.window.mix(over.with_alpha(1.0), over.a)
    } else {
        theme.window
    }
}

impl SkinWindow {
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// The job that shows it, where it was last.
    pub fn show(&self) -> Job {
        Job::Show(self.opens)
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
        if self.classic && !frame::zoomed(self.hwnd) {
            4.0
        } else {
            0.0
        }
    }

    /// The window's size now (DIPs), less the frame.
    fn read_size(&mut self) {
        let mut rc = RECT::default();
        // SAFETY: our own window and a valid out-struct.
        if unsafe { GetClientRect(self.hwnd, &mut rc) }.is_err() || rc.right <= rc.left || rc.bottom <= rc.top {
            return;
        }
        let (s, b) = (self.scale(), self.border());
        self.size = (((rc.right - rc.left) as f32 / s - 2.0 * b).max(0.0), ((rc.bottom - rc.top) as f32 / s - 2.0 * b).max(0.0));
        self.lay_out_again();
    }

    fn lay_out_again(&mut self) {
        self.layout_dirty = true;
        self.invalidate();
    }

    pub fn invalidate(&self) {
        // SAFETY: plain invalidate of our own window.
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    /// The skin changed (or the window was just made): its colours and font here too.
    pub fn apply_theme(&mut self, theme: &Theme) {
        let theme = &options::readable(theme, ground(theme));
        self.renderer.set_font(&theme.font, 1.0);
        self.renderer.set_title_font(&theme.title_font);
        self.bar = kit::Bar::of(theme);
        self.layout_dirty = true;
        self.box_at = None;
        if self.classic != theme.era.classic() {
            self.classic = theme.era.classic();
            self.read_size();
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
            frame::apply_theme(self.hwnd, theme);
            let _ = RedrawWindow(Some(self.hwnd), None, None, RDW_INVALIDATE | RDW_ALLCHILDREN);
        }
    }

    /// The main window drew the wallpaper picture `picture` (0: none) and the waves `drift` seconds in:
    /// this one draws them too when they moved on (an animated picture's next frame). Whether it's shown.
    pub fn behind_changed(&mut self, picture: u64, drift: f32) -> bool {
        if self.drawn_behind != (picture, drift) {
            self.drawn_behind = (picture, drift);
            self.invalidate();
        }
        true
    }

    /// Opened again ("Edit skins" while it's open).
    pub fn reopen(&mut self) -> Vec<Ask> {
        self.invalidate();
        vec![Ask::Job(Job::Activate)]
    }

    /// The main window heard news about skins (a file changed, one was saved): show it. A problem
    /// always, "Saved…" unless it would hide what this window just said (a copy was made).
    pub fn skins_news(&mut self, app: &mut AppState) {
        match app.skins.take_said() {
            Some(Err(e)) => self.say(e, true),
            Some(Ok(s)) if !self.status_mine || self.status.is_none() => self.status = Some((s, false)),
            _ => {}
        }
        self.invalidate();
    }

    /// A line at the bottom about what this window just did (`problem`: in the accent).
    fn say(&mut self, text: impl Into<String>, problem: bool) {
        self.status = Some((text.into(), problem));
        self.status_mine = true;
        self.invalidate();
    }

    /// Moved or resized: remembered for next time (the part you can see).
    fn remember_place(&self, app: &mut AppState) {
        // SAFETY: a plain query on our own window.
        if unsafe { IsIconic(self.hwnd).as_bool() } || frame::zoomed(self.hwnd) {
            return;
        }
        let r = visible_rect(self.hwnd);
        if r.right > r.left && r.bottom > r.top {
            app.settings.skins_bounds = Some([r.left, r.top, r.right - r.left, r.bottom - r.top]);
        }
    }

    /// A point in a mouse message, in DIPs inside the frame.
    fn point(&self, x: i32, y: i32) -> Point {
        let (s, b) = (self.scale(), self.border());
        Point::new(x as f32 / s - b, y as f32 / s - b)
    }

    /// Handles one message of this window, with the app's state. None: Windows' default.
    pub fn handle(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM, app: &mut AppState) -> (Option<LRESULT>, Vec<Ask>) {
        let mut asks = Vec::new();
        let (lx, ly) = ((lparam.0 & 0xffff) as i16 as i32, ((lparam.0 >> 16) & 0xffff) as i16 as i32);
        let done = Some(LRESULT(0));
        let result = match msg {
            WM_PAINT => {
                // SAFETY: marks our own window as painted.
                unsafe {
                    let _ = ValidateRect(Some(self.hwnd), None);
                }
                self.paint(app);
                done
            }
            WM_SIZE if wparam.0 == SIZE_MINIMIZED as usize => done,
            WM_SIZE => {
                self.renderer.resize(lo_word(lparam.0 as usize), hi_word(lparam.0 as usize));
                self.box_at = None;
                self.read_size();
                done
            }
            WM_EXITSIZEMOVE => {
                self.remember_place(app);
                done
            }
            WM_DPICHANGED => {
                self.dpi = lo_word(wparam.0).max(96);
                self.renderer.set_dpi(self.dpi);
                self.box_at = None;
                self.read_size();
                // SAFETY: lparam points to the suggested window rectangle.
                let suggested = unsafe { *(lparam.0 as *const RECT) };
                asks.push(Ask::Job(Job::Place(suggested)));
                done
            }
            WM_MOUSEMOVE => {
                asks.extend(self.mouse_move(self.point(lx, ly), app));
                done
            }
            WM_MOUSELEAVE => {
                self.tracking = false;
                if self.mouse.take().is_some() | self.hover.take().is_some() {
                    self.invalidate();
                }
                done
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                asks.extend(self.mouse_down(self.point(lx, ly), msg == WM_LBUTTONDBLCLK, app));
                done
            }
            WM_LBUTTONUP => {
                asks.extend(self.mouse_up(self.point(lx, ly), app));
                done
            }
            WM_CAPTURECHANGED => {
                self.pressed = None;
                self.thumb = None;
                self.end_dragging();
                self.holding.release(self.hwnd);
                asks.extend(self.end_before(app));
                self.invalidate();
                done
            }
            WM_MOUSEWHEEL => {
                // The wheel's point is on the screen.
                let mut pt = POINT { x: lx, y: ly };
                // SAFETY: converts in place for our own window.
                unsafe {
                    let _ = ScreenToClient(self.hwnd, &mut pt);
                }
                self.wheel(self.point(pt.x, pt.y), hi_word(wparam.0) as u16 as i16 as f32 / 120.0);
                done
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => self.key(wparam.0 as u16, lparam.0 & 0x4000_0000 != 0, app, &mut asks).then_some(LRESULT(0)),
            WM_KEYUP => {
                if self.pressed.is_none() {
                    asks.extend(self.end_before(app));
                }
                done
            }
            WM_CHAR => {
                if let Some(spot) = self.act_on_char.take() {
                    asks.extend(self.activate(spot, app));
                }
                done
            }
            WM_SYSCHAR if wparam.0 != ' ' as usize => done,
            WM_ACTIVATE => {
                self.active = lo_word(wparam.0) != WA_INACTIVE;
                if self.active {
                    // (A picture may have been put next to the skin.)
                    self.nearby_for = None;
                } else {
                    asks.extend(self.end_before(app));
                }
                self.invalidate();
                None
            }
            WM_CLOSE => {
                asks.push(Ask::Job(Job::Close));
                done
            }
            WM_TIMER if wparam.0 == SAVE_TIMER => {
                self.save_due(app);
                self.invalidate();
                done
            }
            WM_TIMER if wparam.0 == RETRY_TIMER => {
                // SAFETY: stops our own one-off timer.
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), RETRY_TIMER);
                }
                self.invalidate();
                done
            }
            WM_TIMER if wparam.0 == kit::REPEAT_TIMER => {
                let (now, place) = (self.now(), self.bar.place(self.page.view));
                if self.holding.fire(self.hwnd, place, &mut self.scroller, now) {
                    self.invalidate();
                }
                done
            }
            WM_APP_TEXT => {
                let ev = TextEvent { id: wparam.0 as u16, kind: TextEventKind::from_number(lparam.0) };
                asks.extend(self.text_event(ev, app));
                done
            }
            WM_COMMAND => {
                let (id, code) = (lo_word(wparam.0) as u16, hi_word(wparam.0));
                // EN_CHANGE (0x0300): typed (not set by us).
                if code == 0x0300 && id == EDIT_BOX && !textbox::setting_text() {
                    asks.extend(self.text_event(TextEvent { id, kind: TextEventKind::Changed }, app));
                }
                done
            }
            WM_APP_BG => {
                asks.extend(self.take_results(app));
                done
            }
            _ => None,
        };
        (result, asks)
    }

    /// Everything not saved yet goes to the file worker now (the window is closing).
    pub fn save_now(&mut self, app: &mut AppState) {
        self.end_before(app);
        self.save_due(app);
        LAST.with(|l| l.set((self.edit, self.part)));
        DRAG_BAR.with(|d| *d.borrow_mut() = (0.0, Vec::new()));
    }

    /// Saves the skins that were changed (not while "before" shows: that isn't what they are).
    fn save_due(&mut self, app: &mut AppState) {
        if self.before.is_some() {
            return;
        }
        for id in std::mem::take(&mut self.save_due) {
            app.skins.save(&id);
        }
        // SAFETY: stops our own timer (fine if it isn't running).
        unsafe {
            let _ = KillTimer(Some(self.hwnd), SAVE_TIMER);
        }
    }

    /// Saves `id` a moment after the last change (SAVE_TIMER), so a drag is one write.
    fn save_soon(&mut self, id: &str) {
        if !self.save_due.iter().any(|d| d == id) {
            self.save_due.push(id.to_string());
        }
        // SAFETY: a (re)started timer on our own window.
        unsafe {
            SetTimer(Some(self.hwnd), SAVE_TIMER, SAVE_DELAY_MS, None);
        }
    }
}

impl Drop for SkinWindow {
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

#[cfg(test)]
mod tests;
