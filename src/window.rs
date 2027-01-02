//! The main window: creates it, owns the parts (title bar, toolbar, sidebar, file list, status bar),
//! routes Windows' messages to them and carries out what they ask for (see ui.rs for the contract).
//!
//! Safety model. The window's state (`Window`) lives in a Box whose pointer is kept in the window's
//! GWLP_USERDATA. Windows calls `wndproc` for every message, sometimes from *inside* another call we
//! made (SetFocus, SetWindowPos, a popup menu's own message loop...). To never have two `&mut Window`
//! alive at once, a thread-local BUSY flag is set while a message is being handled; a message that
//! arrives while BUSY gets Windows' default handling. Things that run their own message loop (popup
//! menus) or resize the window are queued as `Deferred` and run after the handler has returned.
//!
//! The file list's right-click menus (`Effect::FilesMenu`) can carry Windows' own items, which the
//! shell thread builds (shellmenu.rs). Such a menu waits for them in `pending_menu` - at most
//! MENU_WAIT_MS, then it opens without them - and opens when WM_APP_SHELL_MENU says they're ready.
//!
//! The Settings window (settingswin.rs) is a window of its own, but its state lives here and its
//! messages come through `settings_message`, under the same BUSY guard, so it can change the app's
//! settings directly and they are saved like any other change.

use crate::frame::{hi_word, lo_word};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::{FILETIME, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, CreateSolidBrush, DeleteObject, InvalidateRect, RedrawWindow, ScreenToClient, SetBkColor, SetTextColor, ValidateRect,
    COLOR_WINDOW, HDC, HGDIOBJ, RDW_ALLCHILDREN, RDW_INVALIDATE,
};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromRect, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, GetKeyboardLayout, VkKeyScanExW, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT,
    VK_BACK, VK_ESCAPE, VK_OEM_5, VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetCursorPos,
    GetWindowLongPtrW, IsChild, IsWindow, IsWindowVisible, IsZoomed, KillTimer, LoadCursorW, LoadIconW, PostQuitMessage,
    RegisterClassExW, SetCursor, SetWindowLongPtrW, SC_KEYMENU, WM_SYSCHAR, WM_SYSCOMMAND,
    SetTimer, SetWindowPos, ShowWindow, SystemParametersInfoW, CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT,
    GWLP_USERDATA, HTCAPTION, HTCLIENT, HTCLOSE, HTMAXBUTTON, HTMINBUTTON, IDC_ARROW, IDC_HAND, IDC_IBEAM, IDC_SIZEWE,
    MINMAXINFO, SHOW_WINDOW_CMD, SIZE_MINIMIZED, SPI_GETWORKAREA, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOW,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WA_INACTIVE,
    WINDOW_EX_STYLE, WM_ACTIVATE, WM_APP, WM_CAPTURECHANGED, WM_CHAR, WM_COMMAND, WM_CTLCOLOREDIT, WM_DESTROY,
    WM_DEVICECHANGE, WM_DPICHANGED, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONDBLCLK, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_NCCALCSIZE, WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_NCLBUTTONUP, WM_NCMOUSELEAVE,
    WM_NCMOUSEMOVE, WM_PAINT, WM_RBUTTONDBLCLK, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WM_SIZE, WM_SYSKEYDOWN, WM_TIMER,
    WM_XBUTTONUP, WNDCLASSEXW, WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW,
};
// Remembering the window (settings.rs) and submenus.
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsIconic, SIZE_MAXIMIZED, WM_ACTIVATEAPP, WM_DISPLAYCHANGE, WM_ENDSESSION, WM_MOVE, WM_SETTINGCHANGE, WM_TIMECHANGE};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowPlacement, SetWindowPlacement, DBT_DEVICEQUERYREMOVE, WINDOWPLACEMENT, WINDOWPLACEMENT_FLAGS};

use windows::Win32::System::DataExchange::{AddClipboardFormatListener, RemoveClipboardFormatListener};
use windows::Win32::UI::WindowsAndMessaging::WM_CLIPBOARDUPDATE;

use crate::app::{AppState, WM_APP_LOADED};
use crate::kit::ask::{Answer, AskBox};
use crate::frame;
use crate::keymap::{Action, Chord, KeyMap};
use crate::list::{ListView, BAR_REPEAT_TIMER, SLOW_CLICK_TIMER, TIP_TIMER};
use crate::log;
use crate::render::{FrameResult, Renderer, TextStyle};
use crate::settings::{self, Backspace, Settings, ThemeMode, ViewMode};
use crate::sidebar::Sidebar;
use crate::status::StatusBar;
// Right-click menus with Windows' own items (shellmenu.rs, popup.rs, menu.rs).
use crate::menu;
use crate::menu::popup::{self, Pick};
use crate::shell::{self, WM_APP_NOTE};
use crate::menu::shellmenu::{self, Built, WM_APP_SHELL_MENU};
use crate::ui::{FilesMenu, ShellRequest, ShellTarget, MORE_OPTIONS};
use windows::Win32::UI::WindowsAndMessaging::WM_CONTEXTMENU;
use crate::kit::textbox::{self, TextEvent, TextEventKind, WM_APP_TEXT, WM_APP_WANTS_KEY};
// How Glint runs (life.rs): background mode, requests from other glint.exe's, Ctrl+N and Ctrl+Q.
use crate::life::{self, Request, WM_APP_LIFE};
use windows::Win32::UI::WindowsAndMessaging::{SC_CLOSE, SW_HIDE, WM_CLOSE};
use crate::theme::size;
use crate::titlebar::TitleBar;
use crate::list::filebuttons::{self, FileButtons};
use crate::toolbar::{self, Toolbar};
use crate::ui::{Command, Component, Ctx, CursorKind, Effect, Hit, Menu, Mods, MouseButton, MouseEvent, Point, Rect};
// Drag and drop (dragdrop.rs, and the window's side in window/drag.rs).
use crate::fileops::dragdrop::{self, WM_APP_DRAG, WM_APP_DROP_DONE};
use crate::ui::DragOut;

mod drag;
pub mod sorting;
// The Settings window (Ctrl+,).
use crate::settingswin::{self, SettingsWindow};
use crate::skin::WM_APP_SKINS;
use crate::skinwin::{self, SkinWindow};
// Updates (update.rs) and their prompt (updatewin.rs).
use crate::update::{self, Release, WM_APP_UPDATE};
use crate::update::updatewin;
// The details panel (Alt+P) and the Space preview, on the right of the list (rightpane.rs), and the
// thumbnails they show (thumbs.rs).
use crate::rightpane::Side;
use crate::preview::thumbs;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_SPACE;

/// Asks the window to close itself once the first folder is on screen (for start-up timing runs).
const WM_APP_BENCH_DONE: u32 = WM_APP + 3;
/// The timer that stops waiting for Windows' items for a right-click menu (see `pending_menu`).
const SHELL_MENU_TIMER: usize = 20;
/// How long a right-click menu waits for Windows' items before it opens without them. Usually
/// they take a few milliseconds; the first time (apps' menu code loading) or on a slow network
/// folder they can take longer.
const MENU_WAIT_MS: u32 = 1000;
/// The same for Windows' whole menu, which was asked for on purpose (Shift+right-click).
const WHOLE_MENU_WAIT_MS: u32 = 4000;
/// The timer that takes a status-bar note away again ("Path copied").
const NOTE_TIMER: usize = 1;
/// The timer that switches the list to "Loading…" when a folder is slow to arrive (app::LOADING_DELAY).
const LOADING_TIMER: usize = 2;
/// The timer that tries drawing again after the graphics card refused several frames in a row.
const RETRY_TIMER: usize = 3;
/// Frames that may fail in a row before retries slow down to one every RETRY_MS (a driver being
/// reset can take a few seconds; trying every frame meanwhile would only burn CPU).
const FAST_RETRIES: u32 = 3;
const RETRY_MS: u32 = 500;
/// Split view: the strip with each half's folder name (DIPs).
const SPLIT_STRIP_H: f32 = 24.0;
/// The sidebar's edge can be grabbed over at least this many DIPs, however thin the gap is.
const EDGE_GRAB: f32 = 5.0;
/// The timer that saves the settings a moment after something worth remembering changed (a tab,
/// a choice, the window's place), so a burst of changes is one write.
const SAVE_TIMER: usize = 4;
/// The timer that looks again for workspaces another window saved: a menu was open the last time.
const WORKSPACES_TIMER: usize = 7;
const WORKSPACES_AGAIN_MS: u32 = 300;
/// The timer that paints the next frame of a wallpaper that is an animated GIF (wallgif.rs).
const WALL_TIMER: usize = 5;
/// The timer that sorts and groups the lists again just after midnight ("Today" moves on).
const DAY_TIMER: usize = 6;
const SAVE_DELAY_MS: u32 = 1500;
/// When the window closes (or Windows shuts down), the settings are written before Glint ends -
/// waiting at most this long for a slow disk.
const EXIT_SAVE_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// Called by the panic hook (log.rs) just before it shows its message: from then on the window
/// gets only Windows' default handling, since a panic may have left its state half changed. The
/// panic may be a background job's, on another thread, so this is for every thread (`busy`).
pub fn freeze_for_crash() {
    FROZEN.store(true, Ordering::SeqCst);
}

/// Glint crashed (`freeze_for_crash`).
static FROZEN: AtomicBool = AtomicBool::new(false);

/// Whether the window's state must be left alone: a message is being handled (BUSY), or Glint
/// crashed.
fn busy() -> bool {
    BUSY.with(|b| b.get()) || FROZEN.load(Ordering::SeqCst)
}

thread_local! {
    /// A message is being handled right now (see the module comment).
    static BUSY: Cell<bool> = const { Cell::new(false) };
    /// Something is animating: the message loop (main.rs) keeps painting frames.
    static ANIMATING: Cell<bool> = const { Cell::new(false) };
    /// Text-box colours (background COLORREF, text COLORREF, brush), for WM_CTLCOLOREDIT.
    static EDIT_COLORS: Cell<(u32, u32, isize)> = const { Cell::new((0, 0, 0)) };
    /// Close requests and door requests that came while busy, posted again afterwards (wndproc).
    static MISSED: std::cell::RefCell<Vec<(u32, usize, isize)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Whether the message loop should keep painting frames.
pub fn animating() -> bool {
    ANIMATING.with(|a| a.get())
}

/// The window's parts, for routing the mouse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Title,
    Toolbar,
    Sidebar,
    /// The row of file buttons over the list, when it's on (filebuttons.rs).
    Files,
    List,
    /// Split view's other half (`list2`).
    List2,
    Status,
    /// The details panel or the Space preview, right of the list (rightpane.rs).
    Side,
}

/// Work that must happen outside message handling.
enum Deferred {
    Menu(Part, Menu),
    /// A right-click menu for files, with Windows' items when they came (popup.rs).
    FilesMenu(Part, FilesMenu, Option<Built>),
    Show(SHOW_WINDOW_CMD),
    Place(RECT),
    /// Work out the frame again (WM_NCCALCSIZE), place and size unchanged.
    Reframe,
    Close,
    /// Drag items out of the file list: Windows' drag loop (window/drag.rs).
    DragOut(DragOut),
    /// Background mode: hide, then the tray icon and giving memory back (life.rs).
    Hide,
    /// Show the window if it's hidden (or restore it if minimised) and bring it to the front.
    Front,
    /// Make the Settings window (or bring it to the front), at this page.
    OpenSettings(Option<usize>),
    /// Settings at this page, with the keyboard on the row with this title.
    OpenSetting(usize, String),
    /// Something the Settings window asked for that runs its own message loop or moves it
    /// (settingswin::run_job).
    Settings(settingswin::Job),
    /// Make the skin editor (or bring it to the front).
    OpenSkins,
    /// Something the skin editor asked for that runs its own message loop (skinwin::run_job).
    Skins(skinwin::Job),
    /// Make the sort order's editor (or bring it to the front); window/sorting.rs.
    OpenSort,
    /// Something the sort order's editor asked for (sortwin::run_job).
    Sort(crate::sortwin::Job),
}

pub struct Window {
    hwnd: HWND,
    app: AppState,
    renderer: Renderer,
    titlebar: TitleBar,
    toolbar: Toolbar,
    files: FileButtons,
    sidebar: Sidebar,
    list: ListView,
    /// Split view's other half (see `follow_split`).
    list2: ListView,
    /// Split view: the half Glint works in is the left one.
    split_left: bool,
    /// The tabs the two halves showed at the last check: (the active tab, the other half's).
    split_shown: (u64, Option<u64>),
    /// Split view's strips with each half's folder name, over `list` and over `list2`.
    split_strips: [Rect; 2],
    /// The line between the halves (wider than it looks, to grab), and the room both halves share.
    split_divider: Rect,
    split_area: Rect,
    /// The line between the halves is being dragged.
    split_drag: bool,
    /// The gap right of the sidebar, dragged to make it wider or narrower (empty while it's hidden);
    /// `sidebar_drag`: being dragged (where the mouse went down, the sidebar's width then).
    sidebar_edge: Rect,
    sidebar_drag: Option<(f32, f32)>,
    /// The mouse is over it: a line shows it can be dragged.
    edge_hover: bool,
    status: StatusBar,
    /// Shows `app.question` ("Delete permanently?"); while one is open it gets all input.
    ask: AskBox,
    /// Shows `app.form` (a set's name, how to rename many); while one is open it gets the mouse.
    form: crate::kit::form::FormBox,
    /// The copy queue's list, bottom right (copyqueue.rs).
    queue: crate::fileops::copyqueue::QueueBox,
    /// The command box (Ctrl+U, commandbox.rs); while it's open it gets the mouse and the keys.
    palette: crate::menu::commandbox::CommandBox,
    /// The ring of formats a middle-click on a picture opens (convertring.rs).
    ring: crate::convertring::ConvertRing,
    /// The button whose press the ring took: its coming up is nobody's click.
    ring_took: Option<MouseButton>,
    dpi: u32,
    /// Client size in DIPs.
    size: (f32, f32),
    hover: Option<Part>,
    capture: Option<Part>,
    last_mouse: Point,
    tracking: bool,
    tracking_nc: bool,
    active: bool,
    started: Instant,
    first_frame: bool,
    bench: bool,
    /// GLINT_FRAME_LOG=1: write every frame's drawing time to the log (for measuring).
    frame_log: bool,
    /// The processor time used up to the last frame logged (`processor_time`).
    cpu_at_frame: Option<f64>,
    /// Frames in a row that couldn't be drawn (no render target, device lost).
    failed_frames: u32,
    /// A right-click menu waiting for Windows' items (see the module comment).
    pending_menu: Option<PendingMenu>,
    /// The text box that had the keyboard when the window was switched away from; it gets it back
    /// when the window is active again.
    focus_on_return: Option<HWND>,
    deferred: Vec<Deferred>,
    /// Where the window sits when it's neither maximised nor minimised, in screen pixels - what
    /// settings.json remembers, and where it comes back to from maximised.
    normal_rect: RECT,
    /// The DPI `normal_rect` was taken at (a maximised window's scale can change since).
    normal_dpi: u32,
    /// Maximised (or minimised from maximised, so it comes back maximised), from WM_SIZE.
    maximized: bool,
    /// Whether settings are written this run (not for --bench, nor when the file couldn't be read).
    saving: bool,
    /// What was last written (or read at start); a save happens only when this differs.
    last_saved: Settings,
    /// SAVE_TIMER is running.
    save_pending: bool,
    /// When the settings were last compared with what was saved (see `note_changes`).
    compared_at: Option<std::time::Instant>,
    /// Something dragged over the window, or out of it (window/drag.rs).
    drag: drag::DragState,
    /// The main window (life.rs): closing it hides Glint in the background (when "Keep Glint running
    /// in the background" is on), and folders from other programs come to it. An extra window
    /// (Ctrl+N) just closes, and leaves the tabs and place in settings.json to the main one.
    main: bool,
    /// It has been on screen (a Glint started with Windows waits hidden until it's wanted).
    ever_shown: bool,
    /// Started hidden (with Windows): the status bar's start-up time would mean nothing.
    started_hidden: bool,
    /// Quitting for real (Ctrl+Q, the tray icon's Quit, `--quit`): no hiding in the background.
    quitting: bool,
    /// The Settings window, while it's open (settingswin.rs).
    settings_win: Option<SettingsWindow>,
    /// Where Settings goes as a tab: all the room right of the sidebar (see `sync_settings_tab`).
    settings_area: Rect,
    /// Where the skin's wallpaper goes (None: just behind the list; `layout`), for Settings' tab too.
    picture_area: Option<Rect>,
    /// The skin editor, while it's open (skinwin.rs).
    skin_win: Option<SkinWindow>,
    /// The custom sort order's editor, while it's open (sortwin.rs, window/sorting.rs).
    sort_win: Option<crate::sortwin::SortWindow>,
    /// The skin the window last followed (`AppState::theme_generation`; see `sync_theme`).
    theme_generation: u64,
    /// When to look for a new version (update.rs; the main window only).
    updates: update::Schedule,
    /// The new version the update prompt shows (updatewin.rs), for its answer.
    prompted: Option<Release>,
    /// The install under way is "Update automatically"'s (no update window; Glint keeps running).
    quiet_install: bool,
    /// The details panel or the Space preview on the right of the list (rightpane.rs).
    side: Side,
}

/// A right-click menu waiting for Windows' items: shellmenu.rs builds them as `session`.
struct PendingMenu {
    part: Part,
    menu: FilesMenu,
    session: u64,
}

/// Options from the command line.
pub struct Options {
    pub bench: bool,
    /// When main() began (for the start-up timing).
    pub started: Instant,
    /// The main window (see `Window::main`); false for an extra window and for --bench.
    pub main: bool,
    /// Start hidden in the background (`--background`, Start with Windows).
    pub hidden: bool,
}

/// Creates the main window (hidden behind a cloak until its first frame) and shows it.
pub fn create(app: AppState, options: Options) -> Result<HWND> {
    let started = options.started;
    // SAFETY: standard window-class registration and creation. The Window box is leaked into
    // GWLP_USERDATA here and reclaimed in WM_NCDESTROY.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS | CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            hIcon: LoadIconW(Some(instance.into()), PCWSTR(std::ptr::without_provenance(1)) /* MAKEINTRESOURCE(1): the icon in res/glint.rc */).unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("GlintWindow"),
            ..Default::default()
        };
        RegisterClassExW(&class);

        // Where it was last time, if that screen is still there; otherwise sized for the screen it
        // opens on: 1180 x 760 DIPs, centred in the work area. An extra window (Ctrl+N) isn't put
        // on top of the main one: Windows places it (cascaded), at the usual size.
        let saved = if options.main { saved_rect(app.settings.bounds, app.settings.bounds_dpi) } else { None };
        let (x, y, w, h) = match saved {
            Some(r) => (r.left, r.top, r.right - r.left, r.bottom - r.top),
            None => {
                let dpi = GetDpiForSystem().max(96);
                let scale = dpi as f32 / 96.0;
                let mut work = RECT::default();
                let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut work as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
                let (ww, wh) = (work.right - work.left, work.bottom - work.top);
                let w = ((1180.0 * scale) as i32).min(ww - 40).max(320);
                let h = ((760.0 * scale) as i32).min(wh - 40).max(240);
                let (x, y) = if ww > 0 && options.main { (work.left + (ww - w) / 2, work.top + (wh - h) / 2) } else { (CW_USEDEFAULT, CW_USEDEFAULT) };
                (x, y, w, h)
            }
        };
        let maximized = app.settings.maximized && options.main;

        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("GlintWindow"),
            w!("Glint"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            x,
            y,
            w,
            h,
            None,
            None,
            Some(instance.into()),
            None,
        )?;

        let dpi = GetDpiForWindow(hwnd).max(96);
        let renderer = Renderer::new(hwnd, dpi)?;
        textbox::set_font_family(&renderer.box_font_family());
        let mut list = ListView::new();
        list.set_column_widths(&app.settings.column_width_map);
        let mut list2 = ListView::new();
        list2.set_column_widths(&app.settings.column_width_map);
        let mut normal_rect = RECT::default();
        let _ = GetWindowRect(hwnd, &mut normal_rect);
        let saving = !options.bench && settings::saving_allowed();
        let mut window = Box::new(Window {
            hwnd,
            app,
            renderer,
            titlebar: TitleBar::new(),
            toolbar: Toolbar::new(hwnd),
            files: FileButtons::new(hwnd),
            sidebar: Sidebar::new(),
            list,
            list2,
            split_left: true,
            split_shown: (0, None),
            split_strips: [Rect::default(); 2],
            split_divider: Rect::default(),
            split_area: Rect::default(),
            split_drag: false,
            sidebar_edge: Rect::default(),
            sidebar_drag: None,
            edge_hover: false,
            status: StatusBar::default(),
            ask: AskBox::default(),
            form: Default::default(),
            queue: Default::default(),
            palette: Default::default(),
            ring: Default::default(),
            ring_took: None,
            dpi,
            size: (0.0, 0.0),
            hover: None,
            capture: None,
            last_mouse: Point::default(),
            tracking: false,
            tracking_nc: false,
            active: true,
            started,
            first_frame: true,
            bench: options.bench,
            frame_log: std::env::var_os("GLINT_FRAME_LOG").is_some(),
            cpu_at_frame: None,
            failed_frames: 0,
            pending_menu: None,
            focus_on_return: None,
            deferred: Vec::new(),
            normal_rect,
            normal_dpi: dpi,
            maximized,
            saving,
            last_saved: Settings::default(),
            save_pending: false,
            compared_at: None,
            drag: drag::DragState::default(),
            main: options.main,
            ever_shown: false,
            started_hidden: options.hidden,
            quitting: false,
            settings_win: None,
            settings_area: Rect::default(),
            picture_area: None,
            skin_win: None,
            sort_win: None,
            theme_generation: 0,
            updates: update::Schedule::default(),
            prompted: None,
            quiet_install: false,
            side: Side::new(),
        });
        if options.main && !options.bench {
            // About 30 seconds from now (or once the window is first shown), then every 12 hours, with a
            // peek every 10 minutes in between.
            window.updates.start(hwnd, !options.hidden);
        }
        window.app.attach_window(hwnd);
        thumbs::set_window(hwnd);
        window.apply_theme();
        // What's on disk now; a save happens once something differs - or right away (in the
        // background) when the file had to be repaired.
        window.last_saved = window.snapshot();
        if window.saving && settings::needs_rewrite() {
            settings::save_in_background(window.last_saved.clone());
        }
        log::line(&format!(
            "window created {:.1} ms after main() began; font \"{}\"; dpi {dpi}; wine: {}; {}",
            started.elapsed().as_secs_f64() * 1000.0,
            window.renderer.font_family(),
            frame::is_wine(),
            crate::status::memory_report()
        ));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(window) as isize);
        // Told when the clipboard changes, so files cut in Glint stop looking faded once something
        // else is copied. Optional: without it they only look normal again on the next repaint.
        let _ = AddClipboardFormatListener(hwnd);
        // Files can be dropped onto the window (from Explorer, other programs, Glint itself).
        dragdrop::register(hwnd);

        frame::init(hwnd);
        // Re-run WM_NCCALCSIZE now that our handler is in place (it removes the caption).
        let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        if options.hidden {
            // Started with Windows: wait hidden in the background until a window is wanted
            // (`Deferred::Front` shows it, at its place from last time).
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Window;
            // SAFETY: the state was just put there and no message is being handled.
            if let Some(w) = ptr.as_mut() {
                w.app.go_to_background();
            }
            log::line("started hidden in the background");
            return Ok(hwnd);
        }
        frame::cloak(hwnd, true);
        // Maximised last time: made at its normal place first (so un-maximising goes back there),
        // then maximised on that screen.
        let _ = ShowWindow(hwnd, crate::frame::testhide::show(if maximized { SW_MAXIMIZE } else { SW_SHOW }));
        let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | windows::Win32::Graphics::Gdi::RDW_UPDATENOW);
        frame::cloak(hwnd, false);
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Window;
        // SAFETY: as above; the window may have been closed while it was shown (then it's gone).
        if let Some(w) = ptr.as_mut() {
            w.ever_shown = true;
        }
        Ok(hwnd)
    }
}

/// Where the window opens when settings.json says where it was: that rectangle, resized if the
/// screen's scaling changed since, and moved fully onto its screen (which may have become smaller).
/// None when nothing was saved or that screen is gone (a laptop away from its second monitor):
/// then the window opens centred on the main screen.
fn saved_rect(bounds: Option<[i32; 4]>, saved_dpi: u32) -> Option<RECT> {
    let [x, y, w, h] = bounds?;
    let r = RECT { left: x, top: y, right: x.saturating_add(w), bottom: y.saturating_add(h) };
    // SAFETY: plain monitor queries with valid in/out structs.
    unsafe {
        let monitor = MonitorFromRect(&r, MONITOR_DEFAULTTONULL);
        if monitor.is_invalid() {
            return None;
        }
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        let (mut dpi, mut dpi_y) = (0u32, 0u32);
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y).is_err() || dpi < 96 {
            dpi = saved_dpi.max(96);
        }
        fit_rect([x, y, w, h], saved_dpi, dpi, room_with_borders(info.rcWork, frame::invisible_borders(dpi)))
    }
}

/// The room a window's whole rectangle (what GetWindowRect gives) has on a screen with work area
/// `work`: its invisible borders (`borders`: left and right, bottom) may stick out past the edges,
/// so a window snapped to an edge comes back exactly there. (The top has none: Glint draws it.)
fn room_with_borders(work: RECT, (side, bottom): (i32, i32)) -> RECT {
    RECT { left: work.left - side, top: work.top, right: work.right + side, bottom: work.bottom + bottom }
}

/// The arithmetic of `saved_rect`: scale by `dpi / saved_dpi` (0 = unknown, no scaling), keep at
/// least the smallest window size, and fit inside `work` (the screen minus the taskbar).
fn fit_rect([x, y, w, h]: [i32; 4], saved_dpi: u32, dpi: u32, work: RECT) -> Option<RECT> {
    let (work_w, work_h) = (work.right.saturating_sub(work.left), work.bottom.saturating_sub(work.top));
    if work_w <= 0 || work_h <= 0 {
        return None;
    }
    let k = if saved_dpi >= 96 { dpi as f64 / saved_dpi as f64 } else { 1.0 };
    let scale = dpi.max(96) as f64 / 96.0;
    let w = ((w as f64 * k) as i32).max((size::MIN_W as f64 * scale) as i32).min(work_w);
    let h = ((h as f64 * k) as i32).max((size::MIN_H as f64 * scale) as i32).min(work_h);
    let left = x.max(work.left).min(work.right - w);
    let top = y.max(work.top).min(work.bottom - h);
    Some(RECT { left, top, right: left + w, bottom: top + h })
}

/// Milliseconds of processor time all of this process's threads have used.
fn processor_time() -> Option<f64> {
    let (mut created, mut ended, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    // SAFETY: valid out-pointers; GetCurrentProcess is a pseudo-handle.
    unsafe { GetProcessTimes(GetCurrentProcess(), &mut created, &mut ended, &mut kernel, &mut user) }.ok()?;
    let t = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
    Some((t(kernel) + t(user)) as f64 / 10_000.0)
}

/// Milliseconds since this process was created (includes Windows/Wine loading the exe).
fn ms_since_process_start() -> Option<f64> {
    let (mut created, mut a, mut b, mut c) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    // SAFETY: valid out-pointers; GetCurrentProcess is a pseudo-handle.
    unsafe {
        GetProcessTimes(GetCurrentProcess(), &mut created, &mut a, &mut b, &mut c).ok()?;
        let now = GetSystemTimePreciseAsFileTime();
        let t = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
        Some(t(now).saturating_sub(t(created)) as f64 / 10_000.0)
    }
}

/// Signed x/y from an LPARAM (they are negative on monitors left of / above the main one).
fn point_from(lparam: LPARAM) -> POINT {
    POINT { x: (lparam.0 & 0xffff) as i16 as i32, y: ((lparam.0 >> 16) & 0xffff) as i16 as i32 }
}

/// The other way round: a point packed as Windows packs it into an LPARAM.
fn pack(p: POINT) -> isize {
    ((p.x as u16 as u32) | ((p.y as u16 as u32) << 16)) as i32 as isize
}

fn mods() -> Mods {
    // SAFETY: plain key-state queries.
    unsafe {
        Mods {
            ctrl: GetKeyState(VK_CONTROL.0 as i32) < 0,
            shift: GetKeyState(VK_SHIFT.0 as i32) < 0,
            alt: GetKeyState(VK_MENU.0 as i32) < 0,
        }
    }
}

/// "Sidebar shown (Ctrl+B hides it).": what was shown or hidden, and the shortcut that undoes it
/// (none when it has no shortcut).
fn shown_or_hidden(what: &str, show: bool, keys: &str) -> String {
    let done = if show { "shown" } else { "hidden" };
    if keys.is_empty() {
        format!("{what} {done}.")
    } else {
        format!("{what} {done} ({keys} {} it).", if show { "hides" } else { "shows" })
    }
}

/// The keys pressed, as the key map knows them: Ctrl with the key that types "\" on this keyboard
/// is Ctrl+\ while Split view has its default, so that shortcut is Ctrl+\ on every keyboard.
/// (The Settings window reads a new shortcut's keys the same way, so that key can't be given to
/// something else and then never reach it.)
pub(crate) fn pressed_chord(vk: u16, m: Mods, map: &KeyMap) -> Chord {
    if m.ctrl && !m.alt && !map.changed(Action::SplitView) && is_ctrl_backslash(vk, m.shift) {
        return Chord::new(VK_OEM_5.0, true, false, false);
    }
    Chord::of(vk, m)
}

/// Whether `vk` (with `shift`, Ctrl held and Alt not) is Ctrl+\: the \ key of US and UK keyboards
/// (VK_OEM_5), or the key that types "\" on the keyboard layout in use.
fn is_ctrl_backslash(vk: u16, shift: bool) -> bool {
    // SAFETY: plain keyboard-layout queries.
    let typed_by = unsafe { VkKeyScanExW('\\' as u16, GetKeyboardLayout(0)) };
    (vk == VK_OEM_5.0 && !shift) || backslash_key(typed_by) == Some((vk, shift))
}

/// The key (and Shift or not) for Ctrl+\ from what VkKeyScanExW says types "\": that key, also when
/// it takes AltGr ("\" is AltGr+\u{df} on German keyboards, so Ctrl+\u{df} there), since Ctrl+AltGr
/// would come as Ctrl+Alt. None when no key types it, or it's a letter or a digit (AltGr+8 on French
/// ones): Ctrl and those are other shortcuts already.
fn backslash_key(typed_by: i16) -> Option<(u16, bool)> {
    if typed_by == -1 {
        return None;
    }
    let (vk, shifts) = ((typed_by as u16) & 0xFF, (typed_by as u16) >> 8);
    // The shift state's bits: 1 Shift, 2 Ctrl, 4 Alt (AltGr is Ctrl and Alt); others are the layout's own.
    if shifts & !7 != 0 || (b'0' as u16..=b'9' as u16).contains(&vk) || (b'A' as u16..=b'Z' as u16).contains(&vk) {
        return None;
    }
    Some((vk, shifts & 1 != 0))
}

/// Asked to close while Windows' own small menu is open (a text box's, or the title bar's): that menu
/// closes first, and then the window is asked again in the same way (WM_CLOSE, or the taskbar's).
/// The menu reads the messages itself until then, and would take the "stop" the window's end sends:
/// Glint would go on running with no window. (Glint's own menus see to this themselves: `run_deferred`.)
fn close_menu_first(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> bool {
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{EndMenu, GetGUIThreadInfo, PostMessageW, GUITHREADINFO, GUI_INMENUMODE};
    /// Asked this often, the window closes all the same.
    const MOST: u32 = 100;
    thread_local! {
        static ASKED: Cell<u32> = const { Cell::new(0) };
    }
    let mut now = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    // SAFETY: a struct of the size it's told, about this thread.
    let open = !popup::is_open() && unsafe { GetGUIThreadInfo(GetCurrentThreadId(), &mut now) }.is_ok() && now.flags.contains(GUI_INMENUMODE);
    if !open || ASKED.with(|a| a.replace(a.get() + 1)) >= MOST {
        ASKED.with(|a| a.set(0));
        return false;
    }
    // SAFETY: closes this thread's menu, and posts to our own window.
    unsafe {
        let _ = EndMenu();
        PostMessageW(Some(hwnd), msg, wparam, lparam).is_ok()
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // While a menu with Windows' items is open, the messages those items need go to their maker
    // (popup.rs). They come from inside the menu's own loop, so no state is touched here.
    // The skin's own menus (skinmenu.rs) first: those items are Glint's.
    if let Some(r) = crate::retro::skinmenu::handle(hwnd, msg, wparam, lparam) {
        return r;
    }
    if let Some(r) = popup::forward(msg, wparam, lparam) {
        return r;
    }
    let asked_to_close = msg == WM_CLOSE || (msg == WM_SYSCOMMAND && (wparam.0 & 0xFFF0) == SC_CLOSE as usize);
    if asked_to_close && close_menu_first(hwnd, msg, wparam, lparam) {
        return LRESULT(0);
    }
    // Messages that need no state (some arrive before the state exists).
    match msg {
        // SAFETY: lparam is the NCCALCSIZE_PARAMS Windows passed with this message.
        WM_NCCALCSIZE if wparam.0 != 0 => return unsafe { frame::nc_calc_size(hwnd, wparam, lparam) },
        WM_ERASEBKGND => return LRESULT(1),
        WM_CTLCOLOREDIT => return edit_colors(HDC(wparam.0 as *mut _)),
        WM_GETMINMAXINFO => {
            // SAFETY: lparam points to the MINMAXINFO Windows passed.
            unsafe {
                let info = &mut *(lparam.0 as *mut MINMAXINFO);
                let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
                info.ptMinTrackSize = POINT { x: (size::MIN_W * scale) as i32, y: (size::MIN_H * scale) as i32 };
            }
            return LRESULT(0);
        }
        _ => {}
    }
    // SAFETY: the pointer was put there by `create` and is cleared in WM_NCDESTROY.
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Window;
    if msg == WM_NCDESTROY && !ptr.is_null() {
        // SAFETY: last message for this window; we take the box back and drop it.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
        }
        return LRESULT(0);
    }
    if ptr.is_null() || busy() {
        if !ptr.is_null() && (asked_to_close || msg == WM_APP_LIFE || msg == settings::WM_APP_WORKSPACES || msg == settings::workspaces_message() || msg == settings::WM_APP_DRAW_WITH || msg == settings::draw_with_message()) {
            // Closing (which may only hide the window) and requests from the door are decided by
            // the state: posted again once the message being handled is done (see below).
            MISSED.with(|m| m.borrow_mut().push((msg, wparam.0, lparam.0)));
            return LRESULT(0);
        }
        if msg == WM_NCHITTEST {
            if let Some(edge) = frame::resize_edge(hwnd, wparam, lparam) {
                return LRESULT(edge as isize);
            }
        }
        if msg == WM_PAINT {
            // Re-entered while busy: paint on the next turn of the loop instead. (Not after a
            // crash: it would only come back at once, again and again, while the message is up.)
            // SAFETY: plain invalidate of our own window.
            unsafe {
                let _ = ValidateRect(Some(hwnd), None);
                if !FROZEN.load(Ordering::SeqCst) {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            return LRESULT(0);
        }
        // SAFETY: default handling.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }

    BUSY.with(|b| b.set(true));
    // SAFETY: BUSY guarantees this is the only live reference; it ends before BUSY is cleared.
    let handled = unsafe { (*ptr).handle(msg, wparam, lparam) };
    if !QUIET_MESSAGES.contains(&msg) {
        // SAFETY: as above.
        unsafe { (*ptr).note_changes() };
    }
    BUSY.with(|b| b.set(false));
    for (m, w, l) in MISSED.with(|m| std::mem::take(&mut *m.borrow_mut())) {
        // SAFETY: posting to our own window.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(Some(hwnd), m, WPARAM(w), LPARAM(l));
        }
    }
    run_deferred(hwnd, ptr);

    match handled {
        Some(r) => r,
        // SAFETY: default handling (may run modal loops, e.g. moving the window - we hold no borrow).
        None => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Messages that come often and never change anything settings.json remembers, so after them the
/// window doesn't look for changes to save (see `Window::note_changes`).
const QUIET_MESSAGES: [u32; 9] =
    [WM_MOUSEMOVE, WM_NCMOUSEMOVE, WM_SETCURSOR, WM_NCHITTEST, WM_PAINT, WM_MOUSELEAVE, WM_NCMOUSELEAVE, WM_TIMER, WM_APP_LOADED];

/// Whether `ptr` is still the live state of `hwnd`. A popup menu runs its own message loop, and
/// in it the window can be destroyed (a WM_CLOSE from another program, Windows shutting down) -
/// which frees the state. Checked after every queued job, before `ptr` is used again.
fn still_alive(hwnd: HWND, ptr: *mut Window) -> bool {
    // SAFETY: plain queries; WM_NCDESTROY clears GWLP_USERDATA before the state is freed.
    unsafe { IsWindow(Some(hwnd)).as_bool() && GetWindowLongPtrW(hwnd, GWLP_USERDATA) == ptr as isize }
}

/// Runs queued work with no borrow of the Window held (menus run their own message loop).
fn run_deferred(hwnd: HWND, ptr: *mut Window) {
    loop {
        if !still_alive(hwnd, ptr) {
            return;
        }
        // Settings' tab follows what the message or job changed (which tab is on screen, its place).
        BUSY.with(|b| b.set(true));
        // SAFETY: BUSY guards the only live reference.
        unsafe { (*ptr).sync_settings_tab() };
        BUSY.with(|b| b.set(false));
        // SAFETY: alive and not BUSY, so no other reference exists; the borrow ends at the semicolon.
        let jobs = std::mem::take(unsafe { &mut (*ptr).deferred });
        if jobs.is_empty() {
            return;
        }
        for job in jobs {
            if !still_alive(hwnd, ptr) {
                return;
            }
            match job {
                Deferred::Menu(part, menu) => {
                    // SAFETY: as above, a short borrow to read the scale.
                    let scale = unsafe { (*ptr).scale() };
                    let picked = if part == Part::Files || (part == Part::Toolbar && toolbar::drawn_menu(menu.tag)) {
                        // SAFETY: as above, a short borrow to read the skin.
                        let look = unsafe { crate::kit::droplist::DropLook::menu(&(*ptr).app.theme) };
                        drawn_menu(hwnd, &menu, scale, look)
                    } else {
                        show_menu(hwnd, &menu, scale)
                    };
                    if picked != 0 && still_alive(hwnd, ptr) {
                        BUSY.with(|b| b.set(true));
                        // SAFETY: BUSY again guards the only live reference.
                        unsafe {
                            (*ptr).menu_picked(part, menu.tag, picked);
                            (*ptr).note_changes();
                        }
                        BUSY.with(|b| b.set(false));
                    }
                }
                Deferred::FilesMenu(part, menu, built) => run_files_menu(hwnd, ptr, part, menu, built),
                // SAFETY: window operations on our own window, no borrow held.
                Deferred::Show(cmd) => unsafe {
                    let _ = ShowWindow(hwnd, crate::frame::testhide::show(cmd));
                },
                Deferred::Place(r) => unsafe {
                    let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                },
                Deferred::Reframe => unsafe {
                    let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                },
                Deferred::Close => unsafe {
                    let _ = DestroyWindow(hwnd);
                    return;
                },
                Deferred::DragOut(d) => drag::run_drag_out(hwnd, ptr, d),
                // SAFETY: our own window, no borrow held; the state is read once it's still alive.
                Deferred::Hide => unsafe {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    if still_alive(hwnd, ptr) && (*ptr).app.in_background() {
                        life::entered_background((*ptr).app.settings.tray_icon);
                    }
                },
                Deferred::Front => bring_to_front(hwnd, ptr),
                Deferred::OpenSettings(page) => open_settings(hwnd, ptr, page),
                Deferred::OpenSetting(page, title) => {
                    open_settings(hwnd, ptr, Some(page));
                    if still_alive(hwnd, ptr) {
                        BUSY.with(|b| b.set(true));
                        // SAFETY: BUSY guards the only live reference.
                        unsafe {
                            if let Some(s) = (*ptr).settings_win.as_mut() {
                                s.point_at(&title);
                            }
                        }
                        BUSY.with(|b| b.set(false));
                    }
                }
                Deferred::Settings(job) => {
                    // SAFETY: as above, a short borrow to read where the Settings window is.
                    let Some((swin, scale)) = (unsafe { (*ptr).settings_win.as_ref().map(|s| (s.hwnd(), s.scale())) }) else { continue };
                    if matches!(job, settingswin::Job::Close) {
                        // As a tab: the folder's tab is on screen from here on, so the keyboard isn't
                        // handed back to Settings while it closes.
                        // SAFETY: as above, a short borrow.
                        unsafe { (*ptr).app.settings_shown = false };
                    }
                    let done = settingswin::run_job(swin, scale, job);
                    if done != settingswin::JobDone::Nothing && still_alive(hwnd, ptr) {
                        BUSY.with(|b| b.set(true));
                        // SAFETY: BUSY guards the only live reference.
                        unsafe {
                            (*ptr).settings_job_done(done);
                            (*ptr).note_changes();
                        }
                        BUSY.with(|b| b.set(false));
                    }
                }
                Deferred::OpenSkins => open_skins(hwnd, ptr),
                Deferred::OpenSort => sorting::open_sort(hwnd, ptr),
                Deferred::Sort(job) => sorting::run_sort_job(hwnd, ptr, job),
                Deferred::Skins(job) => {
                    // SAFETY: as above, a short borrow to read where the skin editor is.
                    let Some((swin, scale)) = (unsafe { (*ptr).skin_win.as_ref().map(|s| (s.hwnd(), s.scale())) }) else { continue };
                    let done = skinwin::run_job(swin, scale, job, show_menu);
                    if done != skinwin::JobDone::Nothing && still_alive(hwnd, ptr) {
                        BUSY.with(|b| b.set(true));
                        // SAFETY: BUSY guards the only live reference.
                        unsafe {
                            (*ptr).skin_job_done(done);
                            (*ptr).note_changes();
                        }
                        BUSY.with(|b| b.set(false));
                    }
                }
            }
        }
    }
}

/// Shows the window if it's hidden (its first frame drawn behind the cloak, as at start) or
/// restores it if it's minimised, and brings it to the front. Run with no borrow of the state held:
/// showing sends WM_SIZE and WM_PAINT straight away.
fn bring_to_front(hwnd: HWND, ptr: *mut Window) {
    // SAFETY: window calls on our own window; the state is only touched in short borrows while it's
    // still alive and no message is being handled.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            // The first time (started with Windows), it opens maximised if it was last time.
            let mut maximize = !(*ptr).ever_shown && (*ptr).maximized;
            (*ptr).ever_shown = true;
            if !maximize && !IsIconic(hwnd).as_bool() {
                // (Maximised on a screen that's gone: moved, and maximised again on this one.)
                maximize = onto_a_screen(hwnd);
            }
            frame::cloak(hwnd, true);
            let _ = ShowWindow(hwnd, crate::frame::testhide::show(if maximize { SW_MAXIMIZE } else { SW_SHOW }));
            // Minimised before it was closed (from the taskbar, say): it comes back restored.
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, crate::frame::testhide::show(SW_RESTORE));
            }
            if still_alive(hwnd, ptr) {
                let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | windows::Win32::Graphics::Gdi::RDW_UPDATENOW);
            }
            frame::cloak(hwnd, false);
            if frame::is_wine() && still_alive(hwnd, ptr) {
                // Wine shows a frame only once the next one is drawn (see ListView::wine_nudge).
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        } else if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, crate::frame::testhide::show(SW_RESTORE));
        }
        let front = crate::frame::testhide::front(hwnd).as_bool();
        log::line(&format!("brought to the front (visible: {}, in front: {front})", IsWindowVisible(hwnd).as_bool()));
    }
}

/// Just after an update (main.rs, `--after-update`): the new window, shown already, is restored if
/// minimised and brought to the front with the focus.
pub fn to_front_after_update(hwnd: HWND) {
    // SAFETY: window calls on our own, live window.
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, crate::frame::testhide::show(SW_RESTORE));
        }
        let front = crate::frame::testhide::front(hwnd).as_bool();
        log::line(&format!("after the update: brought to the front (in front: {front})"));
    }
}

/// A window hidden in the background may have been left on a screen that is gone since (a laptop
/// taken away from its second monitor): it's moved onto the nearest screen there is, as at start.
/// True when it was maximised there: it's to be maximised again as it's shown (on this screen).
fn onto_a_screen(hwnd: HWND) -> bool {
    let mut r = RECT::default();
    // SAFETY: plain window and monitor queries with valid in/out structs, on our own window.
    unsafe {
        if GetWindowRect(hwnd, &mut r).is_err() || !MonitorFromRect(&r, MONITOR_DEFAULTTONULL).is_invalid() {
            return false; // still (at least partly) on a screen
        }
        let monitor = MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return false;
        }
        let dpi = GetDpiForWindow(hwnd).max(96);
        if IsZoomed(hwnd).as_bool() {
            // Maximised on a screen that is gone: its normal place goes onto this screen, and it is
            // maximised there when shown (true).
            let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            if GetWindowPlacement(hwnd, &mut wp).is_err() {
                return false;
            }
            let n = wp.rcNormalPosition;
            if let Some(f) = fit_rect([n.left, n.top, n.right - n.left, n.bottom - n.top], 0, dpi, info.rcWork) {
                wp.rcNormalPosition = f;
                wp.showCmd = SW_HIDE.0 as u32;
                wp.flags = WINDOWPLACEMENT_FLAGS(0);
                return SetWindowPlacement(hwnd, &wp).is_ok();
            }
            return false;
        }
        if let Some(f) = fit_rect([r.left, r.top, r.right - r.left, r.bottom - r.top], 0, dpi, room_with_borders(info.rcWork, frame::invisible_borders(dpi))) {
            let _ = SetWindowPos(hwnd, None, f.left, f.top, f.right - f.left, f.bottom - f.top, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        false
    }
}

/// Makes the Settings window, or brings it to the front if it's open (run outside message
/// handling: making a window sends it messages, and showing it lays it out and paints it).
fn open_settings(hwnd: HWND, ptr: *mut Window, page: Option<usize>) {
    // SAFETY: as in run_deferred: short borrows with no message handling in between, BUSY around
    // the ones that change the state.
    unsafe {
        // A state whose window is gone (it can't happen, but if it did, Settings could never open
        // again) is let go first.
        if (*ptr).settings_win.as_ref().is_some_and(|s| !IsWindow(Some(s.hwnd())).as_bool()) {
            BUSY.with(|b| b.set(true));
            (*ptr).settings_win = None;
            BUSY.with(|b| b.set(false));
        }
        if (*ptr).settings_win.is_some() {
            BUSY.with(|b| b.set(true));
            if let Some(s) = (*ptr).settings_win.as_mut() {
                let asks = s.reopen(page);
                (*ptr).settings_asks(asks);
            }
            (*ptr).show_settings_tab();
            BUSY.with(|b| b.set(false));
            return;
        }
        let theme = (*ptr).app.theme.clone();
        let (tab, place) = ((*ptr).app.settings.settings_opens == settings::SettingsOpens::Tab, (*ptr).app.settings.settings_place);
        let Some(win) = settingswin::create(hwnd, &theme, place, tab, page.unwrap_or(0)) else {
            BUSY.with(|b| b.set(true));
            (*ptr).app.say("Failed to open Settings. Try again.");
            (*ptr).invalidate();
            BUSY.with(|b| b.set(false));
            return;
        };
        if !still_alive(hwnd, ptr) {
            return;
        }
        BUSY.with(|b| b.set(true));
        if win.is_tab() {
            // (Its tab: `sync_settings_tab` shows it.)
            (*ptr).settings_win = Some(win);
            (*ptr).show_settings_tab();
        } else {
            (*ptr).settings_win = Some(win);
            (*ptr).deferred.push(Deferred::Settings(settingswin::Job::Show));
        }
        BUSY.with(|b| b.set(false));
    }
}

/// Makes the skin editor, or brings it to the front if it's open (run outside message handling,
/// like `open_settings`).
fn open_skins(hwnd: HWND, ptr: *mut Window) {
    // SAFETY: as in open_settings.
    unsafe {
        // The skins folder is listed again (in the background) whenever the skin editor opens, so
        // the names it gives new and renamed skins know every file there - also files put there by
        // hand while the folder wasn't watched yet.
        BUSY.with(|b| b.set(true));
        (*ptr).app.skins.watch_folder();
        (*ptr).app.skins.refresh();
        BUSY.with(|b| b.set(false));
        if (*ptr).skin_win.as_ref().is_some_and(|s| !IsWindow(Some(s.hwnd())).as_bool()) {
            BUSY.with(|b| b.set(true));
            (*ptr).skin_win = None;
            BUSY.with(|b| b.set(false));
        }
        if (*ptr).skin_win.is_some() {
            BUSY.with(|b| b.set(true));
            if let Some(s) = (*ptr).skin_win.as_mut() {
                let asks = s.reopen();
                (*ptr).skin_asks(asks);
            }
            BUSY.with(|b| b.set(false));
            return;
        }
        let theme = (*ptr).app.theme.clone();
        let bounds = (*ptr).app.settings.skins_bounds;
        let Some(win) = skinwin::create(hwnd, &theme, bounds) else {
            BUSY.with(|b| b.set(true));
            (*ptr).app.say("Failed to open the skin editor. Try again.");
            (*ptr).invalidate();
            BUSY.with(|b| b.set(false));
            return;
        };
        if !still_alive(hwnd, ptr) {
            return;
        }
        BUSY.with(|b| b.set(true));
        (*ptr).deferred.push(Deferred::Skins(win.show()));
        (*ptr).skin_win = Some(win);
        BUSY.with(|b| b.set(false));
    }
}

/// A message of the skin editor: handled by its state (skinwin.rs), which this window keeps,
/// under the same guard as this window's own messages (see `settings_message`).
pub fn skin_message(owner: HWND, hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    if owner.is_invalid() {
        return None;
    }
    // SAFETY: the pointer was put there by `create` and is cleared in WM_NCDESTROY (see wndproc).
    let ptr = unsafe { GetWindowLongPtrW(owner, GWLP_USERDATA) } as *mut Window;
    if ptr.is_null() || busy() {
        return None;
    }
    // SAFETY: not BUSY, so no other reference exists; a short borrow.
    if unsafe { (*ptr).skin_win.as_ref().map(|s| s.hwnd()) } != Some(hwnd) {
        return None;
    }
    BUSY.with(|b| b.set(true));
    // SAFETY: BUSY guarantees this is the only live reference; it ends before BUSY is cleared.
    let handled = unsafe { (*ptr).skin_handle(msg, wparam, lparam) };
    if !QUIET_MESSAGES.contains(&msg) {
        // SAFETY: as above.
        unsafe { (*ptr).note_changes() };
    }
    BUSY.with(|b| b.set(false));
    run_deferred(owner, ptr);
    handled
}

/// A message of the Settings window: handled by its state (settingswin.rs), which this window
/// keeps, under the same guard as this window's own messages, then this window's queued work runs
/// as after any message. None: the state isn't there or is busy (Windows' default handling).
pub fn settings_message(owner: HWND, hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    if owner.is_invalid() {
        return None;
    }
    // SAFETY: the pointer was put there by `create` and is cleared in WM_NCDESTROY (see wndproc).
    let ptr = unsafe { GetWindowLongPtrW(owner, GWLP_USERDATA) } as *mut Window;
    if ptr.is_null() || busy() {
        return None;
    }
    // SAFETY: not BUSY, so no other reference exists; a short borrow.
    if unsafe { (*ptr).settings_win.as_ref().map(|s| s.hwnd()) } != Some(hwnd) {
        return None;
    }
    BUSY.with(|b| b.set(true));
    // SAFETY: BUSY guarantees this is the only live reference; it ends before BUSY is cleared.
    let handled = unsafe { (*ptr).settings_handle(msg, wparam, lparam) };
    if !QUIET_MESSAGES.contains(&msg) {
        // SAFETY: as above.
        unsafe { (*ptr).note_changes() };
    }
    BUSY.with(|b| b.set(false));
    run_deferred(owner, ptr);
    handled
}

/// Shows a button's menu drawn by Glint (droplist.rs), hanging from `menu.at`, and returns the
/// picked item's id (0 = none).
fn drawn_menu(hwnd: HWND, menu: &Menu, scale: f32, look: crate::kit::droplist::DropLook) -> u32 {
    let mut pt = POINT { x: (menu.at.x * scale).round() as i32, y: (menu.at.y * scale).round() as i32 };
    // SAFETY: converts in place for our own window.
    unsafe {
        let _ = ClientToScreen(hwnd, &mut pt);
    }
    let under = RECT { left: pt.x, top: pt.y, right: pt.x, bottom: pt.y };
    crate::kit::droplist::show(hwnd, &crate::kit::droplist::DropList { items: menu.items.clone(), under, look, menu: true, right: menu.right_aligned, keyboard: false })
}

/// Shows a native popup menu (popup.rs: with its items' dots and pictures, and its bold item) and
/// returns the picked item's id (0 = none).
fn show_menu(hwnd: HWND, menu: &Menu, scale: f32) -> u32 {
    let mut pt = POINT { x: (menu.at.x * scale).round() as i32, y: (menu.at.y * scale).round() as i32 };
    // SAFETY: converts in place for our own window.
    unsafe {
        let _ = ClientToScreen(hwnd, &mut pt);
    }
    let bold = menu.items.iter().find(|i| i.bold && i.submenu.is_empty() && !i.label.is_empty()).map_or(0, |i| i.id);
    // (No Windows items here, so every id is one of the menu's own.)
    match popup::show(hwnd, pt, menu, bold, None, false) {
        Pick::Glint(id) | Pick::Windows(id) => id,
        Pick::None => 0,
    }
}

/// WM_CTLCOLOREDIT: text boxes in the theme's input colours.
fn edit_colors(hdc: HDC) -> LRESULT {
    let (bg, fg, brush) = EDIT_COLORS.with(|c| c.get());
    // SAFETY: `hdc` is the control's DC for this paint; the brush lives until the theme changes.
    unsafe {
        SetTextColor(hdc, windows::Win32::Foundation::COLORREF(fg));
        SetBkColor(hdc, windows::Win32::Foundation::COLORREF(bg));
    }
    if brush == 0 {
        return LRESULT(COLOR_WINDOW.0 as isize + 1);
    }
    LRESULT(brush)
}

/// Shows a right-click menu for files (no borrow of the Window held, as for any menu) and carries
/// out the pick: Glint's own items go to the part's `menu_pick`; Windows' commands run on the shell
/// thread - except the few Glint does itself (menu::command_for_verb); "Show more options" opens
/// Windows' whole menu at the same place. The Windows menu session is let go in every case.
fn run_files_menu(hwnd: HWND, ptr: *mut Window, part: Part, mut menu: FilesMenu, built: Option<Built>) {
    // SAFETY: as in run_deferred, a short borrow to read the scale.
    let scale = unsafe { (*ptr).scale() };
    let mut at = POINT { x: (menu.menu.at.x * scale).round() as i32, y: (menu.menu.at.y * scale).round() as i32 };
    // SAFETY: converts in place for our own window.
    unsafe {
        let _ = ClientToScreen(hwnd, &mut at);
    }
    let whole = menu.windows.as_ref().is_some_and(|w| w.full) && built.is_some();
    let mut pick = popup::show(hwnd, at, &menu.menu, menu.default_item, built.as_ref(), whole);
    if pick == Pick::Glint(MORE_OPTIONS) {
        match &built {
            Some(b) => pick = popup::show(hwnd, at, &menu.menu, 0, Some(b), true),
            None => {
                // Windows wasn't asked for its items (they aren't shown in Glint's menu), or they
                // didn't come in time: ask for its whole menu now.
                if let Some(w) = menu.windows.as_mut() {
                    w.full = true;
                }
                if still_alive(hwnd, ptr) {
                    BUSY.with(|b| b.set(true));
                    // SAFETY: BUSY guards the only live reference.
                    unsafe { (*ptr).open_files_menu(part, menu) };
                    BUSY.with(|b| b.set(false));
                }
                return;
            }
        }
    }
    let release = |b: Option<Built>| {
        if let Some(b) = b {
            shellmenu::release(b.session);
        }
    };
    if !still_alive(hwnd, ptr) {
        release(built);
        return;
    }
    match pick {
        Pick::None | Pick::Glint(MORE_OPTIONS) => release(built),
        Pick::Glint(id) => {
            release(built);
            BUSY.with(|b| b.set(true));
            // SAFETY: BUSY guards the only live reference.
            unsafe {
                // The pick is about what was right-clicked, even if the selection changed meanwhile.
                if (*ptr).app.reselect_for_menu(&menu.about) {
                    (*ptr).menu_picked(part, menu.menu.tag, id);
                }
                (*ptr).invalidate();
                (*ptr).note_changes(); // "Show hidden files", say
            }
            BUSY.with(|b| b.set(false));
        }
        Pick::Windows(cmd) => {
            let Some(b) = built else { return };
            BUSY.with(|bz| bz.set(true));
            // SAFETY: BUSY guards the only live reference.
            let ours = unsafe {
                let verb = b.verb_of(cmd);
                // Commands Glint does itself work on the selection: first make it what the menu was
                // opened for again (Windows' own commands carry their items with them).
                if menu::is_glint_verb(verb) && !(*ptr).app.reselect_for_menu(&menu.about) {
                    shellmenu::release(b.session);
                    (*ptr).invalidate();
                    BUSY.with(|bz| bz.set(false));
                    return;
                }
                menu::command_for_verb(verb, &(*ptr).app, mods().shift)
            };
            match ours {
                Some(c) => {
                    shellmenu::release(b.session);
                    // SAFETY: as above.
                    unsafe { (*ptr).apply(part, Effect::Command(c)) };
                }
                None => {
                    // Windows' "New ›" in the empty space: the item it makes gets the name box when
                    // it turns up (app/files.rs), as in Explorer.
                    let background = matches!(menu.windows.as_ref().map(|w| &w.target), Some(ShellTarget::Background(_)));
                    if background && b.in_submenu_of("new", cmd) {
                        // SAFETY: as above.
                        unsafe { (*ptr).app.rename_what_appears() };
                    }
                    let m = mods();
                    shellmenu::invoke(hwnd, b.session, cmd, at, m.shift, m.ctrl);
                }
            }
            BUSY.with(|bz| bz.set(false));
        }
    }
}

impl Window {
    fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }

    fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    fn ctx(&self) -> Ctx {
        Ctx {
            hwnd: self.hwnd,
            scale: self.scale(),
            now: self.now(),
            // SAFETY: plain query on our own window.
            maximized: unsafe { IsZoomed(self.hwnd).as_bool() },
            active: self.active,
        }
    }

    fn invalidate(&self) {
        // SAFETY: plain invalidate of our own window.
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    /// Calls `f` with one part and the app state (two separate borrows of self).
    /// (Split view's other half sees its own tab as the active one meanwhile.)
    fn with_part<R>(&mut self, part: Part, f: impl FnOnce(&mut dyn Component, &mut AppState) -> R) -> R {
        let Window { titlebar, toolbar, sidebar, files, list, list2, status, side, app, .. } = self;
        let c: &mut dyn Component = match part {
            Part::Title => titlebar,
            Part::Toolbar => toolbar,
            Part::Sidebar => sidebar,
            Part::Files => files,
            Part::List => list,
            Part::List2 => {
                let Some(other) = app.split_index() else { return f(list2, app) };
                let keep = std::mem::replace(&mut app.active, other);
                let r = f(list2, app);
                app.active = keep;
                return r;
            }
            Part::Status => status,
            Part::Side => side,
        };
        f(c, app)
    }

    const PARTS: [Part; 8] = [Part::Title, Part::Toolbar, Part::Sidebar, Part::Files, Part::List, Part::List2, Part::Status, Part::Side];

    /// The parts on screen: split view's second half only while split view is open. (Closed, the
    /// hidden half would act on the tab Glint works in: with no size of its own it scrolled Home
    /// back to the top every frame.)
    fn parts_on(&self) -> Vec<Part> {
        let split = self.app.split_index().is_some();
        Self::PARTS.into_iter().filter(|&p| p != Part::List2 || split).collect()
    }

    fn part_at(&self, p: Point) -> Option<Part> {
        let rect = |part| match part {
            Part::Title => self.titlebar.rect(),
            Part::Toolbar => self.toolbar.rect(),
            Part::Sidebar => self.sidebar.rect(),
            Part::Files => self.files.rect(),
            Part::List => self.list.rect(),
            Part::List2 if self.app.split.is_some() => self.list2.rect(),
            Part::List2 => Rect::default(),
            Part::Status => self.status.rect(),
            Part::Side => self.side.rect(),
        };
        // (Settings' tab lies over the list and the details panel.)
        let covered = |part| self.app.on_settings() && matches!(part, Part::Files | Part::List | Part::List2 | Part::Side);
        Self::PARTS.into_iter().filter(|&part| !covered(part)).find(|&part| rect(part).contains(p))
    }

    /// How far the sidebar reaches into the gap before the file list. With the sidebar's scroll bar set
    /// to never, a plain sidebar in the window's own colour keeps no strip there: its rows run right
    /// up to the file list, and long names are cut just before it. Otherwise 0 (a sidebar with its
    /// own colour or panels keeps the gap that parts it from the list).
    fn sidebar_reach(&self, gap: f32) -> f32 {
        let theme = &self.app.theme;
        let flush = self.app.settings.show_sidebar
            && theme.parts.sidebar_scrollbar_hidden()
            && theme.sidebar_style != crate::theme::SidebarStyle::Panels
            && theme.sidebar_paint == theme.window_paint;
        if flush { gap } else { 0.0 }
    }

    /// Where every part sits, from the window size.
    fn layout(&mut self) {
        // 98 / 2000: everything sits inside the window's raised frame (frame.rs).
        let b = frame::classic_border(&self.app.theme, self.maximized);
        let (w, h) = ((self.size.0 - 2.0 * b).max(0.0), (self.size.1 - 2.0 * b).max(0.0));
        let ctx = self.ctx();
        let gap = self.app.theme.gap();
        let (title_h, toolbar_h) = (self.app.theme.title_h(), self.app.theme.toolbar_h());
        let body_y = b + title_h + toolbar_h + gap;
        // "Show the status bar" off: the list goes down to the bottom (notes then show over it).
        let status_h = if self.app.settings.show_status_bar { self.app.theme.status_h() } else { gap };
        let status = Rect::new(b, b + h - status_h, w, if self.app.settings.show_status_bar { status_h } else { 0.0 });
        let body_h = (b + h - status_h - body_y).max(0.0);
        // Ctrl+B hides the sidebar ("ShowSidebar"): the list then takes its room.
        let sidebar_w = if self.app.settings.show_sidebar { crate::sidebar::width(&self.app, w - 2.0 * gap) } else { 0.0 };
        // The details panel or the Space preview takes its width from the list's room, with the
        // same gap before it as between the other panels (rightpane.rs; 0 when neither shows).
        let room = (w - sidebar_w - 2.0 * gap).max(0.0);
        let pane = self.side.pane_width(&self.app, room);
        let list_w = if pane > 0.0 { room - pane - gap } else { room };
        // The file buttons sit over the list, in the same panel (over both halves in split view).
        let files_h = if self.app.settings.file_buttons { filebuttons::ROW_H.min(body_h) } else { 0.0 };
        let files = Rect::new(b + sidebar_w + gap, body_y, list_w, files_h);
        let split_room = if files_h > 0.0 && self.app.split_index().is_some() { gap } else { 0.0 };
        let list = Rect::new(files.x, body_y + files_h + split_room, list_w, (body_h - files_h - split_room).max(0.0));
        self.settings_area = Rect::new(list.x, body_y, room, body_h);
        let side = if pane > 0.0 { Rect::new(list.right(), body_y, gap + pane, body_h) } else { Rect::default() };
        // The sidebar's edge: the gap, from where its rows and scroll bar end. A gap too thin to
        // grab takes the list's first few DIPs too, where only the space before the icons is.
        self.sidebar_edge = if self.app.settings.show_sidebar {
            let x = b + sidebar_w + self.sidebar_reach(gap);
            Rect::new(x, body_y, (list.x - x).max(EDGE_GRAB), body_h)
        } else {
            Rect::default()
        };
        // Split view: two halves (the left one as wide as dragged), the gap between them, and a
        // strip with its folder's name over each (the half Glint works in on its side).
        let split_gap = gap.max(4.0);
        self.split_area = list;
        let (mine, other) = if self.app.split_index().is_some() {
            let ratio = self.app.settings.split_ratio.clamp(0.2, 0.8);
            let left_w = ((list.w - split_gap) * ratio).floor().max(0.0);
            let strip = |x: f32, w: f32| Rect::new(x, list.y, w, SPLIT_STRIP_H);
            let body = |x: f32, w: f32| Rect::new(x, list.y + SPLIT_STRIP_H, w, (list.h - SPLIT_STRIP_H).max(0.0));
            let right_x = list.x + left_w + split_gap;
            let right_w = (list.w - left_w - split_gap).max(0.0);
            self.split_divider = Rect::new(list.x + left_w - 3.0, list.y, split_gap + 6.0, list.h);
            let (left, right) = ((strip(list.x, left_w), body(list.x, left_w)), (strip(right_x, right_w), body(right_x, right_w)));
            let (mine, other) = if self.split_left { (left, right) } else { (right, left) };
            self.split_strips = [mine.0, other.0];
            (mine.1, other.1)
        } else {
            self.split_strips = [Rect::default(); 2];
            self.split_divider = Rect::default();
            (list, Rect::default())
        };
        let rects = [
            (Part::Title, Rect::new(b, b, w, title_h)),
            (Part::Toolbar, Rect::new(b, b + title_h, w, toolbar_h)),
            (Part::Sidebar, Rect::new(b, body_y, sidebar_w + self.sidebar_reach(gap), body_h)),
            (Part::Files, files),
            (Part::List, mine),
            (Part::List2, other),
            (Part::Status, status),
            (Part::Side, side),
        ];
        for (part, rect) in rects {
            self.with_part(part, |c, app| c.layout(rect, &ctx, app));
        }
        // Split view: one background across both halves.
        let wall = self.app.split_index().is_some().then_some(list);
        self.list.set_wall_area(wall);
        self.list2.set_wall_area(wall);
        // The wallpaper (wallpaper-area): over the list's room as if no details panel or preview
        // were open (they cover its side), or the whole window (seen in the list, or behind
        // everything: drawn in paint), or the list itself (both halves in split view).
        use crate::theme::WallpaperArea;
        let picture = match self.app.theme.wallpaper_area {
            WallpaperArea::Middle => Some(Rect::new(list.x, body_y, room, body_h)),
            WallpaperArea::Shrinks => None,
            WallpaperArea::WindowSized | WallpaperArea::Window => Some(Rect::new(b, b, w, h)),
        };
        self.picture_area = picture;
        let lies = picture.unwrap_or(list);
        if lies.w >= 1.0 && lies.h >= 1.0 && self.app.wallpaper_room != (lies.w, lies.h) {
            self.app.wallpaper_room = (lies.w, lies.h);
            if let Some(s) = self.skin_win.as_ref() {
                s.invalidate();
            }
        }
        self.list.set_picture_area(picture);
        self.list2.set_picture_area(picture);
    }

    /// Follows the skin: its font and text size, the text boxes' colours, the frame and Windows'
    /// menus, the Settings window (and the parts are laid out again: lines and slants changed).
    fn apply_theme(&mut self) {
        self.theme_generation = self.app.theme_generation;
        self.renderer.set_font(&self.app.theme.font, self.app.theme.font_size / size::FONT);
        self.renderer.set_title_font(&self.app.theme.title_font);
        textbox::set_font_family(&self.renderer.box_font_family());
        self.layout();
        let theme = &self.app.theme;
        let (bg, fg) = (theme.input_solid().to_colorref(), theme.text_on_input().to_colorref());
        // SAFETY: a new brush replaces the old one, which is deleted (no control paints in between:
        // we are on the UI thread).
        unsafe {
            let brush = CreateSolidBrush(windows::Win32::Foundation::COLORREF(bg));
            let old = EDIT_COLORS.with(|c| c.replace((bg, fg, brush.0 as isize))).2;
            if old != 0 {
                let _ = DeleteObject(HGDIOBJ(old as *mut _));
            }
            frame::apply_theme(self.hwnd, theme);
            let _ = RedrawWindow(Some(self.hwnd), None, None, RDW_INVALIDATE | RDW_ALLCHILDREN);
        }
        // Windows' suggestions under the path box, in the boxes' colours.
        textbox::set_suggestion_colors(theme.dark, bg, fg);
        if let Some(s) = self.settings_win.as_mut() {
            s.apply_theme(&self.app.theme);
        }
        if let Some(s) = self.skin_win.as_mut() {
            s.apply_theme(&self.app.theme);
        }
        if let Some(s) = self.sort_win.as_mut() {
            s.apply_theme(&self.app.theme);
        }
        updatewin::apply_theme(&self.app.theme);
    }

    // ------------------------------------------------------------ Settings as a tab

    /// Settings' tab comes to the front (opened, or its tab clicked).
    fn show_settings_tab(&mut self) {
        if !self.settings_win.as_ref().is_some_and(SettingsWindow::is_tab) {
            return;
        }
        self.app.settings_tab = true;
        self.app.settings_shown = true;
        // (A preview would go on playing, unseen, under it.)
        if self.side.preview_open() {
            self.side.set_preview(false);
            let now = self.now();
            self.side_changed(now);
        }
        self.invalidate();
    }

    /// After every message and job: Settings' own window (a child of this one) sits over the room
    /// right of the sidebar while its tab is on screen, and hides otherwise - also while a question,
    /// a form or the command box is open: those are drawn by this window, under it. The keyboard
    /// goes to it whenever it would be this window's.
    fn sync_settings_tab(&mut self) {
        let Some(s) = self.settings_win.as_mut().filter(|s| s.is_tab()) else {
            // Closed (however that came): its tab goes, and the folder's is on screen again.
            if self.app.settings_tab {
                self.app.settings_tab = false;
                self.app.settings_shown = false;
                self.invalidate();
            }
            return;
        };
        let show = self.app.on_settings() && self.app.question.is_none() && self.app.form.is_none() && !self.palette.is_open();
        let (a, scale) = (self.settings_area, self.dpi as f32 / 96.0);
        let px = |v: f32| (v * scale).round() as i32;
        let behind = settingswin::Behind { window: self.size, picture: self.picture_area };
        s.fit([px(a.x), px(a.y), px(a.right()) - px(a.x), px(a.bottom()) - px(a.y)], self.dpi, show, behind);
        // SAFETY: focus and capture queries, and a focus change, on our own windows.
        unsafe {
            if show && GetFocus() == self.hwnd && windows::Win32::UI::Input::KeyboardAndMouse::GetCapture().is_invalid() {
                crate::frame::testhide::focus(s.hwnd());
            }
        }
    }

    /// A key while Settings' tab is on screen, that Settings itself has no use for: the shortcuts
    /// about tabs and the window work; those about files don't (the list isn't on screen).
    fn settings_key(&mut self, vk: u16, m: Mods) -> bool {
        let map = KeyMap::of_settings(&self.app.settings);
        let cmd = match map.find(pressed_chord(vk, m, &map)) {
            Some(Action::CommandBox) => {
                self.palette.open(self.hwnd, &self.app);
                self.invalidate();
                return true;
            }
            Some(Action::LightDarkMode) => Command::ToggleTheme,
            Some(Action::HiddenFiles) => Command::ToggleHidden,
            Some(Action::NewTab) => Command::NewTab,
            Some(Action::CloseTab) => Command::CloseSettings,
            Some(Action::ReopenClosedTab) => Command::ReopenClosedTab,
            Some(Action::NextTab) => Command::NextTab,
            Some(Action::PreviousTab) => Command::PrevTab,
            Some(Action::NewWindow) => Command::NewWindow,
            Some(Action::ExitGlint) => Command::Quit,
            Some(Action::TypePath) => Command::EditPath,
            Some(Action::SearchBar) => Command::FocusFilter,
            Some(Action::Sidebar) => Command::ToggleSidebar,
            Some(Action::Back) => Command::Back,
            Some(Action::Settings) => return true,
            None if m.ctrl && !m.alt && !m.shift && (u16::from(b'1')..=u16::from(b'9')).contains(&vk) => Command::SwitchTab((vk - u16::from(b'1')) as usize),
            _ => return false,
        };
        self.apply(Part::Title, Effect::Command(cmd));
        true
    }

    /// Carries out what a part asked for.
    fn apply(&mut self, part: Part, effect: Effect) {
        match effect {
            Effect::None => {}
            Effect::Redraw => self.invalidate(),
            Effect::Animate => {
                ANIMATING.with(|a| a.set(true));
                self.invalidate();
            }
            Effect::Command(cmd) => {
                self.run_command(cmd);
                self.invalidate();
                self.keyboard_to_question();
            }
            // (Glint's menus show each shortcut as it is now: it may have been changed.)
            Effect::Menu(mut menu) => {
                crate::keymap::swap_menu(&mut menu.items, &KeyMap::of_settings(&self.app.settings));
                self.deferred.push(Deferred::Menu(part, menu));
                self.invalidate(); // what was right-clicked shows as picked behind the menu
            }
            Effect::FilesMenu(mut menu) => {
                crate::keymap::swap_menu(&mut menu.menu.items, &KeyMap::of_settings(&self.app.settings));
                self.open_files_menu(part, menu)
            }
            Effect::DragOut(d) => self.start_drag_out(d),
        }
    }

    /// A question just opened (ask.rs): the keyboard comes to the window, so Enter and Esc reach it
    /// even when a text box had the keyboard (the name box that asked about an extension, say).
    fn keyboard_to_question(&mut self) {
        if self.app.question.is_some() {
            // SAFETY: focus query and change on our own window.
            unsafe {
                if GetFocus() != self.hwnd {
                    crate::frame::testhide::focus(self.hwnd);
                }
            }
        }
    }

    /// What the form box said: yes does what it's about (if what's typed is fine), no closes it.
    fn form_answered(&mut self, a: Answer) {
        match a {
            Answer::Nothing => {}
            Answer::Redraw => self.invalidate(),
            Answer::Yes | Answer::No => {
                let values = (a == Answer::Yes).then(|| self.form.values());
                if self.app.form_answer(values) {
                    self.form.close(self.hwnd);
                }
                self.invalidate();
            }
        }
    }

    /// Middle-click on a picture: the ring of formats round the pointer, whole below the toolbar
    /// (the path and search boxes are Windows' own and would lie over it).
    fn open_ring(&mut self, at: Point, paths: Vec<String>) {
        let targets = crate::fileops::pictures::targets(paths.iter().map(|p| crate::folder::file_name(p)));
        if targets.is_empty() {
            return;
        }
        let b = frame::classic_border(&self.app.theme, self.maximized);
        let top = b + self.app.theme.title_h() + self.app.theme.toolbar_h();
        let area = Rect::new(b, top, (self.size.0 - 2.0 * b).max(0.0), (self.size.1 - top - b).max(0.0));
        let place = (self.app.tab().id, self.app.tab().path.clone());
        self.ring.show(at, area, paths, targets, place);
        // The button that opened it is the ring's from here on.
        if self.capture.take().is_some() {
            // SAFETY: releasing our own capture.
            unsafe {
                let _ = ReleaseCapture();
            }
        }
    }

    /// While a form is open: whether it has been drawn yet (see `question_shown`).
    fn form_shown(&self) -> bool {
        self.app.form.as_ref().is_some_and(|f| self.form.shown(f.id))
    }

    /// What the command box said: close it, or close it and do what was picked.
    fn palette_chose(&mut self, c: crate::menu::commandbox::Choice) {
        use crate::menu::commandbox::{Action, Choice};
        let action = match c {
            Choice::Nothing => return,
            Choice::Redraw => return self.invalidate(),
            // Gone to another window (Alt+Tab): it stays open, and gets the keyboard back after.
            Choice::LostFocus if !self.active => return,
            Choice::Close | Choice::LostFocus => {
                self.palette.close(self.hwnd);
                return self.invalidate();
            }
            Choice::Run(a) => a,
        };
        self.palette.close(self.hwnd);
        if matches!(action, Action::SelectAll | Action::SelectPattern(_) | Action::RenameMany) {
            self.app.settings_shown = false; // (about the files: the folder shows)
        }
        match action {
            Action::Run(cmd) => self.apply(Part::List, Effect::Command(cmd)),
            Action::Skin(id) => {
                self.app.pick_skin(&id);
                self.sync_theme();
            }
            Action::SelectAll => self.app.tab_mut().select_all(),
            Action::SelectPattern(pattern) => {
                if crate::menu::commandbox::select_matching(self.app.tab_mut(), &pattern) == 0 {
                    self.app.say(format!("Nothing here matches {pattern}."));
                }
            }
            // (The box keeps these itself.)
            Action::Fill(_) => {}
            Action::FolderSizes(on) => self.app.set_folder_sizes(on),
            Action::RenameMany if self.app.tab().selected_entries().len() < 2 => self.app.say("Select two or more items to rename them all at once."),
            Action::RenameMany => self.apply(Part::List, Effect::Command(Command::RenameMany)),
            Action::Search(text) => {
                // As Ctrl+F and typing: the text in the search bar, and the cursor there.
                self.apply(Part::List, Effect::Command(Command::SetFilter(text)));
                let now = self.now();
                self.toolbar.tick(now, &mut self.app);
                self.apply(Part::List, Effect::Command(Command::FocusFilter));
                // (FocusFilter selects all of it, for Ctrl+F; here more words add to it.)
                self.toolbar.filter_caret_to_end();
            }
        }
        self.invalidate();
    }

    /// What the question box said: yes runs the job asked about.
    fn answered(&mut self, a: Answer) {
        match a {
            Answer::Nothing => {}
            Answer::Redraw => self.invalidate(),
            Answer::Yes | Answer::No => {
                self.app.answer(a == Answer::Yes);
                self.invalidate();
            }
        }
    }

    /// Shows or hides the sidebar (Ctrl+B, the Settings window).
    fn show_sidebar(&mut self, show: bool, now: f64) {
        self.app.settings.show_sidebar = show;
        self.layout();
        // (Wine shows a frame only once the next is drawn: paint a moment longer there.)
        if self.list.wine_nudge(now) {
            ANIMATING.with(|a| a.set(true));
        }
        // (With the shortcut as it is now: it may have been changed.)
        let keys = KeyMap::of_settings(&self.app.settings).text(Action::Sidebar);
        self.app.say(&shown_or_hidden("Sidebar", show, &keys));
    }

    /// The sidebar's right edge dragged to `x`: as wide as that, leaving the file list (and the
    /// details panel or preview, if one shows) its room. `from`: where the drag began and the width then.
    fn drag_sidebar(&mut self, x: f32, from: (f32, f32)) {
        let b = frame::classic_border(&self.app.theme, self.maximized);
        let room = self.size.0 - 2.0 * b - 2.0 * self.app.theme.gap() - self.side.least_room();
        let w = crate::sidebar::fit_width(from.1 + x - from.0, room).round();
        // (A click that hardly moved leaves the width the skin's.)
        let now = self.app.settings.sidebar_own_width;
        if (now == 0.0 && (x - from.0).abs() < 2.0) || now == w {
            return;
        }
        self.app.settings.sidebar_own_width = w;
        self.layout();
        self.invalidate();
    }

    /// Shows or hides the details panel (Alt+P, the Settings window).
    fn show_details(&mut self, show: bool, now: f64) {
        self.app.settings.show_details = show;
        self.side_changed(now);
        if self.side.preview_open() {
            // The preview is in its place; the panel comes back when the preview closes.
            self.app.say(if show { "The details panel comes back when the preview closes." } else { "Details panel hidden." });
        } else if show && self.side.rect().is_empty() {
            // No room for it next to the list (rightpane.rs): it shows once the window is wider.
            self.app.say("Make the window wider to show the details panel.");
        } else {
            let keys = KeyMap::of_settings(&self.app.settings).text(Action::DetailsPanel);
            self.app.say(&shown_or_hidden("Details panel", show, &keys));
        }
    }

    /// Space: opens the preview of the selected file, or closes it.
    fn toggle_preview(&mut self, now: f64) {
        if self.side.preview_open() {
            self.side.set_preview(false);
        } else if self.app.tab().selected_entries().is_empty() {
            self.app.say("Select a file to preview.");
            return;
        } else {
            self.side.set_preview(true);
        }
        self.side_changed(now);
        if self.side.preview_open() && self.side.rect().is_empty() {
            self.app.say("Make the window wider to show the preview.");
        }
    }

    /// Shows or hides the status bar (the Settings window's "Show the status bar").
    fn show_status_bar(&mut self, show: bool, now: f64) {
        self.app.settings.show_status_bar = show;
        self.side_changed(now);
    }

    /// The pane right of the list opened, closed or changed width, or the status bar came or went:
    /// the list makes room for it.
    fn side_changed(&mut self, now: f64) {
        self.layout();
        // (Wine shows a frame only once the next is drawn: paint a moment longer there.)
        if self.list.wine_nudge(now) {
            ANIMATING.with(|a| a.set(true));
        }
    }

    fn run_command(&mut self, cmd: Command) {
        let ctx = self.ctx();
        if lets_go_of_files(&cmd) {
            self.side.release_files();
        }
        // Settings' tab counts among the tabs, as the last one.
        let settings_at = if self.app.settings_tab { self.app.tabs.len() } else { usize::MAX };
        let cmd = match cmd {
            Command::CommandBox => {
                self.palette.open(self.hwnd, &self.app);
                self.invalidate();
                return;
            }
            Command::NextTab => Command::SwitchTab(self.app.tab_beside(true)),
            Command::PrevTab => Command::SwitchTab(self.app.tab_beside(false)),
            other => other,
        };
        if matches!(cmd, Command::SwitchTab(i) if i == settings_at) {
            return self.show_settings_tab();
        }
        if self.app.on_settings() {
            if matches!(cmd, Command::Back | Command::Up) {
                // From what a search found to the page; from a page, back to the folder as it was left.
                if !self.settings_win.as_mut().is_some_and(SettingsWindow::back) {
                    self.app.settings_shown = false;
                }
                return self.invalidate();
            }
            // Anything about folders or files shows the folder's tab again.
            if !stays_on_settings(&cmd) {
                self.app.settings_shown = false;
            }
        }
        match cmd {
            Command::Minimize => self.deferred.push(Deferred::Show(SW_MINIMIZE)),
            Command::ConvertRing(at, paths) => self.open_ring(at, paths),
            Command::ToggleMaximize => self.deferred.push(Deferred::Show(if ctx.maximized { SW_RESTORE } else { SW_MAXIMIZE })),
            Command::Close => self.close_asked(true),
            // Closing the last tab (Ctrl+W, its ×, middle-click, its menu) closes the window, as in
            // File Explorer - which in background mode hides it.
            // (A pinned last tab stays: app.rs says why.)
            Command::CloseTab(_) if self.app.tabs.len() <= 1 && !self.app.tab().pinned => self.close_asked(true),
            Command::ForceCloseTab(_) if self.app.tabs.len() <= 1 => self.close_asked(true),
            // (Ctrl+Q while Windows still copies for its own menu: said first, as for a close.)
            Command::Quit if !self.bench && shellmenu::hold_close() => {
                self.app.say(shellmenu::CLOSE_HELD);
                self.invalidate();
            }
            Command::Quit => self.quit(),
            Command::NewWindow => life::open_new_window(shell::Owner::new(self.hwnd), &self.app.tab().path),
            Command::ToggleTheme => {
                let dark = !self.app.dark;
                let before = self.app.settings.theme;
                self.app.settings.theme = if dark { ThemeMode::Dark } else { ThemeMode::Light };
                if !self.set_dark(dark) {
                    // Nothing changed on screen, so "Light or dark" stays as it was too.
                    self.app.settings.theme = before;
                    self.app.say(if dark { "This skin has no dark version." } else { "This skin has no light version. Make one called \u{201c}\u{2026} (Light)\u{201d}." });
                }
            }
            Command::SetTheme(mode) => {
                self.app.settings.theme = mode;
                self.set_dark(settings::dark_for(mode));
            }
            Command::EditPath => {
                let e = self.toolbar.begin_path_edit(&ctx, &mut self.app);
                self.apply(Part::Toolbar, e);
            }
            Command::FocusFilter => {
                let e = self.toolbar.focus_filter(&ctx, &mut self.app);
                self.apply(Part::Toolbar, e);
            }
            Command::ToggleSidebar => self.show_sidebar(!self.app.settings.show_sidebar, ctx.now),
            Command::ShowSidebar(show) => self.show_sidebar(show, ctx.now),
            Command::ToggleDetails => self.show_details(!self.app.settings.show_details, ctx.now),
            Command::ShowDetails(show) => self.show_details(show, ctx.now),
            Command::TogglePreview => self.toggle_preview(ctx.now),
            Command::ClosePreview => {
                self.side.set_preview(false);
                self.side_changed(ctx.now);
            }
            Command::SideWidth(w) => {
                self.side.set_width(&mut self.app, w);
                self.side_changed(ctx.now);
            }
            Command::DetailsWidth => self.side_changed(ctx.now),
            Command::ShowStatusBar(show) => self.show_status_bar(show, ctx.now),
            Command::FileButtons => self.side_changed(ctx.now),
            Command::ToggleSubfolders => {
                // The switch, then the cursor in the search bar, ready to type what to look for.
                self.app.run(Command::ToggleSubfolders);
                if !self.app.tab().path.is_empty() {
                    let e = self.toolbar.focus_filter(&ctx, &mut self.app);
                    self.apply(Part::Toolbar, e);
                }
            }
            Command::BeginRename => {
                // (Inside an archive Glint can't change it says why instead: list.rs.)
                let e = self.list.begin_rename_selected(&ctx, &mut self.app);
                self.apply(Part::List, e);
            }
            Command::OpenSettings(page) => self.deferred.push(Deferred::OpenSettings(page)),
            Command::OpenSetting(page, title) => self.deferred.push(Deferred::OpenSetting(page, title)),
            Command::OpenSkinEditor => self.deferred.push(Deferred::OpenSkins),
            Command::CloseSettings => {
                if self.settings_win.is_some() {
                    self.deferred.push(Deferred::Settings(settingswin::Job::Close));
                }
            }
            Command::OpenSortEditor => self.deferred.push(Deferred::OpenSort),
            Command::CheckForUpdates => {
                // Only the main Glint looks (Settings > About says so in an extra window).
                if self.main && !self.bench && update::start_check(shell::Owner::new(self.hwnd), &self.app.settings, true) {
                    self.refresh_settings();
                }
            }
            other => {
                self.app.run(other);
            }
        }
        self.follow_split();
    }

    /// Split view (app/split.rs): `list` is always the half Glint works in, `list2` the other
    /// half. When the app swapped the halves' tabs (a click in the other half, F6, its tab picked
    /// in the tab row), the two lists change places too, so each half keeps its tab, its scroll
    /// and where it sits; split view on or off lays the window out again.
    fn follow_split(&mut self) {
        let now = (self.app.tab().id, self.app.split_index().map(|i| self.app.tabs[i].id));
        // The halves sit in the tabs' order: the tab further left in the tab row on the left.
        let left = self.app.split_index().is_none_or(|other| self.app.active < other);
        if now == self.split_shown && left == self.split_left {
            return;
        }
        match (now, self.split_shown) {
            ((a, Some(b)), (old_a, Some(old_b))) if a == old_b && b == old_a => {
                std::mem::swap(&mut self.list, &mut self.list2);
                // Column widths set in the half just left carry over (they're saved from `list`).
                let widths = self.list2.column_widths();
                self.list.set_column_widths(&widths);
            }
            _ => {}
        }
        self.split_left = left;
        let relayout = now.1.is_some() != self.split_shown.1.is_some() || now.1.is_some();
        self.split_shown = now;
        if relayout {
            self.layout();
            self.invalidate();
        }
    }

    // ------------------------------------------------------------ how Glint runs (life.rs)

    /// The window is asked to close. `by_person`: the close button, Alt+F4, the taskbar's "Close
    /// window" - then the main window only hides when "Keep Glint running in the background" is on.
    /// Otherwise (another program or Task Manager sent WM_CLOSE)
    /// it really closes.
    fn close_asked(&mut self, by_person: bool) {
        if by_person && self.main && !self.quitting && self.app.settings.stay_running && !self.bench {
            self.go_to_background();
        } else if by_person && !self.bench && crate::fileops::copyqueue::hold_close() {
            // Queued copies have no progress window of their own: closing would hide them.
            self.app.say(crate::fileops::copyqueue::CLOSE_HELD);
            self.invalidate();
        } else if by_person && !self.bench && shellmenu::hold_close() {
            // A copy Windows runs for its own menu (Send to) would stop partway with the process.
            self.app.say(shellmenu::CLOSE_HELD);
            self.invalidate();
        } else {
            self.deferred.push(Deferred::Close);
        }
    }

    /// Quits completely (Ctrl+Q, the tray icon's Quit, `glint.exe --quit`): even in background mode.
    /// In an extra window, a main Glint that is only hidden in the background quits too.
    fn quit(&mut self) {
        self.quitting = true;
        life::quit_hidden_main_too();
        self.deferred.push(Deferred::Close);
    }

    /// Hides the main window instead of closing it, so the next window opens instantly. Like a
    /// real close, what settings.json remembers is written now; then nothing runs while hidden: no
    /// timers, no folder watch, no animation, and memory goes back to Windows (Deferred::Hide).
    fn go_to_background(&mut self) {
        if self.app.in_background() {
            return;
        }
        // A question nobody answered is a no: nothing happens to files while Glint is hidden.
        if self.app.question.is_some() {
            self.app.answer(false);
        }
        self.drop_pending_menu();
        // The Settings window and the skin editor go too (they're owned by this one, which
        // hides); the skin editor's last changes are saved as it goes.
        if self.settings_win.is_some() {
            self.deferred.push(Deferred::Settings(settingswin::Job::Close));
        }
        if self.skin_win.is_some() {
            self.deferred.push(Deferred::Skins(skinwin::Job::Close));
        }
        if self.sort_win.is_some() {
            self.deferred.push(Deferred::Sort(crate::sortwin::Job::Close));
        }
        // SAFETY: stops our own timers (fine if one isn't running).
        unsafe {
            for timer in [
                SAVE_TIMER,
                NOTE_TIMER,
                LOADING_TIMER,
                RETRY_TIMER,
                SHELL_MENU_TIMER,
                SLOW_CLICK_TIMER,
                BAR_REPEAT_TIMER,
                TIP_TIMER,
                crate::sidebar::BAR_REPEAT_TIMER,
                crate::sidebar::TIP_TIMER,
                crate::toolbar::TIP_TIMER,
                drag::DRAG_SCROLL_TIMER,
                drag::TAB_SWITCH_TIMER,
                drag::FOLDER_OPEN_TIMER,
            ] {
                let _ = KillTimer(Some(self.hwnd), timer);
            }
        }
        self.save_pending = false;
        if self.saving {
            self.save_soon_done();
        }
        // No looking for updates while hidden; an open prompt goes unanswered and comes back a
        // little after the window does.
        self.updates.hidden(self.hwnd);
        if updatewin::is_open() {
            self.updates.ask_again_when_shown();
            updatewin::close();
        }
        ANIMATING.with(|a| a.set(false));
        // The preview's full-size picture and the thumbnails go too: memory goes back to Windows.
        if self.side.preview_open() {
            self.side.set_preview(false);
            self.layout();
        }
        thumbs::clear();
        // ...and the renderer's copies of them now, not at the next frame (none is drawn while
        // hidden, so a big preview picture would otherwise stay in memory the whole time).
        self.renderer.drop_unused_pictures();
        // Files' own icons (.exe, .lnk, ...) go too; they're looked up again when shown.
        self.app.icons.forget_own_icons();
        self.renderer.drop_icon_copies();
        self.renderer.drop_backdrops();
        self.app.go_to_background();
        self.deferred.push(Deferred::Hide);
        log::line("closed to the background: still running (Ctrl+Q or the tray icon's Quit ends it)");
    }

    /// Back from the background (or shown for the first time after starting with Windows), with
    /// a folder from outside if one came.
    fn come_back(&mut self, open: Option<life::Target>) {
        life::left_background();
        self.app.back_from_background(open.as_ref(), self.ever_shown);
        self.deferred.push(Deferred::Front);
        // A check that came due while hidden runs a little later.
        self.updates.shown(self.hwnd);
    }

    // ------------------------------------------------------------ updates (update.rs, updatewin.rs)

    /// The Settings window shows what's new about updates (About).
    fn refresh_settings(&mut self) {
        if let Some(s) = self.settings_win.as_mut() {
            s.refresh();
        }
    }

    /// WM_APP_UPDATE: a check or an install is done, or the prompt was answered.
    fn update_message(&mut self, what: usize, detail: isize) {
        match what {
            update::CHECKED => {
                self.updates.checked(self.hwnd);
                self.refresh_settings();
                let asked = detail != 0;
                let Some((found, _)) = update::status().last else { return };
                if self.app.in_background() {
                    // A check that was under way when the window hid: nothing is timed while hidden,
                    // and a new version is asked about a little after the window is back.
                    self.updates.hidden(self.hwnd);
                    if matches!(found, update::Found::Newer(_)) {
                        self.updates.ask_again_when_shown();
                    }
                    return;
                }
                // "Update automatically": an automatic check puts a new version in place without asking
                // (once: a version already put in place isn't fetched again).
                // A version already put in place isn't asked about either: it opens next start (About
                // and the status bar say so).
                let placed = update::status().put_in_place;
                if let (update::Found::Newer(release), Some(v)) = (&found, &placed) {
                    if release.version == *v {
                        if asked && self.settings_win.is_none() {
                            let (said, _) = update::about(true, self.app.settings.check_for_updates);
                            // (One line on the status bar: "Last checked at" follows with a space.)
                            self.app.say(said.replace('\n', " "));
                            self.invalidate();
                        }
                        return;
                    }
                }
                // (Not while the update window is open from before: that one waits for its answer;
                // and not on a metered connection: there the prompt below asks first.)
                if update::install_quietly(asked, self.app.settings.update_automatically, update::status().metered, updatewin::is_open()) {
                    if let update::Found::Newer(release) = found {
                        {
                            log::line(&format!("update: putting {} in place automatically", release.version));
                            self.quiet_install = update::start_install(shell::Owner::new(self.hwnd), release, true);
                            self.refresh_settings();
                        }
                    }
                    return;
                }
                if update::should_prompt(&found, &self.app.settings, asked, update::now_seconds()) {
                    if let update::Found::Newer(release) = found {
                        if updatewin::open(self.hwnd, &self.app.theme, &release, &update::ours().to_string()) {
                            self.prompted = Some(release);
                        }
                    }
                } else if asked && self.settings_win.is_none() {
                    // Asked for, and the Settings window that asked is gone: the status bar says it.
                    let (said, _) = update::about(true, self.app.settings.check_for_updates);
                    self.app.say(said.replace('\n', " "));
                    self.invalidate();
                }
            }
            update::PEEKED => {
                // (An open update window already asks; a hidden Glint looks again once it's back.)
                if self.app.in_background() {
                    self.updates.ask_again_when_shown();
                } else if !updatewin::is_open() && self.app.settings.check_for_updates && update::start_check(shell::Owner::new(self.hwnd), &self.app.settings, false) {
                    self.refresh_settings();
                }
            }
            update::ANSWERED => {
                let Some(release) = self.prompted.clone() else { return };
                if detail == update::ANSWER_STOP {
                    log::line(&format!("update: installing {} stopped (the update window was closed)", release.version));
                    update::stop_install_now();
                    self.prompted = None;
                    return;
                }
                if detail == update::ANSWER_UPDATE {
                    log::line(&format!("update: installing {} (asked in the prompt)", release.version));
                    if !update::start_install(shell::Owner::new(self.hwnd), release, false) {
                        updatewin::problem("Glint is busy looking for updates right now. Try again in a moment.");
                    }
                    self.refresh_settings();
                } else {
                    // (A closed required fix remembers nothing: no "later" that would also hold
                    // back a newer ordinary release.)
                    if !release.required {
                        updatewin::remember_answer(detail, &release, &mut self.app.settings);
                    }
                    self.prompted = None;
                    if release.required {
                        // Its install failed and the prompt was closed: Glint stays usable, the
                        // status bar says the fix is still needed, and it's asked again at the next start.
                        self.app.update_needed = Some(release.version.clone());
                        self.invalidate();
                    }
                    if detail == update::ANSWER_OFF {
                        // Saved like any choice; checking by hand in Settings > About still works.
                        log::line("update: automatic checks turned off (in the prompt)");
                        self.app.say("Automatic updates are off. Turn them on again in Settings > About.");
                        self.refresh_settings();
                        self.invalidate();
                    }
                }
            }
            update::INSTALLED => {
                self.refresh_settings();
                if std::mem::take(&mut self.quiet_install) {
                    // Glint keeps running; the new version opens next time. A failure is in the log,
                    // and the next check tries again.
                    match (update::take_installed(), update::status().put_in_place) {
                        (Some(Ok(_)), Some(v)) => self.app.say(format!("Glint {v} is ready. It opens the next time Glint starts.")),
                        // (Why is too long for the status bar: Settings > About shows it.)
                        (Some(Err(_)), _) => self.app.say("Failed to update Glint automatically. Settings > About says why."),
                        _ => {}
                    }
                    self.invalidate();
                    return;
                }
                match update::take_installed() {
                    // Stopped by the person once it was already being put in place: it's there,
                    // but Glint doesn't quit now.
                    Some(Ok(_)) if update::stopped_by_person() => {
                        self.app.say("The update was already in place when it was stopped. The new Glint opens the next time Glint starts.");
                        self.invalidate();
                    }
                    Some(Ok(exe)) => {
                        // The new Glint opens the tabs open now: written now, even when nothing
                        // changed since the start (with "Home folder" the file may still hold an
                        // older session's tabs, which closing alone wouldn't write over).
                        if self.saving {
                            let s = self.snapshot();
                            settings::save_and_wait(s.clone(), EXIT_SAVE_WAIT);
                            self.last_saved = s;
                        }
                        // main.rs starts the new exe once the window is gone, hidden if Glint went
                        // to the background meanwhile.
                        update::restart_after_quit(exe, self.app.in_background());
                        self.quit();
                    }
                    Some(Err(why)) if why == update::STOPPED => {
                        self.app.say(update::STOPPED);
                        self.invalidate();
                    }
                    Some(Err(why)) => {
                        if updatewin::is_open() {
                            updatewin::problem(&why);
                        } else {
                            self.app.say(format!("Failed to update Glint: {}", sentence(&why)));
                            self.invalidate();
                        }
                    }
                    None => {}
                }
            }
            _ => {}
        }
    }

    /// WM_APP_LIFE: requests from the door (another glint.exe, the tray icon, Win+E).
    fn life_requests(&mut self) {
        // Once one of them has brought the window back, the others open their folders as on screen
        // (`ever_shown` changes only once it's shown, after this).
        let mut came_back = false;
        for r in life::take_requests() {
            log::line(&format!("request from outside: {r:?} (hidden: {})", self.app.in_background()));
            match r {
                Request::Open(open) => {
                    // A zip or 7z file opened from outside may have just been set to open in Glint
                    // ("Open with > Always"): it gets Windows' own zip icon.
                    if open.as_ref().is_some_and(|t| crate::archive::is_archive_name(&t.folder)) {
                        life::sync_zip_icon();
                    }
                    if !came_back && (self.app.in_background() || !self.ever_shown) {
                        self.come_back(open);
                        came_back = true;
                    } else {
                        if let Some(t) = &open {
                            self.app.open_from_outside(t);
                            self.app.settings_shown = false; // (its tab shows, not Settings')
                        }
                        self.deferred.push(Deferred::Front);
                    }
                }
                Request::Quit => self.quit(),
                Request::QuitIfHidden if self.app.in_background() => self.quit(),
                Request::QuitIfHidden => {}
            }
        }
        self.invalidate(); // a tab may have opened
    }

    /// Switches to the dark or light version of the skin (if it isn't already). False when the
    /// skin has none.
    fn set_dark(&mut self, dark: bool) -> bool {
        let done = dark == self.app.dark || self.app.set_dark(dark);
        self.sync_theme();
        done
    }

    /// The skin changed (picked, switched to light or dark, its text edited, its file changed): the
    /// window and the Settings window follow it.
    fn sync_theme(&mut self) {
        if self.theme_generation != self.app.theme_generation {
            self.apply_theme();
            self.invalidate();
            // Under Wine a frame shows only once the next one is drawn (ListView::wine_nudge): the
            // new look must not wait for the mouse (a skin edited in another window).
            if self.list.wine_nudge(self.now()) {
                ANIMATING.with(|a| a.set(true));
            }
        }
    }

    // ------------------------------------------------------------ remembering

    /// Everything settings.json should hold right now: the app's settings and tabs, the column
    /// widths and where the window is.
    fn snapshot(&self) -> Settings {
        let mut s = self.app.snapshot();
        // Rounded, so a column dragged to 163.333 DIPs doesn't fill the file with digits.
        s.column_width_map = self.list.column_widths().into_iter().map(|(k, w)| (k, (w * 10.0).round() / 10.0)).collect();
        let r = self.normal_rect;
        if r.right > r.left && r.bottom > r.top {
            s.bounds = Some([r.left, r.top, r.right - r.left, r.bottom - r.top]);
            s.bounds_dpi = self.normal_dpi;
        }
        s.maximized = self.maximized;
        if !self.main {
            // An extra window remembers only choices (settings.rs, `set_extra_window`).
            s.forget_window_state();
        }
        s
    }

    /// After a message: if something worth remembering changed, save a moment later (SAVE_TIMER),
    /// so a burst of changes - dragging a column, clicking through folders - is one write.
    fn note_changes(&mut self) {
        // A skin picked or changed (here, in the Settings window or the skin editor): follow it.
        self.sync_theme();
        // The Settings window shows a choice changed here (Ctrl+H, say).
        if let Some(s) = self.settings_win.as_mut() {
            s.watch(&self.app.settings);
        }
        // Workspaces are written at once: other Glint windows show them too.
        if self.saving && self.app.settings.workspaces != self.last_saved.workspaces {
            // SAFETY: stops our own timer (fine if it isn't running).
            unsafe {
                let _ = KillTimer(Some(self.hwnd), SAVE_TIMER);
            }
            self.save_soon_done();
        }
        if self.saving && !self.save_pending {
            // Comparing means copying all the settings: with input coming fast (a held key, the
            // wheel), it's left to the save timer, which compares once when it's due.
            let now = std::time::Instant::now();
            let compare = compare_now(self.compared_at, now);
            if compare {
                self.compared_at = Some(now);
            }
            if !compare || self.snapshot() != self.last_saved {
                // SAFETY: a timer on our own window.
                unsafe {
                    SetTimer(Some(self.hwnd), SAVE_TIMER, SAVE_DELAY_MS, None);
                }
                self.save_pending = true;
            }
        }
    }

    /// Whether something on screen lists the workspaces by their place, so none may come or go now.
    fn lists_workspaces(&self) -> bool {
        popup::is_open() || self.palette.is_open()
    }

    /// Looks whether another Glint window changed the workspaces - a little later while they're listed
    /// on screen.
    fn look_for_workspaces(&mut self) {
        if !self.saving {
            return;
        }
        if self.lists_workspaces() {
            // SAFETY: a timer on our own window.
            unsafe {
                SetTimer(Some(self.hwnd), WORKSPACES_TIMER, WORKSPACES_AGAIN_MS, None);
            }
        } else {
            settings::look_for_workspaces(self.hwnd);
        }
    }

    /// SAVE_TIMER: write the settings on a background thread.
    fn save_soon_done(&mut self) {
        self.save_pending = false;
        let s = self.snapshot();
        if s != self.last_saved && settings::save_in_background(s.clone()) {
            self.last_saved = s;
        }
    }

    /// The window is closing, or Windows is shutting down: write the settings now (waiting a little
    /// for the disk), since the process may end right after.
    fn save_before_exit(&mut self) {
        // SAFETY: stops our own timer (fine if it isn't running).
        unsafe {
            let _ = KillTimer(Some(self.hwnd), SAVE_TIMER);
        }
        self.save_pending = false;
        // Skin changes the skin editor hasn't saved yet go to the skin file worker now (main.rs
        // waits for it before the process ends).
        if let Some(s) = self.skin_win.as_mut() {
            s.save_now(&mut self.app);
        }
        self.app.skins.save_all();
        if !self.saving {
            return;
        }
        let s = self.snapshot();
        // (Also when the last save didn't reach the disk: something held the file.)
        if settings::needs_saving(&s, &self.last_saved) {
            settings::save_and_wait(s.clone(), EXIT_SAVE_WAIT);
            self.last_saved = s;
        }
    }

    /// The window moved or changed size: remember where it is when it's neither maximised nor
    /// minimised (an Aero-snapped window counts as its snapped place). A maximised window taken to
    /// another screen (Win+Shift+Arrow) takes the place Windows would put it back to on that
    /// screen, so the next start maximises it there.
    fn remember_normal_rect(&mut self) {
        let mut r = RECT::default();
        // SAFETY: plain queries on our own window and its screen, with valid out-structs.
        unsafe {
            if IsIconic(self.hwnd).as_bool() {
                return;
            }
            if !IsZoomed(self.hwnd).as_bool() {
                if GetWindowRect(self.hwnd, &mut r).is_ok() && r.right > r.left && r.bottom > r.top {
                    self.normal_rect = r;
                    self.normal_dpi = self.dpi;
                }
                return;
            }
            let here = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
            if MonitorFromRect(&self.normal_rect, MONITOR_DEFAULTTONEAREST) == here {
                return;
            }
            let mut place = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            if GetWindowPlacement(self.hwnd, &mut place).is_err() || !GetMonitorInfoW(here, &mut info).as_bool() {
                return;
            }
            // Windows keeps that place in "workspace" pixels, which start at the corner of the
            // screen's work area (past a taskbar at the top or on the left).
            let (dx, dy) = (info.rcWork.left - info.rcMonitor.left, info.rcWork.top - info.rcMonitor.top);
            let n = place.rcNormalPosition;
            r = RECT { left: n.left + dx, top: n.top + dy, right: n.right + dx, bottom: n.bottom + dy };
            if r.right > r.left && r.bottom > r.top && MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST) == here {
                self.normal_rect = r;
                // Its size is what un-maximising gives there: at that screen's scale.
                let (mut dpi, mut dpi_y) = (0u32, 0u32);
                self.normal_dpi = if GetDpiForMonitor(here, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y).is_ok() && dpi >= 96 { dpi } else { self.dpi };
            }
        }
    }

    fn menu_picked(&mut self, part: Part, tag: u32, item: u32) {
        let ctx = self.ctx();
        let effect = self.with_part(part, |c, app| c.menu_pick(&ctx, tag, item, app));
        self.apply(part, effect);
        // A pick that asked a question itself (the Recycle Bin's Delete permanently, say).
        self.keyboard_to_question();
        self.invalidate();
    }

    // ------------------------------------------------------------ painting

    fn paint(&mut self) {
        let frame_start = Instant::now();
        // The first frame takes much longer than the others: where its time goes, for the timing log.
        let mut marks = log::Marks::new(self.frame_log || (self.first_frame && log::timing_on()));
        let ctx = self.ctx();
        // Take in finished folder reads first, so a frame never shows stale data needlessly.
        if self.app.receive() {
            self.drag_listing_changed(); // rows may have moved under something being dragged
        }
        marks.mark("receive");
        self.sync_theme();
        self.app.icons.begin_frame();
        // A new generation for the thumbnails: what isn't asked for again in this frame or the next
        // isn't on screen any more (thumbs.rs).
        self.follow_split();
        thumbs::begin_frame();
        let mut more = false;
        for part in self.parts_on() {
            more |= self.with_part(part, |c, app| c.tick(ctx.now, app));
        }
        if self.palette.is_open() && (self.app.question.is_some() || self.app.form.is_some()) {
            self.palette.close(self.hwnd);
        }
        if self.app.question.is_some() || self.app.form.is_some() || self.palette.is_open() || self.app.on_settings() {
            self.ring.close();
        }
        self.ring.keep_to(self.app.tab().id, &self.app.tab().path);
        marks.mark("theme and ticks");
        let shown = self.renderer.begin() && {
            marks.mark("begin (render target)");
            let (dragging_edge, edge_hover) = (self.sidebar_drag.is_some(), self.edge_hover);
            let Window { renderer, app, titlebar, toolbar, sidebar, files: file_buttons, list, list2, split_strips, split_area, status, side, ask, form, queue, palette, ring, hwnd, size: client, maximized, .. } = self;
            // (7's panes are parted by thin pale lines: all that shows of the window there.)
            let seven = app.theme.era == crate::theme::Era::Win7;
            let all = Rect::new(0.0, 0.0, client.0, client.1);
            let theme = &app.theme;
            // (In split view each half's folder name is the top of its panel.)
            let with_strip = |b: Rect, strip: Rect| if strip.h > 0.0 { Rect::new(b.x, strip.y, b.w, b.bottom() - strip.y) } else { b };
            let under = if seven { crate::theme::Color::hex(0xd5dfe5) } else { theme.window };
            let plain = |renderer: &mut Renderer| {
                renderer.clear(under);
                if theme.window_paint.gradient().is_some() && !seven {
                    // A shaded background (in the gaps between the panels).
                    renderer.fill_paint(all, 0.0, &theme.window_paint);
                }
            };
            // (For the waves without a picture behind them: waves.rs.)
            let own = app.split_index().is_some();
            let mut panels = vec![with_strip(list.rect(), if own { split_strips[0] } else { file_buttons.rect() })];
            if own {
                panels.extend([with_strip(list2.rect(), split_strips[1]), file_buttons.rect()]);
            }
            panels.push(side.pane_rect());
            let parts = crate::skin::waves::Parts {
                title: titlebar.rect(),
                toolbar: toolbar.rect(),
                sidebar: app.settings.show_sidebar.then(|| sidebar.rect()),
                panels: &panels,
                status: app.settings.show_status_bar.then(|| status.rect()),
                active: ctx.active,
            };
            if theme.wallpaper_behind() {
                // wallpaper-area: window - the list's background and the picture over it lie
                // behind everything; the bars and panels are see-through over them (Theme::through).
                let wall = crate::list::Wallpaper::of(theme, all, ctx.scale);
                let draw = |renderer: &mut Renderer| {
                    plain(renderer);
                    renderer.fill_paint(all, 0.0, &theme.panel_paint);
                    wall.as_ref().is_none_or(|w| w.paint(renderer, theme, all))
                };
                // (The processor keeps a copy of all of it, software.rs.)
                match &wall {
                    Some(w) => renderer.backdrop(all, || format!("window {seven} {under:?} {:?} {:?} {}", theme.window_paint, theme.panel_paint, w.key(theme, all)), draw),
                    None => {
                        draw(renderer);
                    }
                }
            } else {
                plain(renderer);
                if theme.sees_behind() {
                    crate::skin::waves::paint_under(renderer, theme, &parts);
                }
            }
            // The skin's waves (waves.rs), over the background and the wallpaper.
            if app.theme.waves.mode != crate::theme::WaveMode::None {
                // SAFETY: a plain query on our own window.
                let up = unsafe { !IsIconic(*hwnd).as_bool() };
                let moving = up && crate::skin::waves::moving(&app.theme.waves, crate::preview::wallgif::in_front());
                let drift = crate::skin::waves::advance(ctx.now, moving);
                crate::skin::waves::paint(renderer, &app.theme.waves, Rect::new(0.0, 0.0, client.0, client.1), drift);
                if !app.theme.wallpaper_behind() {
                    crate::skin::waves::cover_gaps(renderer, &app.theme, all, &parts);
                }
            } else {
                crate::skin::waves::forget(renderer);
            }
            marks.mark("clear");
            // (An older-Windows skin over a wallpaper behind the window: its bars see-through.)
            // Each part as see-through as the skin says for it (Theme::see).
            use crate::theme::Place;
            let place = |renderer: &mut Renderer, theme: &crate::theme::Theme, p: Place| {
                theme.set_place(p);
                renderer.set_fade(theme.bar_fade());
            };
            place(renderer, &app.theme, Place::Title);
            titlebar.paint(renderer, &app.theme, app, &ctx);
            marks.mark("title bar");
            place(renderer, &app.theme, Place::Toolbar);
            toolbar.paint(renderer, &app.theme, app, &ctx);
            titlebar.join_toolbar(renderer, &app.theme, app);
            marks.mark("toolbar");
            // The skin's panel-radius: the panels' corners are round (each drawn inside its shape).
            let round = app.theme.panel_corner();
            place(renderer, &app.theme, Place::Sidebar);
            if app.settings.show_sidebar {
                if round > 0.0 {
                    renderer.push_round_clip(sidebar.rect(), round);
                }
                sidebar.paint(renderer, &app.theme, app, &ctx);
                if round > 0.0 {
                    renderer.pop_round_clip();
                }
            }
            marks.mark("sidebar");
            place(renderer, &app.theme, Place::List);
            // (The file buttons and the list are one panel; in split view the buttons have their own.)
            let row = file_buttons.rect();
            let own = app.split_index().is_some();
            let mut panel = if own { with_strip(list.rect(), split_strips[0]) } else { list.rect() };
            let panel2 = with_strip(list2.rect(), split_strips[1]);
            if row.h > 0.0 {
                if !own {
                    panel = Rect::new(row.x, row.y, row.w, panel.bottom() - row.y);
                }
                if round > 0.0 {
                    renderer.push_round_clip(if own { row } else { panel }, round);
                }
                file_buttons.paint(renderer, &app.theme, app, &ctx);
                if round > 0.0 {
                    renderer.pop_round_clip();
                }
            }
            if round > 0.0 {
                renderer.push_round_clip(panel, round);
            }
            list.paint(renderer, &app.theme, app, &ctx);
            if round > 0.0 {
                renderer.pop_round_clip();
            }
            marks.mark("list");
            if let Some(other) = app.split_index() {
                // Split view: the other half shows its own tab; a line in the skin's colour across
                // the top of the half Glint works in.
                let keep = std::mem::replace(&mut app.active, other);
                if round > 0.0 {
                    renderer.push_round_clip(panel2, round);
                }
                list2.paint(renderer, &app.theme, app, &ctx);
                if round > 0.0 {
                    renderer.pop_round_clip();
                }
                app.active = keep;
                // Each half's folder name over it; the half Glint works in has the skin's colour.
                for (strip, i, mine, whole) in [(split_strips[0], app.active, true, panel), (split_strips[1], other, false, panel2)] {
                    let t = &app.theme;
                    if round > 0.0 {
                        renderer.push_round_clip(whole, round);
                    }
                    renderer.fill_paint(strip, 0.0, &t.through(&crate::theme::Paint::Flat(t.panel)));
                    renderer.fill_rect(Rect::new(strip.x, strip.bottom() - 2.0, strip.w, 2.0), if mine { t.accent } else { t.line });
                    let style = if mine { TextStyle::new(t.text_strong).bold() } else { TextStyle::new(t.muted) };
                    let name = app.display_name(&app.tabs[i].path);
                    renderer.text(&name, Rect::new(strip.x + 8.0, strip.y, (strip.w - 16.0).max(0.0), strip.h - 2.0), &style);
                    if round > 0.0 {
                        renderer.pop_round_clip();
                    }
                }
            }
            let pane = side.pane_rect();
            place(renderer, &app.theme, Place::Details);
            if round > 0.0 && pane.w > 0.0 {
                renderer.push_round_clip(pane, round);
            }
            side.paint(renderer, &app.theme, app, &ctx);
            if round > 0.0 && pane.w > 0.0 {
                renderer.pop_round_clip();
            }
            marks.mark("details panel");
            // The skin's panel-border: a thin edge round the files and the panel on the right.
            if app.theme.panel_border.a > 0.0 {
                let mut boxes = vec![panel, pane];
                if own {
                    boxes.extend([panel2, row]);
                }
                for b in boxes.into_iter().filter(|b| b.w > 1.0 && b.h > 1.0) {
                    let edge = Rect::new(renderer.snap(b.x), renderer.snap(b.y), renderer.snap(b.right()) - renderer.snap(b.x), renderer.snap(b.bottom()) - renderer.snap(b.y));
                    renderer.stroke_round_rect(edge.inset(0.5, 0.5), (round - 0.5).max(0.0), 1.0, app.theme.panel_border);
                }
            }
            // The sidebar's edge, under the mouse or dragged: a line down the gap (as rightpane.rs's).
            if app.settings.show_sidebar && (dragging_edge || edge_hover) {
                let gap = app.theme.gap();
                let w = if dragging_edge { 2.0 } else { 1.0 };
                let side = sidebar.rect();
                let line = Rect::new(renderer.snap(split_area.x - gap / 2.0 - w / 2.0), side.y, w, side.h);
                renderer.fill_rect(line, if dragging_edge { app.theme.accent } else { app.theme.scroll_thumb_hover });
            }
            // The copy queue's list: over the bottom right of the files (in split view, of both).
            let files = match app.split_index() {
                Some(_) => { let (a, b) = (list.rect(), list2.rect()); if a.x > b.x { a } else { b } }
                None => list.rect(),
            };
            place(renderer, &app.theme, Place::Other);
            renderer.set_fade(1.0);
            queue.paint(renderer, &app.theme, files);
            place(renderer, &app.theme, Place::Status);
            if app.settings.show_status_bar {
                status.paint(renderer, &app.theme, app, &ctx);
            } else {
                // Without the status bar, its notes ("Path copied") show at the bottom of the list.
                crate::status::paint_note(renderer, &app.theme, app, list.rect());
            }
            app.theme.set_place(Place::Other);
            renderer.set_fade(1.0);
            let b = frame::classic_border(&app.theme, *maximized);
            // A cut name's whole name in the sidebar: over everything, so it can reach over the list.
            if app.settings.show_sidebar && app.question.is_none() && app.form.is_none() {
                let top = b + app.theme.title_h() + app.theme.toolbar_h();
                sidebar.paint_tip(renderer, &app.theme, Rect::new(b, top, (client.0 - 2.0 * b).max(0.0), (client.1 - top - b).max(0.0)));
            }
            // SORT and VIEW showing only icons: the word of the one the mouse rests on.
            if app.question.is_none() && app.form.is_none() {
                let inside = Rect::new(b, b, (client.0 - 2.0 * b).max(0.0), (client.1 - 2.0 * b).max(0.0));
                toolbar.paint_tip(renderer, &app.theme, inside);
                file_buttons.paint_tip(renderer, &app.theme, inside);
            }
            if let Some(q) = &app.question {
                // Over everything below the toolbar (see ask.rs for why not the toolbar too).
                let top = b + app.theme.title_h() + app.theme.toolbar_h();
                ask.paint(renderer, &app.theme, q, Rect::new(b, top, (client.0 - 2.0 * b).max(0.0), (client.1 - top - b).max(0.0)));
            } else if let Some(f) = &app.form {
                let top = b + app.theme.title_h() + app.theme.toolbar_h();
                let preview = app.form_preview(&form.values());
                let area = Rect::new(b, top, (client.0 - 2.0 * b).max(0.0), (client.1 - top - b).max(0.0));
                form.paint(renderer, &app.theme, *hwnd, ctx.scale, f, &preview, area);
            } else {
                // The command box: at the top of the files (both halves in split view).
                palette.paint(renderer, &app.theme, ctx.scale, client.0, *split_area);
                ring.paint(renderer, &app.theme);
            }
            if b > 0.0 {
                frame::paint_classic_border(renderer, &app.theme, Rect::new(0.0, 0.0, client.0, client.1));
            }
            marks.mark("the rest");
            let shown = renderer.end() == FrameResult::Shown;
            marks.mark("end (EndDraw, present)");
            shown
        };
        if shown {
            self.failed_frames = 0;
        } else {
            // The device was lost (the render target is made again next frame) or none could be made.
            // Try again at once a few times, then only now and then, so a long driver reset doesn't
            // keep a CPU core busy.
            self.failed_frames += 1;
            if self.failed_frames == 1 {
                log::line("a frame couldn't be drawn (graphics device lost or busy); trying again");
            }
            if self.failed_frames <= FAST_RETRIES {
                more = true;
            } else {
                // SAFETY: a timer on our own window; setting it again just moves it.
                unsafe {
                    SetTimer(Some(self.hwnd), RETRY_TIMER, RETRY_MS, None);
                }
            }
        }
        if self.frame_log {
            // Processor time of all of Glint's threads (Direct2D's own draw too) since the frame
            // before: add up the lines of a scroll. Windows counts it in steps of about 16 ms, so
            // only sums say much.
            let used = processor_time();
            let since = used.zip(self.cpu_at_frame).map_or(0.0, |(now, then)| (now - then).max(0.0));
            self.cpu_at_frame = used;
            log::line(&format!(
                "frame: {:.1} ms (drawing and handing it to the screen); {}; waited for the screen {:.1}; processor time since the frame before {since:.1} ms",
                frame_start.elapsed().as_secs_f64() * 1000.0,
                marks.summary(),
                self.renderer.waited().as_secs_f64() * 1000.0,
            ));
        }
        ANIMATING.with(|a| a.set(more));
        // Settings and the skin editor have the same wallpaper and waves behind them: they follow.
        let behind = (self.renderer.wallpaper_drawn(), if self.app.theme.waves.mode == crate::theme::WaveMode::None { 0.0 } else { crate::skin::waves::drift() });
        let settings = self.settings_win.as_mut().is_some_and(|s| s.behind_changed(behind.0, behind.1));
        let skins = self.skin_win.as_mut().is_some_and(|s| s.behind_changed(behind.0, behind.1));
        crate::render::set_wallpaper_twice(settings || skins);
        if let Some(left) = self.app.note_time_left() {
            // Paint once more when the note runs out (a one-off timer: no CPU while waiting).
            // SAFETY: a timer on our own window; setting it again just moves it.
            unsafe {
                SetTimer(Some(self.hwnd), NOTE_TIMER, left.as_millis() as u32 + 30, None);
            }
        }
        // An animated GIF wallpaper: paint again for its next frame - only while Glint is in front
        // (wallgif.rs pauses it otherwise) and this window isn't minimised.
        // SAFETY: a query and a timer on our own window; setting the timer again just moves it.
        unsafe {
            let up = !IsIconic(self.hwnd).as_bool();
            if let Some(ms) = crate::preview::wallgif::wake_in().filter(|_| up) {
                SetTimer(Some(self.hwnd), WALL_TIMER, ms, None);
            }
            // (Moving waves too: their next frame.)
            if up && crate::skin::waves::moving(&self.app.theme.waves, crate::preview::wallgif::in_front()) {
                crate::skin::waves::ask_next_frame(self.hwnd);
            }
        }
        // Just after midnight the date groups move on (setting the timer again just moves it). A
        // window hidden over midnight (no timer while it wasn't painted) catches up here.
        if self.app.new_day() {
            more = true;
        }
        // SAFETY: a timer on our own window.
        unsafe {
            SetTimer(Some(self.hwnd), DAY_TIMER, self.app.ms_until_new_day(), None);
        }
        if let Some(left) = self.app.tab().waiting_long_in().filter(|d| !d.is_zero()) {
            // A folder on its way: paint again when the list should switch to "Loading…".
            // SAFETY: as above.
            unsafe {
                SetTimer(Some(self.hwnd), LOADING_TIMER, left.as_millis() as u32 + 10, None);
            }
        }
        if more {
            self.invalidate();
        }
        if self.first_frame && shown {
            self.first_frame = false;
            let ms = ms_since_process_start();
            // Started hidden with Windows: the time since the process began says nothing.
            if !self.started_hidden {
                self.app.startup_ms = ms;
            }
            let shown = self.app.tab().loading.is_none();
            log::line(&format!(
                "first frame on screen {:.1} ms after process start ({:.1} ms after main() began, this frame took {:.1} ms); files on it: {}; {}",
                ms.unwrap_or(-1.0),
                self.now() * 1000.0,
                (self.now() - ctx.now) * 1000.0,
                if shown { "yes" } else { "not yet" },
                crate::status::memory_report()
            ));
            log::line(&format!("first frame, ms per step: {}; graphics warm-up: {}", marks.summary(), crate::render::warm_up_report()));
            crate::render::warm_up_done();
            self.app.git_start();
            self.warm_shell_menu();
            self.invalidate(); // once more, so the status bar shows the start-up time
        }
        if self.bench && self.app.tab().loading.is_none() && self.app.startup_ms.is_some() {
            self.bench = false;
            log::line(&format!(
                "bench: all shown {:.1} ms after process start; {}",
                ms_since_process_start().unwrap_or(-1.0),
                crate::status::memory_report()
            ));
            // SAFETY: posting to our own window.
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(Some(self.hwnd), WM_APP_BENCH_DONE, WPARAM(0), LPARAM(0));
            }
        }
    }

    // ------------------------------------------------------------ mouse

    fn client_point(&self, lparam: LPARAM, screen: bool) -> Point {
        let mut pt = point_from(lparam);
        if screen {
            // SAFETY: converts in place for our own window.
            unsafe {
                let _ = ScreenToClient(self.hwnd, &mut pt);
            }
        }
        let s = self.scale();
        Point::new(pt.x as f32 / s, pt.y as f32 / s)
    }

    fn track_leave(&mut self, nonclient: bool) {
        if (nonclient && self.tracking_nc) || (!nonclient && self.tracking) {
            return;
        }
        let mut tme = TRACKMOUSEEVENT {
            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: if nonclient { TME_LEAVE | TME_NONCLIENT } else { TME_LEAVE },
            hwndTrack: self.hwnd,
            dwHoverTime: 0,
        };
        // SAFETY: valid struct for our own window.
        if unsafe { TrackMouseEvent(&mut tme) }.is_ok() {
            if nonclient {
                self.tracking_nc = true;
            } else {
                self.tracking = true;
            }
        }
    }

    /// While a question is open: whether it has been drawn yet, so input may answer it (ask.rs).
    fn question_shown(&self) -> bool {
        self.app.question.as_ref().is_some_and(|q| self.ask.shown(q.id))
    }

    fn mouse_move(&mut self, p: Point) {
        self.last_mouse = p;
        if self.ring.is_open() && self.capture.is_none() {
            if self.ring.point_at(Some(p)) {
                self.invalidate();
            }
            return;
        }
        if self.split_drag {
            let a = self.split_area;
            if a.w > 0.0 {
                self.app.settings.split_ratio = ((p.x - a.x) / a.w).clamp(0.2, 0.8);
                self.layout();
                self.invalidate();
            }
            return;
        }
        if let Some(from) = self.sidebar_drag {
            self.drag_sidebar(p.x, from);
            return;
        }
        let over = self.over_sidebar_edge(p);
        if over != self.edge_hover {
            self.edge_hover = over;
            self.invalidate();
        }
        if self.app.question.is_some() && self.capture.is_none() {
            if !self.question_shown() {
                return;
            }
            let a = self.ask.mouse_move(p);
            self.answered(a);
            return;
        }
        if self.app.form.is_some() && self.capture.is_none() {
            if self.form_shown() {
                let a = self.form.mouse_move(p);
                self.form_answered(a);
            }
            return;
        }
        if self.palette.is_open() && self.capture.is_none() {
            let c = self.palette.mouse_move(p);
            self.palette_chose(c);
            return;
        }
        if self.queue.mouse_move(p) {
            self.invalidate();
        }
        if self.capture.is_none() && self.queue.contains(p) {
            return;
        }
        let e = MouseEvent { pos: p, button: MouseButton::Left, mods: mods(), wheel: 0.0 };
        let ctx = self.ctx();
        let target = self.capture.or_else(|| self.part_at(p));
        if self.capture.is_none() && target != self.hover {
            if let Some(old) = self.hover {
                let effect = self.with_part(old, |c, app| c.mouse_leave(&ctx, app));
                self.apply(old, effect);
            }
            self.hover = target;
        }
        if let Some(part) = target {
            let effect = self.with_part(part, |c, app| c.mouse_move(&ctx, &e, app));
            self.apply(part, effect);
        }
    }

    /// Whether the mouse at `p` would take the sidebar's edge (nothing lies over it there).
    fn over_sidebar_edge(&self, p: Point) -> bool {
        self.sidebar_edge.contains(p)
            && self.capture.is_none()
            && self.app.question.is_none()
            && self.app.form.is_none()
            && !self.palette.is_open()
            && !self.queue.contains(p)
    }

    fn mouse_leave(&mut self) {
        if self.ring.point_at(None) {
            self.invalidate();
        }
        if self.capture.is_some() {
            return;
        }
        if std::mem::take(&mut self.edge_hover) {
            self.invalidate();
        }
        if let Some(old) = self.hover.take() {
            let ctx = self.ctx();
            let effect = self.with_part(old, |c, app| c.mouse_leave(&ctx, app));
            self.apply(old, effect);
        }
    }

    fn mouse_down(&mut self, p: Point, button: MouseButton, double: bool) {
        // (A press the ring took whose coming up was outside the window: it's over.)
        self.ring_took = None;
        self.last_mouse = p;
        if self.ring.is_open() {
            // Left or middle on a slice converts; any other click only puts the ring away.
            let picked = if button == MouseButton::Right { None } else { self.ring.click(p) };
            self.ring.close();
            self.ring_took = Some(button);
            if let Some((paths, to)) = picked {
                self.run_command(Command::ConvertFiles(paths, to));
            }
            return self.invalidate();
        }
        if self.app.question.is_some() {
            // The question box takes every click; one beside it answers "no".
            let a = if button == MouseButton::Left && self.question_shown() { self.ask.mouse_down(p) } else { Answer::Nothing };
            self.answered(a);
            return;
        }
        if self.app.form.is_some() {
            let a = if button == MouseButton::Left && self.form_shown() { self.form.mouse_down(p) } else { Answer::Nothing };
            self.form_answered(a);
            if self.form.dragging() {
                // Its list's scroll bar is held: the mouse stays ours until the button comes up,
                // wherever that is.
                // SAFETY: capturing the mouse for our own window.
                unsafe {
                    SetCapture(self.hwnd);
                }
            }
            return;
        }
        if self.palette.is_open() {
            // A click on a row runs it; one outside closes the box (and does nothing else).
            let c = self.palette.mouse_down(p, button == MouseButton::Left);
            self.palette_chose(c);
            return;
        }
        if self.queue.contains(p) {
            if button == MouseButton::Left {
                self.queue.click(p);
                self.invalidate();
            }
            return;
        }
        if button == MouseButton::Left && self.over_sidebar_edge(p) {
            // The sidebar's edge: drag it to change its width; a double-click goes back to the skin's.
            if double {
                self.app.settings.sidebar_own_width = 0.0;
                self.layout();
            } else {
                self.sidebar_drag = Some((p.x, self.sidebar.rect().w - self.sidebar_reach(self.app.theme.gap())));
                // SAFETY: capturing the mouse for our own window.
                unsafe {
                    SetCapture(self.hwnd);
                }
            }
            self.invalidate();
            return;
        }
        if self.app.split_index().is_some() && button == MouseButton::Left {
            if self.split_divider.contains(p) {
                // The line between the halves: drag it to share the room; a double-click evens them.
                if double {
                    self.app.settings.split_ratio = 0.5;
                    self.layout();
                    self.invalidate();
                } else {
                    self.split_drag = true;
                    // SAFETY: capturing the mouse for our own window.
                    unsafe {
                        SetCapture(self.hwnd);
                    }
                }
                return;
            }
            if self.split_strips[1].contains(p) {
                self.app.run(Command::OtherPane);
                self.follow_split();
                self.invalidate();
                return;
            }
        }
        let Some(mut part) = self.part_at(p) else { return };
        self.drop_pending_menu();
        if part == Part::List2 {
            // A click in split view's other half: Glint works there now (and the click goes on).
            self.app.run(Command::OtherPane);
            self.follow_split();
            self.hover = None;
            part = Part::List;
        }
        // Clicking our own drawing takes the keyboard back from a text box.
        // SAFETY: focus queries/changes on our own windows.
        unsafe {
            if GetFocus() != self.hwnd {
                crate::frame::testhide::focus(self.hwnd);
            }
            SetCapture(self.hwnd);
        }
        self.capture = Some(part);
        let e = MouseEvent { pos: p, button, mods: mods(), wheel: 0.0 };
        let ctx = self.ctx();
        let effect = self.with_part(part, |c, app| c.mouse_down(&ctx, &e, app));
        self.apply(part, effect);
        if double {
            let effect = self.with_part(part, |c, app| c.double_click(&ctx, &e, app));
            self.apply(part, effect);
        }
    }

    fn mouse_up(&mut self, p: Point, button: MouseButton) {
        self.last_mouse = p;
        if self.ring_took.take() == Some(button) {
            return;
        }
        if self.split_drag || self.sidebar_drag.is_some() {
            self.split_drag = false;
            if self.sidebar_drag.take().is_some() {
                self.invalidate();
            }
            // SAFETY: releasing our own capture.
            unsafe {
                let _ = ReleaseCapture();
            }
            return;
        }
        if self.app.question.is_some() && self.capture.is_none() {
            let a = if button == MouseButton::Left && self.question_shown() { self.ask.mouse_up(p) } else { Answer::Nothing };
            self.answered(a);
            return;
        }
        if self.app.form.is_some() && self.capture.is_none() {
            let held = self.form.dragging();
            let a = if button == MouseButton::Left && self.form_shown() { self.form.mouse_up(p) } else { Answer::Nothing };
            self.form_answered(a);
            if held && !self.form.dragging() {
                // SAFETY: releasing our own capture.
                unsafe {
                    let _ = ReleaseCapture();
                }
            }
            return;
        }
        if (self.palette.is_open() || self.ring.is_open()) && self.capture.is_none() {
            return;
        }
        let target = self.capture.take().or_else(|| self.part_at(p));
        // SAFETY: releasing our own capture.
        unsafe {
            let _ = ReleaseCapture();
        }
        if let Some(part) = target {
            let e = MouseEvent { pos: p, button, mods: mods(), wheel: 0.0 };
            let ctx = self.ctx();
            let effect = self.with_part(part, |c, app| c.mouse_up(&ctx, &e, app));
            self.apply(part, effect);
        }
        // The pointer may now be over another part.
        let now_over = self.part_at(p);
        if now_over != self.hover {
            self.mouse_move(p);
        }
    }

    fn wheel(&mut self, p: Point, notches: f32) {
        // Nothing scrolls under the ring.
        if self.ring.is_open() {
            return;
        }
        // The command box's guide scrolls; nothing else does while the box is open.
        if self.palette.is_open() {
            let c = self.palette.wheel(p, notches);
            return self.palette_chose(c);
        }
        // A form's preview list scrolls (renaming many); nothing behind a form or question does.
        if self.app.form.is_some() && self.form_shown() {
            let a = self.form.wheel(p, notches);
            return self.form_answered(a);
        }
        if self.app.question.is_some() || self.app.form.is_some() {
            return;
        }
        let Some(part) = self.part_at(p) else { return };
        let e = MouseEvent { pos: p, button: MouseButton::Middle, mods: mods(), wheel: notches };
        let ctx = self.ctx();
        let effect = self.with_part(part, |c, app| c.wheel(&ctx, &e, app));
        self.apply(part, effect);
    }

    fn cursor(&self, p: Point) -> CursorKind {
        if self.split_drag || (self.capture.is_none() && !self.app.on_settings() && self.app.split_index().is_some() && self.split_divider.contains(p)) {
            return CursorKind::SizeWE;
        }
        if self.sidebar_drag.is_some() || self.over_sidebar_edge(p) {
            return CursorKind::SizeWE;
        }
        if self.capture.is_none() && (self.palette.contains(p) || self.ring.is_open()) {
            return CursorKind::Arrow;
        }
        let part = self.capture.or_else(|| self.part_at(p));
        match part {
            Some(Part::Title) => self.titlebar.cursor(p, &self.app),
            Some(Part::Toolbar) => self.toolbar.cursor(p, &self.app),
            Some(Part::Sidebar) => self.sidebar.cursor(p, &self.app),
            Some(Part::List) => self.list.cursor(p, &self.app),
            Some(Part::Files | Part::List2) => CursorKind::Arrow,
            Some(Part::Status) => self.status.cursor(p, &self.app),
            Some(Part::Side) => self.side.cursor(p, &self.app),
            None => CursorKind::Arrow,
        }
    }

    // ------------------------------------------------------------ keyboard

    /// Window-wide shortcuts first; everything else goes to the file list. `repeat`: the key is
    /// held down and this is Windows repeating it.
    fn key_down(&mut self, vk: u16, m: Mods, repeat: bool) -> bool {
        // Esc puts the ring away and does nothing else; another key puts it away and works as
        // usual. (Shift, Ctrl or Alt alone leaves it.)
        let modifier = [VK_SHIFT, VK_CONTROL, VK_MENU].iter().any(|k| vk == k.0);
        if !modifier && self.ring.close() {
            self.invalidate();
            if vk == VK_ESCAPE.0 {
                return true;
            }
        }
        if self.app.question.is_some() {
            if m.alt {
                return false; // Alt+F4 and friends still reach Windows
            }
            if repeat || !self.question_shown() {
                // A key still held from before the question opened (Enter held a moment too long in
                // the name box that asked it, say), or one pressed before it was even drawn, must
                // not answer it.
                return true;
            }
            let a = self.ask.key(vk);
            self.answered(a);
            return true;
        }
        if self.app.form.is_some() {
            if m.alt {
                return false;
            }
            if !repeat && self.form_shown() {
                let a = self.form.key(vk);
                self.form_answered(a);
            }
            return true;
        }
        if self.palette.is_open() {
            // Its own shortcut, as the person has it, closes it again.
            let map = KeyMap::of_settings(&self.app.settings);
            let closes = map.find(pressed_chord(vk, m, &map)) == Some(Action::CommandBox);
            if m.alt && !closes {
                return false;
            }
            let c = if closes { crate::menu::commandbox::Choice::Close } else { self.palette.key(vk, m) };
            self.palette_chose(c);
            return true;
        }
        if self.app.on_settings() {
            return self.settings_key(vk, m);
        }
        let key = |k: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY| vk == k.0;
        // Shift, Ctrl or Alt on its own does nothing, so it leaves a right-click menu that waits for
        // Windows' items alone (Shift held for Shift+right-click keeps coming, repeated by Windows).
        if !(key(VK_SHIFT) || key(VK_CONTROL) || key(VK_MENU)) {
            self.drop_pending_menu();
        }
        // AltGr (the right Alt on German, Polish... keyboards) comes as Ctrl+Alt: AltGr+Q is @, not
        // Ctrl+Q. So the Ctrl shortcuts want Ctrl without Alt, and the Alt+letter ones Alt without Ctrl
        // (the key map only takes a shortcut's exact keys).
        let ctrl = m.ctrl && !m.alt;
        // The shortcuts, as the person has them (keymap.rs, Settings > Keyboard shortcuts).
        let map = KeyMap::of_settings(&self.app.settings);
        // (Ctrl+\ is whichever key types "\" on this keyboard, while Split view has its default.)
        let pressed = pressed_chord(vk, m, &map);
        let found = map.find(pressed);
        if found == Some(Action::CommandBox) {
            // The command box (commandbox.rs).
            self.palette.open(self.hwnd, &self.app);
            self.invalidate();
            return true;
        }
        let path = || self.app.tab().path.clone();
        // The file list's shortcuts are its own (below).
        let cmd = match found.filter(|a| !a.in_list()) {
            Some(Action::LightDarkMode) => Some(Command::ToggleTheme),
            // Disk space for the drive on screen (diskpage.rs).
            Some(Action::DiskSpace) => Some(Command::DiskSpace(None)),
            Some(Action::ReopenClosedTab) => Some(Command::ReopenClosedTab),
            Some(Action::HiddenFiles) => Some(Command::ToggleHidden),
            // Pin the folder on screen to the sidebar, or unpin it.
            Some(Action::PinToSidebar) => Some(Command::TogglePin(path())),
            Some(Action::NewTab) => Some(Command::NewTab),
            Some(Action::CloseTab) => Some(Command::CloseTab(self.app.active)),
            Some(Action::NewWindow) => Some(Command::NewWindow),
            Some(Action::ExitGlint) => Some(Command::Quit),
            Some(Action::NextTab) => Some(Command::NextTab),
            Some(Action::PreviousTab) => Some(Command::PrevTab),
            Some(Action::TypePath) => Some(Command::EditPath),
            Some(Action::SplitView) => Some(Command::ToggleSplit),
            Some(Action::SwitchPane) if self.app.split.is_some() => Some(Command::OtherPane),
            // The filter searches subfolders too (or not any more).
            Some(Action::SearchSubfolders) => Some(Command::ToggleSubfolders),
            Some(Action::SearchBar) => Some(Command::FocusFilter),
            Some(Action::Sidebar) => Some(Command::ToggleSidebar),
            Some(Action::Refresh) => Some(Command::Refresh),
            Some(Action::Up) => Some(Command::Up),
            Some(Action::Back) => Some(Command::Back),
            Some(Action::Forward) => Some(Command::Forward),
            Some(Action::Properties) => Some(Command::Properties),
            Some(Action::Settings) => Some(Command::OpenSettings(None)),
            // A terminal in the folder on screen.
            Some(Action::OpenInTerminal) => Some(Command::OpenTerminal(path())),
            // The details panel on the right of the list (rightpane.rs).
            Some(Action::DetailsPanel) => Some(Command::ToggleDetails),
            // The preview, unless its key is Space and Space is part of a name being typed to jump to it.
            Some(Action::Preview) if !(key(VK_SPACE) && !m.ctrl && !m.alt && self.list.typing(self.now())) => Some(Command::TogglePreview),
            _ => None,
        };
        // The keys that can't be changed.
        let cmd = if cmd.is_some() {
            cmd
        } else if let Some(view) = (ctrl && m.shift && (b'1'..=b'6').contains(&(vk as u8)) && vk < 0x100).then(|| ViewMode::for_key((vk as u8 - b'0') as u32)).flatten() {
            // Ctrl+Shift+1 to 6: the views, with Explorer's numbers (extra large icons ... details).
            Some(Command::SetView(view))
        } else if ctrl && (b'1'..=b'9').contains(&(vk as u8)) && vk < 0x100 {
            Some(Command::SwitchTab((vk as u8 - b'1') as usize))
        } else if key(VK_BACK) && !m.alt && !m.ctrl {
            // Up, or back like a web browser ("Backspace" setting).
            Some(if self.app.settings.backspace == Backspace::Back { Command::Back } else { Command::Up })
        } else {
            None
        };
        if let Some(cmd) = cmd {
            self.apply(Part::List, Effect::Command(cmd));
            return true;
        }
        // While the preview is open, Esc closes it and Left / Right step through the files; the
        // other keys (Up, Down...) go on to the list, and the preview follows its selection. (A
        // file shortcut's keys are the list's, also with an arrow in them.)
        if !found.is_some_and(Action::in_list) {
            let effect = self.side.preview_key(vk, m, &mut self.app);
            if !matches!(effect, Effect::None) {
                self.apply(Part::Side, effect);
                return true;
            }
            if m.alt {
                return false; // leave Alt+F4, Alt+Space etc. to Windows
            }
        }
        let ctx = self.ctx();
        let effect = self.list.key_down(&ctx, vk, m, &mut self.app);
        let used = !matches!(effect, Effect::None);
        self.apply(Part::List, effect);
        used
    }

    // ------------------------------------------------------------ messages

    /// Handles one message. None = let Windows do its default.
    fn handle(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_PAINT => {
                // Validate first: anything invalidated while painting (animation, icons still
                // coming) then asks for one more frame instead of being swallowed.
                // SAFETY: marks our own window as painted.
                unsafe {
                    let _ = ValidateRect(Some(self.hwnd), None);
                }
                self.paint();
                Some(LRESULT(0))
            }
            // Minimised: nothing to show, so keep everything as it is (shrinking the drawing
            // surface to nothing and back again is wasted work, and confuses Wine).
            WM_SIZE if wparam.0 == SIZE_MINIMIZED as usize => {
                self.app.git_minimized(true);
                self.renderer.drop_backdrops();
                Some(LRESULT(0))
            }
            WM_SIZE => {
                self.app.git_minimized(false);
                self.ring.close();
                // (Minimised keeps `maximized` as it was: that's how the window comes back.)
                self.maximized = wparam.0 == SIZE_MAXIMIZED as usize;
                self.remember_normal_rect();
                self.follow_sort();
                let (w, h) = (lo_word(lparam.0 as usize), hi_word(lparam.0 as usize));
                self.renderer.resize(w, h);
                if w > 0 && h > 0 {
                    let s = self.scale();
                    self.size = (w as f32 / s, h as f32 / s);
                    self.layout();
                }
                self.invalidate();
                Some(LRESULT(0))
            }
            WM_DPICHANGED => {
                self.ring.close();
                self.dpi = lo_word(wparam.0).max(96);
                self.renderer.set_dpi(self.dpi);
                // Lay out for the new scale now: the same pixels are fewer DIPs. When the window
                // keeps its pixel size (maximised, say) no WM_SIZE follows to do it.
                let mut rc = RECT::default();
                // SAFETY: our own window and a valid out-struct.
                if unsafe { GetClientRect(self.hwnd, &mut rc) }.is_ok() && rc.right > rc.left && rc.bottom > rc.top {
                    let s = self.scale();
                    self.size = ((rc.right - rc.left) as f32 / s, (rc.bottom - rc.top) as f32 / s);
                    self.layout();
                }
                self.invalidate();
                // SAFETY: lparam points to the suggested window rectangle.
                let suggested = unsafe { *(lparam.0 as *const RECT) };
                self.deferred.push(Deferred::Place(suggested));
                Some(LRESULT(0))
            }
            WM_NCHITTEST => {
                if let Some(edge) = frame::resize_edge(self.hwnd, wparam, lparam) {
                    return Some(LRESULT(edge as isize));
                }
                let p = self.client_point(lparam, true);
                // (While the ring is open, a click on the title bar puts it away too.)
                if self.ring.is_open() || !self.titlebar.rect().contains(p) {
                    return Some(LRESULT(HTCLIENT as isize));
                }
                let code = match self.titlebar.hit_test(p, &self.app) {
                    Hit::Client => HTCLIENT,
                    Hit::Caption => HTCAPTION,
                    Hit::Minimize => HTMINBUTTON,
                    Hit::Maximize => HTMAXBUTTON,
                    Hit::Close => HTCLOSE,
                };
                Some(LRESULT(code as isize))
            }
            WM_SETCURSOR => {
                if lo_word(lparam.0 as usize) != HTCLIENT {
                    return None;
                }
                // Where the pointer is now (WM_SETCURSOR comes before the WM_MOUSEMOVE that would
                // tell us, so `last_mouse` can be one move behind).
                let mut pt = POINT::default();
                // SAFETY: a valid out-struct.
                let p = if unsafe { GetCursorPos(&mut pt) }.is_ok() { self.client_point(LPARAM(pack(pt)), true) } else { self.last_mouse };
                let id = match self.cursor(p) {
                    CursorKind::Arrow => IDC_ARROW,
                    CursorKind::Hand => IDC_HAND,
                    CursorKind::IBeam => IDC_IBEAM,
                    CursorKind::SizeWE => IDC_SIZEWE,
                };
                // SAFETY: loads a shared system cursor.
                unsafe {
                    SetCursor(LoadCursorW(None, id).ok());
                }
                Some(LRESULT(1))
            }
            WM_MOUSEMOVE => {
                self.track_leave(false);
                let p = self.client_point(lparam, false);
                self.mouse_move(p);
                Some(LRESULT(0))
            }
            WM_MOUSELEAVE => {
                self.tracking = false;
                self.mouse_leave();
                Some(LRESULT(0))
            }
            WM_NCMOUSEMOVE => {
                self.track_leave(true);
                let p = self.client_point(lparam, true);
                self.mouse_move(p);
                // Our own caption buttons: keep Windows from drawing its old ones.
                matches!(wparam.0 as u32, HTMINBUTTON | HTMAXBUTTON | HTCLOSE).then_some(LRESULT(0))
            }
            WM_NCMOUSELEAVE => {
                self.tracking_nc = false;
                self.mouse_leave();
                Some(LRESULT(0))
            }
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if matches!(wparam.0 as u32, HTMINBUTTON | HTMAXBUTTON | HTCLOSE) => {
                let p = self.client_point(lparam, true);
                self.mouse_down(p, MouseButton::Left, false);
                Some(LRESULT(0))
            }
            WM_NCLBUTTONUP if matches!(wparam.0 as u32, HTMINBUTTON | HTMAXBUTTON | HTCLOSE) => {
                let p = self.client_point(lparam, true);
                self.mouse_up(p, MouseButton::Left);
                Some(LRESULT(0))
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_LBUTTONDBLCLK | WM_RBUTTONDBLCLK | WM_MBUTTONDBLCLK => {
                let p = self.client_point(lparam, false);
                let button = match msg {
                    WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => MouseButton::Left,
                    WM_RBUTTONDOWN | WM_RBUTTONDBLCLK => MouseButton::Right,
                    _ => MouseButton::Middle,
                };
                // A double-click arrives as "down, then double_click" (see ui.rs).
                self.mouse_down(p, button, matches!(msg, WM_LBUTTONDBLCLK | WM_RBUTTONDBLCLK | WM_MBUTTONDBLCLK));
                Some(LRESULT(0))
            }
            WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP => {
                let p = self.client_point(lparam, false);
                let button = match msg {
                    WM_LBUTTONUP => MouseButton::Left,
                    WM_RBUTTONUP => MouseButton::Right,
                    _ => MouseButton::Middle,
                };
                self.mouse_up(p, button);
                Some(LRESULT(0))
            }
            WM_CAPTURECHANGED => {
                // Someone else took the mouse (a menu, Alt+Tab): finish any drag (the split view's
                // divider and the sidebar's edge too).
                if self.capture.is_some() || self.split_drag || self.sidebar_drag.is_some() {
                    let p = self.last_mouse;
                    self.mouse_up(p, MouseButton::Left);
                }
                if self.form.dragging() {
                    self.form.let_go();
                    self.invalidate();
                }
                Some(LRESULT(0))
            }
            WM_MOUSEWHEEL => {
                let p = self.client_point(lparam, true);
                let delta = hi_word(wparam.0) as u16 as i16 as f32 / 120.0;
                self.wheel(p, delta);
                Some(LRESULT(0))
            }
            WM_XBUTTONUP => {
                self.ring.close();
                // (Not while a question or form is open: like every other click, the box takes it,
                // and the folder it asks about stays on screen.)
                if self.app.question.is_none() && self.app.form.is_none() {
                    let cmd = if hi_word(wparam.0) == 1 { Command::Back } else { Command::Forward };
                    self.apply(Part::List, Effect::Command(cmd));
                }
                Some(LRESULT(1))
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                // Bit 30 of lparam: the key was already down (Windows repeating a held key).
                let repeat = (lparam.0 >> 30) & 1 != 0;
                let used = self.key_down(wparam.0 as u16, mods(), repeat);
                used.then_some(LRESULT(0))
            }
            // Alt+letter: there is no menu bar to look the letter up in, so Windows would only beep
            // (Alt+D is ours, for the path). Alt+Space still opens the window menu.
            WM_SYSCHAR if wparam.0 != ' ' as usize => Some(LRESULT(0)),
            // Alt pressed and let go on its own would put the window in "menu mode" for a menu bar
            // it doesn't have, and the next arrow key would open the window menu instead of moving
            // in the list. (Alt+Space comes with the space in lparam and still works.)
            WM_SYSCOMMAND if (wparam.0 & 0xFFF0) == SC_KEYMENU as usize && lparam.0 == 0 => Some(LRESULT(0)),
            // While a question is open, typed letters don't jump around in the list behind it.
            WM_CHAR if self.app.question.is_some() || self.app.form.is_some() => Some(LRESULT(0)),
            // (While the command box is open, typing is for it, not for jumping to a name.)
            WM_CHAR if self.palette.is_open() => Some(LRESULT(0)),
            // (Nor for the list under Settings' tab.)
            WM_CHAR if self.app.on_settings() => Some(LRESULT(0)),
            WM_CHAR => {
                if let Some(ch) = char::from_u32(wparam.0 as u32) {
                    // + and - zoom the Space preview's picture (instead of jumping to a name).
                    let effect = self.side.preview_char(ch);
                    if !matches!(effect, Effect::None) {
                        self.apply(Part::Side, effect);
                        return Some(LRESULT(0));
                    }
                    let ctx = self.ctx();
                    let effect = self.list.char_input(&ctx, ch, &mut self.app);
                    self.apply(Part::List, effect);
                }
                Some(LRESULT(0))
            }
            WM_ACTIVATE => {
                self.active = lo_word(wparam.0) != WA_INACTIVE;
                if !self.active {
                    self.ring.close();
                }
                if self.active {
                    // Colour tags another Glint window changed meanwhile (tags.rs).
                    self.app.tags_refresh();
                    // The same for workspaces.
                    self.look_for_workspaces();
                }
                self.invalidate();
                // SAFETY: focus queries and changes on our own windows.
                unsafe {
                    if !self.active {
                        // Remember a text box that has the keyboard (the search bar, say)...
                        let f = GetFocus();
                        self.focus_on_return = (!f.is_invalid() && IsChild(self.hwnd, f).as_bool()).then_some(f);
                        return None;
                    }
                    // ...and give it back on the way in, instead of Windows' default (the window).
                    if let Some(f) = self.focus_on_return.take() {
                        if IsWindow(Some(f)).as_bool() && IsWindowVisible(f).as_bool() {
                            crate::frame::testhide::focus(f);
                            return Some(LRESULT(0));
                        }
                    }
                }
                None
            }
            WM_MOVE => {
                self.ring.close();
                self.remember_normal_rect();
                // The sort editor stays beside the main window.
                self.follow_sort();
                None
            }
            // Another Glint window saved, changed or removed a workspace: the list here follows.
            _ if msg != 0 && msg == settings::workspaces_message() => {
                self.look_for_workspaces();
                Some(LRESULT(0))
            }
            // Another Glint window saved another "Draw with": this one follows.
            _ if msg != 0 && msg == settings::draw_with_message() => {
                settings::look_for_draw_with(self.hwnd);
                Some(LRESULT(0))
            }
            settings::WM_APP_DRAW_WITH => {
                if let Some(choice) = settings::found_draw_with(self.app.settings.draw_with) {
                    self.app.settings.draw_with = choice;
                    crate::render::drawwith::set_choice(choice);
                }
                Some(LRESULT(0))
            }
            WM_TIMER if wparam.0 == WORKSPACES_TIMER => {
                // SAFETY: stops our own timer.
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), WORKSPACES_TIMER);
                }
                self.look_for_workspaces();
                Some(LRESULT(0))
            }
            settings::WM_APP_WORKSPACES => {
                if self.lists_workspaces() {
                    self.look_for_workspaces();
                } else if settings::found_workspaces().is_some_and(|f| self.app.take_workspaces(&f)) {
                    self.invalidate();
                }
                Some(LRESULT(0))
            }
            WM_TIMER if wparam.0 == SAVE_TIMER => {
                // SAFETY: stops our own timer.
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), SAVE_TIMER);
                }
                self.save_soon_done();
                Some(LRESULT(0))
            }
            // Windows' app mode (light/dark) or another setting changed: follow it if asked to.
            // Also a taskbar set to auto-hide or moved, or the screens changed: the kept answer
            // about auto-hide taskbars is asked again, and a maximised window is fitted again.
            WM_SETTINGCHANGE | WM_DISPLAYCHANGE => {
                frame::forget_taskbars();
                if frame::zoomed(self.hwnd) {
                    self.deferred.push(Deferred::Reframe);
                }
                if msg == WM_SETTINGCHANGE && self.app.settings.theme == ThemeMode::System {
                    self.set_dark(settings::dark_for(ThemeMode::System));
                }
                None
            }
            // Windows is shutting down or signing out: the process may end without WM_DESTROY.
            WM_ENDSESSION if wparam.0 != 0 => {
                self.save_before_exit();
                Some(LRESULT(0))
            }
            // Glint came to the front or went behind another app: an animated GIF wallpaper plays
            // or pauses.
            WM_ACTIVATEAPP => {
                crate::preview::wallgif::set_playing(wparam.0 != 0);
                self.invalidate();
                None
            }
            // Midnight, or the clock was changed: the date groups move on.
            WM_TIMER | WM_TIMECHANGE if msg == WM_TIMECHANGE || wparam.0 == DAY_TIMER => {
                if self.app.new_day() {
                    self.invalidate();
                }
                // Set again for the next midnight here, not only on the next frame: a timer that
                // came a little early, or a clock moved within the day, paints nothing.
                // SAFETY: a timer on our own window.
                unsafe {
                    SetTimer(Some(self.hwnd), DAY_TIMER, self.app.ms_until_new_day(), None);
                }
                Some(LRESULT(0))
            }
            WM_TIMER if matches!(wparam.0, NOTE_TIMER | LOADING_TIMER | RETRY_TIMER | WALL_TIMER) => {
                // All four are one-off: paint again now.
                // SAFETY: stops our own timer.
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), wparam.0);
                }
                self.invalidate();
                Some(LRESULT(0))
            }
            // A held scroll bar arrow or track repeats (an older Windows' bars).
            WM_TIMER if wparam.0 == BAR_REPEAT_TIMER => {
                let ctx = self.ctx();
                let e = self.list.repeat_due(&ctx, &mut self.app);
                self.apply(Part::List, e);
                Some(LRESULT(0))
            }
            WM_TIMER if wparam.0 == crate::sidebar::BAR_REPEAT_TIMER => {
                let ctx = self.ctx();
                let e = self.sidebar.repeat_due(&ctx);
                self.apply(Part::Sidebar, e);
                Some(LRESULT(0))
            }
            WM_TIMER if wparam.0 == TIP_TIMER => {
                // The mouse rested on a cut name: its whole name shows (list.rs). Either half of
                // split view may be the one waiting.
                // SAFETY: stops our own one-off timer.
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), wparam.0);
                }
                let e = self.list.tip_due(&self.app);
                self.apply(Part::List, e);
                if let Some(o) = self.app.split_index() {
                    let keep = std::mem::replace(&mut self.app.active, o);
                    let e = self.list2.tip_due(&self.app);
                    self.app.active = keep;
                    self.apply(Part::List2, e);
                }
                Some(LRESULT(0))
            }
            WM_TIMER if wparam.0 == crate::toolbar::TIP_TIMER => {
                // SAFETY: stops our own one-off timer.
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), wparam.0);
                }
                let e = self.toolbar.tip_due();
                self.apply(Part::Toolbar, e);
                Some(LRESULT(0))
            }
            WM_TIMER if wparam.0 == filebuttons::TIP_TIMER => {
                // SAFETY: stops our own one-off timer.
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), wparam.0);
                }
                let e = self.files.tip_due();
                self.apply(Part::Files, e);
                Some(LRESULT(0))
            }
            WM_TIMER if wparam.0 == crate::sidebar::TIP_TIMER => {
                // SAFETY: stops our own one-off timer.
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), wparam.0);
                }
                let e = self.sidebar.tip_due();
                self.apply(Part::Sidebar, e);
                Some(LRESULT(0))
            }
            WM_TIMER if wparam.0 == SLOW_CLICK_TIMER => {
                // A slow second click on a selected name: renaming starts (list.rs).
                // SAFETY: stops our own one-off timer.
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), wparam.0);
                }
                let ctx = self.ctx();
                let e = self.list.slow_click_due(&ctx, &mut self.app);
                self.apply(Part::List, e);
                Some(LRESULT(0))
            }
            WM_CLIPBOARDUPDATE => {
                // (Paste among the file buttons is grey while there's nothing to paste.)
                if self.app.clipboard_changed() || self.app.settings.file_buttons {
                    self.invalidate();
                }
                Some(LRESULT(0))
            }
            WM_APP_LOADED => {
                // The copy queue's list follows its copies (copyqueue.rs wakes the window).
                if self.queue.shown || crate::fileops::copyqueue::busy() {
                    self.invalidate();
                }
                if self.app.receive() {
                    if self.list.wine_nudge(self.now()) {
                        ANIMATING.with(|a| a.set(true));
                    }
                    self.invalidate();
                    // A tab may have followed its folder to a new name (watch.rs): worth remembering.
                    self.note_changes();
                    // Rows may have moved under something being dragged (window/drag.rs).
                    self.drag_listing_changed();
                }
                Some(LRESULT(0))
            }
            // The skins folder changed, was listed, or a skin file was written (skin.rs): the look
            // follows a skin whose text changed, and the windows that list skins show the news.
            // VIEW's Size slider moved (droplist.rs, while its menu is open).
            crate::ui::WM_APP_MENU_SLIDER => {
                if wparam.0 as u32 == toolbar::VIEW_SIZE {
                    self.run_command(Command::SetIconSize(lparam.0.clamp(0, u16::MAX as isize) as u16));
                    self.invalidate();
                }
                Some(LRESULT(0))
            }
            WM_APP_SKINS => {
                self.app.skins_event(wparam.0);
                self.take_left_imports();
                self.sync_theme();
                self.invalidate();
                if let Some(s) = self.settings_win.as_mut() {
                    s.watch(&self.app.settings);
                }
                if let Some(s) = self.skin_win.as_mut() {
                    s.skins_news(&mut self.app);
                }
                Some(LRESULT(0))
            }
            WM_APP_TEXT => {
                let ev = TextEvent { id: wparam.0 as u16, kind: TextEventKind::from_number(lparam.0) };
                self.text_event(ev);
                Some(LRESULT(0))
            }
            WM_APP_SHELL_MENU => {
                // Windows' items for a right-click menu are ready (or Windows has none).
                let session = wparam.0 as u64;
                let built = shellmenu::take(session).flatten();
                self.open_pending_menu(Some(session), built);
                Some(LRESULT(0))
            }
            WM_TIMER if wparam.0 == SHELL_MENU_TIMER => {
                // Windows' items are late: the menu opens without them.
                self.open_pending_menu(None, None);
                Some(LRESULT(0))
            }
            WM_APP_WANTS_KEY => {
                // The path box or the search bar asks about a key pressed in it: the window takes
                // it when it is a shortcut the person moved, whose own keys the box hands on too
                // (New tab moved from Ctrl+T to F7 opens a tab from there as Ctrl+T did). Never a
                // file shortcut: those keys stay the box's.
                let map = KeyMap::of_settings(&self.app.settings);
                let wants = map.find(pressed_chord(wparam.0 as u16, mods(), &map)).is_some_and(|a| {
                    let was = Chord::parse(a.spec().default);
                    !a.in_list() && map.changed(a) && was.is_some_and(|c| textbox::is_window_shortcut(c.vk, c.ctrl, c.alt))
                });
                Some(LRESULT(isize::from(wants)))
            }
            WM_APP_NOTE => {
                // A background job (terminal, Open with, Properties) has something to say.
                for note in shell::take_notes() {
                    self.app.say(note);
                }
                self.invalidate();
                Some(LRESULT(0))
            }
            WM_CONTEXTMENU => {
                // Right-click menus open on the button (the file list's when it comes up, so it can
                // start a right-button drag first) and on the Apps key / Shift+F10 (list.rs); the
                // WM_CONTEXTMENU Windows sends after those isn't wanted (under Wine it
                // even keeps the open menu from closing on Esc). Over the title bar it goes on to
                // Windows, which shows its window menu (Move, Size, Close) for the empty space there.
                let pt = point_from(lparam);
                let keyboard = pt.x == -1 && pt.y == -1;
                if !keyboard && self.titlebar.rect().contains(self.client_point(lparam, true)) {
                    return None;
                }
                Some(LRESULT(0))
            }
            WM_COMMAND => {
                // EN_CHANGE (0x0300) from a text box, unless we changed the text ourselves.
                if hi_word(wparam.0) == 0x0300 && !textbox::setting_text() {
                    self.text_event(TextEvent { id: lo_word(wparam.0) as u16, kind: TextEventKind::Changed });
                }
                Some(LRESULT(0))
            }
            WM_DEVICECHANGE => {
                // A drive or card came or went (the drive list is read again), or a drive is about
                // to be ejected and the folder watch lets go of it (app.rs, watch.rs) - and so does
                // a video in the preview. TRUE: yes, Windows may go ahead.
                if wparam.0 as u32 == DBT_DEVICEQUERYREMOVE {
                    self.side.release_files();
                }
                self.app.device_change(wparam.0 as u32, lparam.0);
                Some(LRESULT(1))
            }
            WM_APP_DRAG => Some(self.drag_message(lparam)),
            WM_APP_DROP_DONE => {
                // A dropped file job is done: the program the drag came from hears it (dragdrop.rs).
                dragdrop::finish_async(wparam.0 as u64, lparam.0 != 0);
                Some(LRESULT(0))
            }
            WM_TIMER if matches!(wparam.0, drag::DRAG_SCROLL_TIMER | drag::TAB_SWITCH_TIMER | drag::FOLDER_OPEN_TIMER) => {
                self.drag_timer(wparam.0);
                Some(LRESULT(0))
            }
            WM_APP_BENCH_DONE => {
                self.deferred.push(Deferred::Close);
                Some(LRESULT(0))
            }
            // A person closing the window (Alt+F4, the window menu, the taskbar's "Close window"):
            // the main window may only hide (background mode). A plain WM_CLOSE from another
            // program or Task Manager really closes.
            WM_SYSCOMMAND if (wparam.0 & 0xFFF0) == SC_CLOSE as usize => {
                self.close_asked(true);
                Some(LRESULT(0))
            }
            WM_CLOSE => {
                self.close_asked(false);
                Some(LRESULT(0))
            }
            // Requests from the door: another glint.exe, the tray icon, Win+E (life.rs).
            WM_APP_LIFE => {
                self.life_requests();
                Some(LRESULT(0))
            }
            // Time to look for a new version (update.rs) - never while hidden in the background.
            WM_TIMER if wparam.0 == update::UPDATE_TIMER => {
                if self.app.in_background() {
                    // (Can't happen - hiding stops the timer - but never look while hidden.)
                    self.updates.hidden(self.hwnd);
                } else {
                    match self.updates.due_now(self.hwnd, &self.app.settings) {
                        update::Look::Check => {
                            if update::start_check(shell::Owner::new(self.hwnd), &self.app.settings, false) {
                                self.refresh_settings();
                            }
                        }
                        update::Look::Peek if !updatewin::is_open() => update::start_peek(shell::Owner::new(self.hwnd), &self.app.settings),
                        update::Look::Peek | update::Look::Nothing => {}
                    }
                }
                Some(LRESULT(0))
            }
            WM_APP_UPDATE => {
                self.update_message(wparam.0, lparam.0);
                Some(LRESULT(0))
            }
            WM_DESTROY => {
                self.save_before_exit();
                dragdrop::unregister(self.hwnd);
                // SAFETY: undoes AddClipboardFormatListener in `create`, then ends the message loop.
                unsafe {
                    let _ = RemoveClipboardFormatListener(self.hwnd);
                    PostQuitMessage(0);
                }
                Some(LRESULT(0))
            }
            _ => None,
        }
    }

    fn text_event(&mut self, ev: TextEvent) {
        // The command box's (commandbox.rs).
        if let Some(c) = self.palette.text_event(&ev) {
            self.palette_chose(c);
            return;
        }
        // The form's own boxes (form.rs).
        if let Some(a) = self.form.text_event(&ev) {
            if self.app.form.is_some() {
                self.form_answered(a);
            }
            return;
        }
        let ctx = self.ctx();
        for part in self.parts_on() {
            let effect = self.with_part(part, |c, app| c.text_event(&ctx, &ev, app));
            self.apply(part, effect);
        }
    }

    // ------------------------------------------------------------ the Settings window

    /// One of the Settings window's messages (see `settings_message`).
    fn settings_handle(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        let Window { settings_win, app, .. } = self;
        let s = settings_win.as_mut()?;
        let tab = s.is_tab();
        let (mut result, asks) = s.handle(msg, wparam, lparam, app);
        self.settings_asks(asks);
        if tab && result.is_none() {
            // As a tab it's a part of this window: the keys it has no use for are this window's, and
            // so is what its text boxes ask about moved shortcuts.
            result = match msg {
                WM_KEYDOWN | WM_SYSKEYDOWN => self.key_down(wparam.0 as u16, mods(), (lparam.0 >> 30) & 1 != 0).then_some(LRESULT(0)),
                WM_APP_WANTS_KEY => self.handle(msg, wparam, lparam),
                _ => None,
            };
        }
        if msg == WM_NCDESTROY {
            // Its last message: the state goes with it (and its tab, if it had one).
            self.settings_win = None;
            self.invalidate();
        }
        result
    }

    /// What a job for the Settings window brought back (a drop-down's pick, a picked folder).
    fn settings_job_done(&mut self, done: settingswin::JobDone) {
        let Window { settings_win, app, .. } = self;
        let Some(s) = settings_win.as_mut() else { return };
        let asks = s.job_done(done, app);
        self.settings_asks(asks);
    }

    /// One of the skin editor's messages (see `skin_message`).
    fn skin_handle(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        let Window { skin_win, app, .. } = self;
        let s = skin_win.as_mut()?;
        let (result, asks) = s.handle(msg, wparam, lparam, app);
        self.skin_asks(asks);
        if msg == WM_NCDESTROY {
            // Its last message: what it hasn't saved yet goes to the file worker, and the state goes.
            if let Some(s) = self.skin_win.as_mut() {
                s.save_now(&mut self.app);
            }
            self.skin_win = None;
            // An import that finished but wasn't taken in yet still adds its skin.
            skinwin::closed();
            self.take_left_imports();
        }
        result
    }

    /// Skins imported after their skin editor closed are added (skinwin.rs).
    fn take_left_imports(&mut self) {
        for said in skinwin::take_left_imports(&mut self.app) {
            self.app.say(said);
            self.invalidate();
        }
    }

    /// What a job for the skin editor brought back (a drop-down's pick, a colour, a file).
    fn skin_job_done(&mut self, done: skinwin::JobDone) {
        let Window { skin_win, app, .. } = self;
        let Some(s) = skin_win.as_mut() else { return };
        let asks = s.job_done(done, app);
        self.skin_asks(asks);
    }

    /// Carries out what the skin editor asked for.
    fn skin_asks(&mut self, asks: Vec<skinwin::Ask>) {
        for ask in asks {
            match ask {
                skinwin::Ask::Command(cmd) => {
                    self.run_command(cmd);
                    self.invalidate();
                }
                skinwin::Ask::Job(job) => self.deferred.push(Deferred::Skins(job)),
                skinwin::Ask::RedrawMain => self.invalidate(),
            }
        }
        // A skin changed there shows here at once.
        self.sync_theme();
    }

    /// Carries out what the Settings window asked for.
    fn settings_asks(&mut self, asks: Vec<settingswin::Ask>) {
        for ask in asks {
            match ask {
                settingswin::Ask::Command(cmd) => {
                    self.run_command(cmd);
                    self.invalidate();
                }
                settingswin::Ask::Job(job) => self.deferred.push(Deferred::Settings(job)),
                settingswin::Ask::RedrawMain => self.invalidate(),
            }
        }
    }

    // ------------------------------------------------------------ right-click menus with Windows' items

    /// Opens a right-click menu for files: at once without Windows' items, or once the shell
    /// thread has built them (WM_APP_SHELL_MENU), or after MENU_WAIT_MS without them. They're only
    /// asked for when they're going to be seen: that takes about a tenth of a second, and one of
    /// Windows' own add-ons (Work Folders) leaves a thread behind every time.
    fn open_files_menu(&mut self, part: Part, menu: FilesMenu) {
        self.drop_pending_menu();
        if let Some(req) = menu.windows.clone().filter(|req| req.full || self.app.settings.shell_items_in_menu) {
            let wait = if req.full { WHOLE_MENU_WAIT_MS } else { MENU_WAIT_MS };
            if let Some(session) = shellmenu::request(self.hwnd, req) {
                // SAFETY: a one-off timer on our own window.
                unsafe {
                    SetTimer(Some(self.hwnd), SHELL_MENU_TIMER, wait, None);
                }
                self.pending_menu = Some(PendingMenu { part, menu, session });
                return;
            }
            if menu.windows.as_ref().is_some_and(|w| w.full) {
                self.app.say("Windows is still busy with another command; here is Glint's menu.");
                self.invalidate();
            }
        }
        self.deferred.push(Deferred::FilesMenu(part, menu, None));
    }

    /// Forgets a right-click menu still waiting for Windows' items (a click or a key came first).
    /// Its Windows menu is let go when it arrives (WM_APP_SHELL_MENU then finds nothing waiting).
    fn drop_pending_menu(&mut self) {
        if self.pending_menu.take().is_some() {
            // SAFETY: stops our own timer.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), SHELL_MENU_TIMER);
            }
        }
    }

    /// The waiting menu opens now: with Windows' items (`built`), or without them (late, or
    /// Windows has none). `session`: only if it's the one waiting for that session; None: whichever
    /// waits (the timer ran out).
    /// Right after the first frame on screen (for a Glint started hidden in the tray: when it's
    /// first shown): Windows' right-click items are built once for the folder on screen and let go,
    /// on the shell thread, so the apps' code that adds them is loaded before the first right-click
    /// (the first build takes most of a second, the next ones about a tenth). Nothing waits for it:
    /// its answer finds no menu waiting and is let go (`open_pending_menu`).
    fn warm_shell_menu(&mut self) {
        if !self.app.settings.shell_items_in_menu {
            return;
        }
        let here = self.app.tab().path.clone();
        let folder = if here.len() > 2 && here.as_bytes()[1] == b':' { here } else { std::env::var("USERPROFILE").unwrap_or_default() };
        if folder.is_empty() {
            return;
        }
        if shellmenu::request(self.hwnd, ShellRequest { target: ShellTarget::Items(vec![folder]), extended: false, full: false }).is_some() {
            log::line("shell menu: warming up Windows' items");
        }
    }

    fn open_pending_menu(&mut self, session: Option<u64>, built: Option<Built>) {
        // (Windows' items for an older menu, one that was dropped, leave the one waiting now alone.)
        let Some(p) = self.pending_menu.take_if(|p| session.is_none_or(|s| s == p.session)) else {
            if let Some(b) = built {
                shellmenu::release(b.session);
            }
            return;
        };
        // SAFETY: stops our own timer.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), SHELL_MENU_TIMER);
        }
        if built.is_none() && p.menu.windows.as_ref().is_some_and(|w| w.full) {
            self.app.say(if session.is_some() { "Windows has no menu of its own here." } else { "Windows' menu took too long; here is Glint's." });
            self.invalidate();
        }
        self.deferred.push(Deferred::FilesMenu(p.part, p.menu, built));
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // What Windows' own Copy put on the clipboard stays there after Glint ends.
        shellmenu::shutdown();
        let brush = EDIT_COLORS.with(|c| c.replace((0, 0, 0))).2;
        if brush != 0 {
            // SAFETY: the brush is ours and no control will paint any more.
            unsafe {
                let _ = DeleteObject(HGDIOBJ(brush as *mut _));
            }
        }
    }
}

/// What went wrong, as the end of "Failed to update Glint: ...": lowercase after the colon (unless
/// it starts with Glint's name), and exactly one full stop at the end.
fn sentence(why: &str) -> String {
    let why = why.trim().trim_end_matches('.');
    let mut out = match why.chars().next() {
        Some(c) if !why.starts_with("Glint") => c.to_lowercase().chain(why.chars().skip(1)).collect(),
        _ => why.to_string(),
    };
    out.push('.');
    out
}

/// Messages closer together than this after a comparison of the settings don't compare again
/// (`note_changes`): the save timer does it once.
const COMPARE_GAP: std::time::Duration = std::time::Duration::from_millis(250);

/// Whether `note_changes` compares the settings now (last compared at `last`).
fn compare_now(last: Option<std::time::Instant>, now: std::time::Instant) -> bool {
    last.is_none_or(|t| now.saturating_duration_since(t) >= COMPARE_GAP)
}

/// Whether `cmd` may delete, rename, move or write over a file: a video the preview plays lets go
/// of its file first - Windows won't touch a file that's open. (Cut: it's pasted elsewhere. Undo,
/// Redo, Paste and Extract can move, delete or replace the very file that plays.)
fn lets_go_of_files(cmd: &Command) -> bool {
    matches!(
        cmd,
        Command::Delete { .. }
            | Command::Rename { .. }
            | Command::RenameMany
            | Command::CutFiles
            | Command::SendToOtherSide { moving: true }
            | Command::Undo
            | Command::Redo
            | Command::Paste
            | Command::PasteInto(_)
            | Command::Extract { .. }
            | Command::ExtractInside { .. }
    )
}

/// Whether Settings' tab stays on screen after this command: those about the window, Settings, the
/// tab row or the sidebar's own list. (The rest are about the folder, so its tab shows again.)
fn stays_on_settings(cmd: &Command) -> bool {
    matches!(
        cmd,
        Command::Minimize
            | Command::ToggleMaximize
            | Command::Close
            | Command::Quit
            | Command::NewWindow
            | Command::ToggleTheme
            | Command::SetTheme(_)
            | Command::OpenSettings(_)
            | Command::OpenSetting(..)
            | Command::CloseSettings
            | Command::OpenSkinEditor
            | Command::OpenSortEditor
            | Command::CheckForUpdates
            | Command::ToggleSidebar
            | Command::ShowSidebar(_)
            | Command::ShowDetails(_)
            | Command::DetailsWidth
            | Command::ShowStatusBar(_)
            | Command::FileButtons
            | Command::ToggleHidden
            | Command::TogglePin(_)
            | Command::ToggleFavorites
            | Command::EditPath
            | Command::NewTabBehind(_)
            | Command::CloseTab(_)
            | Command::ForceCloseTab(_)
            | Command::CloseOtherTabs(_)
            | Command::TogglePinTab(_)
            | Command::MoveTab(..)
            | Command::SaveWorkspace
            | Command::SaveWorkspaceChanges
            | Command::RenameWorkspace(_)
            | Command::RemoveWorkspace(_)
    )
}

#[cfg(test)]
mod tests {
    /// Settings' tab stays for what's about the window or itself; a folder opened (the sidebar, a
    /// path typed, the search bar) shows the folder's tab.
    #[test]
    fn folders_leave_settings() {
        use crate::ui::Command;
        for c in [Command::OpenSetting(4, "Updates".into()), Command::ToggleSidebar, Command::ToggleTheme, Command::EditPath, Command::CloseTab(0), Command::ShowDetails(true), Command::DetailsWidth] {
            assert!(super::stays_on_settings(&c), "{c:?}");
        }
        for c in [Command::Navigate("C:\\".into()), Command::NewTab, Command::NewTabAt("C:\\".into()), Command::SwitchTab(0), Command::FocusFilter, Command::Refresh, Command::ReopenClosedTab] {
            assert!(!super::stays_on_settings(&c), "{c:?}");
        }
    }

    #[test]
    fn an_update_error_reads_as_one_sentence() {
        assert_eq!(super::sentence("The download doesn't match the one on GitHub, so it was deleted. Nothing was changed."), "the download doesn't match the one on GitHub, so it was deleted. Nothing was changed.");
        assert_eq!(super::sentence("Glint can't write to its own folder."), "Glint can't write to its own folder.");
        assert_eq!(super::sentence("it took longer than 600 seconds"), "it took longer than 600 seconds.");
        assert_eq!(super::sentence(""), ".");
    }

    use super::*;

    const WORK: RECT = RECT { left: 0, top: 0, right: 1920, bottom: 1040 };

    #[test]
    fn a_playing_video_lets_go_of_its_file_before_undo_redo_and_paste() {
        for cmd in [Command::Undo, Command::Redo, Command::Paste, Command::PasteInto("X:\\a".into()), Command::Extract { own_folder: false }, Command::Delete { permanent: false }, Command::CutFiles] {
            assert!(lets_go_of_files(&cmd), "{cmd:?}");
        }
        assert!(!lets_go_of_files(&Command::CopyFiles));
        assert!(!lets_go_of_files(&Command::SendToOtherSide { moving: false }));
    }

    #[test]
    fn ctrl_backslash_on_any_keyboard() {
        // US and UK: the \\ key itself.
        assert_eq!(backslash_key(0x00DC), Some((0xDC, false)));
        // German (AltGr+\u{df}): Ctrl+\u{df}, without the AltGr; Swiss (AltGr+<): Ctrl+<.
        assert_eq!(backslash_key(0x06DB), Some((0xDB, false)));
        assert_eq!(backslash_key(0x06E2), Some((0xE2, false)));
        // Shifted: Ctrl+Shift and that key.
        assert_eq!(backslash_key(0x01BF), Some((0xBF, true)));
        // French (AltGr+8) and a layout's own shift states: Ctrl+8 stays the eighth tab.
        assert_eq!(backslash_key(0x0638), None);
        assert_eq!(backslash_key(0x0651), None);
        assert_eq!(backslash_key(0x08DC), None);
        assert_eq!(backslash_key(-1), None);
        // The \\ key of US and UK keyboards always works, whatever the layout.
        assert!(is_ctrl_backslash(VK_OEM_5.0, false));
        assert!(!is_ctrl_backslash(b'S' as u16, true));
        assert!(!is_ctrl_backslash(b'8' as u16, false));
    }

    /// A window snapped to the left edge (its invisible borders past the screen's edges) comes
    /// back exactly where it was, not 7 px in and 7 px short.
    /// Input coming fast doesn't copy and compare all the settings at every message.
    #[test]
    fn settings_are_compared_at_most_every_quarter_second() {
        let t0 = std::time::Instant::now();
        assert!(compare_now(None, t0));
        assert!(!compare_now(Some(t0), t0 + std::time::Duration::from_millis(30)));
        assert!(compare_now(Some(t0), t0 + COMPARE_GAP));
    }

    #[test]
    fn a_window_snapped_to_the_edge_comes_back_there() {
        let work = RECT { left: 0, top: 0, right: 1920, bottom: 1040 };
        let r = fit_rect([-7, 0, 974, 1047], 96, 96, room_with_borders(work, (7, 7))).unwrap();
        assert_eq!((r.left, r.top, r.right - r.left, r.bottom - r.top), (-7, 0, 974, 1047));
        // Further off still: pulled in only as far as the borders allow.
        let r = fit_rect([-300, 0, 974, 1200], 96, 96, room_with_borders(work, (7, 7))).unwrap();
        assert_eq!((r.left, r.top, r.bottom), (-7, 0, 1047));
    }

    #[test]
    fn a_saved_place_that_fits_stays() {
        let r = fit_rect([100, 50, 1180, 760], 96, 96, WORK).unwrap();
        assert_eq!((r.left, r.top, r.right, r.bottom), (100, 50, 1280, 810));
    }

    #[test]
    fn a_saved_place_is_moved_onto_a_smaller_screen() {
        // Saved on a big screen at the far right; now the screen is 1366 x 728.
        let small = RECT { left: 0, top: 0, right: 1366, bottom: 728 };
        let r = fit_rect([1500, 600, 1600, 900], 96, 96, small).unwrap();
        assert_eq!((r.left, r.top, r.right, r.bottom), (0, 0, 1366, 728));
        // A screen left of the main one (negative coordinates) works the same way.
        let left = RECT { left: -1280, top: 0, right: 0, bottom: 984 };
        let r = fit_rect([-1300, -20, 800, 600], 96, 96, left).unwrap();
        assert_eq!((r.left, r.top, r.right - r.left, r.bottom - r.top), (-1280, 0, 800, 600));
    }

    #[test]
    fn the_size_follows_a_scaling_change() {
        // Saved at 100 %, the screen is at 150 % now: 1.5 times the pixels, the same size to the eye.
        let r = fit_rect([0, 0, 1000, 600], 96, 144, WORK).unwrap();
        assert_eq!((r.right - r.left, r.bottom - r.top), (1500, 900));
        // Never smaller than the smallest window.
        let r = fit_rect([0, 0, 10, 10], 0, 96, WORK).unwrap();
        assert_eq!((r.right - r.left, r.bottom - r.top), (size::MIN_W as i32, size::MIN_H as i32));
        assert!(fit_rect([0, 0, 800, 600], 96, 96, RECT::default()).is_none(), "no work area");
    }
}
