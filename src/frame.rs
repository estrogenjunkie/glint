//! The window frame: Glint draws its own title bar, so Windows' frame is mostly switched off - but the
//! parts people rely on stay: resizing from every edge, Aero snap, the drop shadow, rounded corners on
//! Windows 11, and a maximised window that fits the screen exactly.
//!
//! How (the same trick Windows Terminal uses): in WM_NCCALCSIZE we let Windows compute the normal
//! frame and then take the top part (caption + top border) back into our client area. The left,
//! right and bottom borders stay; on Windows 10/11 they are invisible but still resize the window
//! and carry the shadow. The top edge is resized through WM_NCHITTEST (a thin band at the top of
//! our title bar). When maximised, Windows makes the window bigger than the screen by the frame
//! thickness, so the top is pushed down by that much.
//!
//! Under Wine there are no invisible borders (they'd be drawn as grey bars), so there the whole
//! window is client area and all edges resize through WM_NCHITTEST.

pub mod testhide;

use std::cell::Cell;
use std::sync::Mutex;

use windows::Win32::Foundation::{HWND, RECT, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS, DWMSBT_AUTO, DWMSBT_TRANSIENTWINDOW,
    DWMWA_BORDER_COLOR, DWMWA_CAPTION_BUTTON_BOUNDS, DWMWA_CLOAK, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DWMWCP_ROUND,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowRect, SetWindowPos, DefWindowProcW, GetAncestor, GetClientRect, IsZoomed, SWP_NOACTIVATE, SWP_NOZORDER, GA_ROOT, HTBOTTOM, HTBOTTOMLEFT,
    HTBOTTOMRIGHT, HTCLIENT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, NCCALCSIZE_PARAMS, SM_CXFRAME, SM_CXPADDEDBORDER, SM_CYFRAME,
    WM_NCCALCSIZE, WM_NCHITTEST,
};
use windows::core::{s, w, BOOL};
use windows::Win32::Graphics::Gdi::{ClientToScreen, GetMonitorInfoW, MonitorFromRect, ScreenToClient, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::Shell::{SHAppBarMessage, ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETAUTOHIDEBAREX, APPBARDATA};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};

use crate::render::Renderer;
use crate::theme::Theme;
use crate::ui::Rect;

thread_local! {
    static WINE: Cell<Option<bool>> = const { Cell::new(None) };
}

/// Whether we run under Wine (Linux/macOS) rather than real Windows.
pub fn is_wine() -> bool {
    WINE.with(|w| {
        if let Some(v) = w.get() {
            return v;
        }
        // SAFETY: looks up an export by name in an already loaded module; nothing is called.
        let v = unsafe { GetModuleHandleW(w!("ntdll.dll")).map(|m| GetProcAddress(m, s!("wine_get_version")).is_some()).unwrap_or(false) };
        w.set(Some(v));
        v
    })
}

/// How far Glint's invisible borders reach past the part you see (left and right, bottom), in
/// pixels at this DPI: none under Wine (no invisible borders there).
pub fn invisible_borders(dpi: u32) -> (i32, i32) {
    if is_wine() { (0, 0) } else { frame_size(dpi) }
}

/// How far Windows' (invisible) frame reaches, in pixels, at this DPI.
fn frame_size(dpi: u32) -> (i32, i32) {
    // SAFETY: plain metric queries.
    unsafe {
        let pad = GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
        (GetSystemMetricsForDpi(SM_CXFRAME, dpi) + pad, GetSystemMetricsForDpi(SM_CYFRAME, dpi) + pad)
    }
}

/// WM_NCCALCSIZE with wParam = TRUE: decides which part of the window is ours to draw.
///
/// # Safety
/// `lparam` must be the NCCALCSIZE_PARAMS pointer Windows passed with the message.
pub unsafe fn nc_calc_size(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: the caller passes the message's own parameters; Windows guarantees the pointer.
    unsafe {
        let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
        let dpi = GetDpiForWindow(hwnd).max(96);
        let (fx, fy) = frame_size(dpi);
        let zoomed = IsZoomed(hwnd).as_bool();
        if is_wine() {
            if zoomed {
                let r = &mut params.rgrc[0];
                r.left += fx;
                r.right -= fx;
                r.top += fy;
                r.bottom -= fy;
            }
            return LRESULT(0);
        }
        let top = params.rgrc[0].top;
        // Where the window is going (maximised onto another screen with Win+Shift+Arrow, it isn't
        // there yet: the screen it's on now is the wrong one).
        let proposed = params.rgrc[0];
        let result = DefWindowProcW(hwnd, WM_NCCALCSIZE, wparam, lparam);
        params.rgrc[0].top = top + if zoomed { fy } else { 0 };
        if zoomed {
            // An auto-hide taskbar comes up only if the window leaves its edge free.
            let monitor = MonitorFromRect(&proposed, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            if GetMonitorInfoW(monitor, &mut info).as_bool() {
                let hidden = hidden_taskbar_edges(info.rcMonitor);
                params.rgrc[0] = room_for_hidden_taskbars(params.rgrc[0], info.rcMonitor, hidden);
            }
        }
        result
    }
}

/// How many pixels a maximised window leaves free on an edge with an auto-hide taskbar: enough for
/// the mouse to reach the taskbar there and for Windows not to treat the window as full screen
/// (as Windows Terminal and Chromium do).
const AUTO_HIDE_GAP: i32 = 2;

/// Which screens have an auto-hide taskbar on which edges, as last asked. Asking means four messages
/// to Explorer's taskbar from the window thread while the window is being sized; a hung Explorer
/// would hold Glint there each time, so the answer is kept per screen until Windows says a setting
/// or the screens changed (forget_taskbars).
static TASKBARS: Mutex<TaskbarCache> = Mutex::new(TaskbarCache { round: 0, known: Vec::new() });

struct TaskbarCache {
    /// Goes up at each forget, so an answer asked before it isn't kept after it.
    round: u64,
    known: Vec<((i32, i32, i32, i32), [bool; 4])>,
}

/// Windows said a setting or the screens changed (a taskbar set to auto-hide or moved, a screen
/// added): ask again next time.
pub fn forget_taskbars() {
    forget_in(&TASKBARS);
}

fn forget_in(cache: &Mutex<TaskbarCache>) {
    let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
    c.round += 1;
    c.known.clear();
}

/// The edges (left, top, right, bottom) of monitor `monitor` with an auto-hide taskbar, from
/// `cache` if known, else from `ask` (called without the lock held).
fn cached_edges(cache: &Mutex<TaskbarCache>, monitor: RECT, ask: impl FnOnce(RECT) -> [bool; 4]) -> [bool; 4] {
    let key = (monitor.left, monitor.top, monitor.right, monitor.bottom);
    let round = {
        let c = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, edges)) = c.known.iter().find(|(k, _)| *k == key) {
            return *edges;
        }
        c.round
    };
    let edges = ask(monitor);
    let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
    if c.round == round && !c.known.iter().any(|(k, _)| *k == key) {
        c.known.push((key, edges));
    }
    edges
}

/// The edges (left, top, right, bottom) of monitor `monitor` with an auto-hide taskbar.
fn hidden_taskbar_edges(monitor: RECT) -> [bool; 4] {
    cached_edges(&TASKBARS, monitor, ask_taskbar_edges)
}

/// Asks Explorer which edges of monitor `monitor` have an auto-hide taskbar.
fn ask_taskbar_edges(monitor: RECT) -> [bool; 4] {
    let mut edges = [false; 4];
    for (i, edge) in [ABE_LEFT, ABE_TOP, ABE_RIGHT, ABE_BOTTOM].into_iter().enumerate() {
        let mut data = APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, uEdge: edge, rc: monitor, ..Default::default() };
        // SAFETY: a plain query with a filled-in APPBARDATA we own; the answer is a window handle.
        edges[i] = unsafe { SHAppBarMessage(ABM_GETAUTOHIDEBAREX, &mut data) } != 0;
    }
    edges
}

/// A maximised window's client rectangle `client`, with AUTO_HIDE_GAP left free on each edge of
/// `monitor` that has an auto-hide taskbar (`hidden`: left, top, right, bottom) and that the window
/// reaches.
fn room_for_hidden_taskbars(client: RECT, monitor: RECT, hidden: [bool; 4]) -> RECT {
    let mut r = client;
    // (Not on that screen at all: nothing to leave free there.)
    if r.right <= monitor.left || r.left >= monitor.right || r.bottom <= monitor.top || r.top >= monitor.bottom {
        return r;
    }
    if hidden[0] && r.left <= monitor.left {
        r.left = monitor.left + AUTO_HIDE_GAP;
    }
    if hidden[1] && r.top <= monitor.top {
        r.top = monitor.top + AUTO_HIDE_GAP;
    }
    if hidden[2] && r.right >= monitor.right {
        r.right = monitor.right - AUTO_HIDE_GAP;
    }
    if hidden[3] && r.bottom >= monitor.bottom {
        r.bottom = monitor.bottom - AUTO_HIDE_GAP;
    }
    r
}

/// The resize edges inside our client area: the top band (and, under Wine, every edge).
/// Returns a WM_NCHITTEST code, or None if the point is an ordinary client point.
pub fn resize_edge(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) -> Option<u32> {
    // SAFETY: plain window queries on our own window; `pt` and `rc` are valid out-structs.
    unsafe {
        if IsZoomed(hwnd).as_bool() {
            return None;
        }
        if !is_wine() {
            // Windows' own borders (left, right, bottom) answer first.
            let hit = DefWindowProcW(hwnd, WM_NCHITTEST, wparam, lparam).0 as u32;
            if hit != HTCLIENT {
                return Some(hit);
            }
        }
        let mut pt = POINT { x: (lparam.0 & 0xffff) as i16 as i32, y: ((lparam.0 >> 16) & 0xffff) as i16 as i32 };
        let _ = ScreenToClient(hwnd, &mut pt);
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
        let band = (5.0 * scale).round() as i32;
        let corner = band * 3;
        let top = pt.y < band;
        if !is_wine() {
            return top.then(|| {
                if pt.x < corner {
                    HTTOPLEFT
                } else if pt.x >= rc.right - corner {
                    HTTOPRIGHT
                } else {
                    HTTOP
                }
            });
        }
        let (left, right, bottom) = (pt.x < band, pt.x >= rc.right - band, pt.y >= rc.bottom - band);
        match (top, bottom, left, right) {
            (true, _, true, _) => Some(HTTOPLEFT),
            (true, _, _, true) => Some(HTTOPRIGHT),
            (_, true, true, _) => Some(HTBOTTOMLEFT),
            (_, true, _, true) => Some(HTBOTTOMRIGHT),
            (true, ..) => Some(HTTOP),
            (_, true, ..) => Some(HTBOTTOM),
            (_, _, true, _) => Some(HTLEFT),
            (_, _, _, true) => Some(HTRIGHT),
            _ => None,
        }
    }
}

/// One-time frame set-up: keep the shadow and ask Windows 11 for rounded corners.
pub fn init(hwnd: HWND) {
    let margins = MARGINS { cxLeftWidth: 0, cxRightWidth: 0, cyTopHeight: 1, cyBottomHeight: 0 };
    let round = DWMWCP_ROUND;
    // SAFETY: the values live across the calls and their sizes are passed. Failures (old Windows,
    // Wine) are fine: the window just looks a little plainer.
    unsafe {
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const _, 4);
    }
}

/// Matches the bits Windows still draws (the 1-pixel border, menus) to the skin: light or dark.
/// Skins of 98 / 2000 get square corners, as those windows had; the skin's menu colours (if any)
/// go to the menus Glint draws itself (skinmenu.rs).
pub fn apply_theme(hwnd: HWND, theme: &Theme) {
    let dark = BOOL::from(theme.dark);
    // 98 / 2000 draw their own frame (`paint_classic_border`): no line of Windows 11's round it
    // (DWMWA_COLOR_NONE).
    // With the logo in a box, no line either: the box fills the window's top left corner, and
    // the line would cut across its top and left edges.
    let boxed = theme.logo_style != crate::settings::LogoStyle::None && !theme.chrome_logo();
    // (A see-through line as it looks on the window: Windows' border can't be see-through, and would
    // come out white for a faint white line.)
    let border = if theme.era.classic() || boxed { 0xFFFF_FFFE } else { theme.line_solid().to_colorref() };
    let corners = if theme.era.classic() { DWMWCP_DONOTROUND } else { DWMWCP_ROUND };
    // SAFETY: as in `init`.
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &border as *const _ as *const _, 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &corners as *const _ as *const _, 4);
    }
    dark_menus(theme.menus_dark);
    crate::retro::skinmenu::set_style(theme);
    crate::render::set_text_aliased(theme.era.classic());
}

/// 7's see-through glass across the window's top, `height` pixels down (0: none): Windows 11's
/// own blurred backdrop, the one its menus have (DWMWA_SYSTEMBACKDROP_TYPE, from build 22621),
/// shows wherever Glint draws see-through there (render.rs `ask_glass`). Returns whether it is
/// on: never on older Windows, under Wine (where see-through would show as black) or for a window
/// inside another; the glass is then painted solid, as before. GLINT_GLASS=on tries it under Wine
/// too, for testing.
pub fn set_glass(hwnd: HWND, height: i32) -> bool {
    let tried = std::env::var("GLINT_GLASS").is_ok_and(|v| v.eq_ignore_ascii_case("on"));
    // SAFETY: a plain query on our own window.
    let top_level = unsafe { GetAncestor(hwnd, GA_ROOT) } == hwnd;
    let on = height > 0 && top_level && (tried || !is_wine());
    let backdrop = if on { DWMSBT_TRANSIENTWINDOW } else { DWMSBT_AUTO };
    // SAFETY: as in `init`. Windows before 22621 refuse the backdrop (an unknown attribute).
    unsafe {
        let on = DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &backdrop as *const _ as *const _, 4).is_ok() && on;
        let margins = MARGINS { cxLeftWidth: 0, cxRightWidth: 0, cyTopHeight: if on { height } else { 1 }, cyBottomHeight: 0 };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
        on
    }
}

/// Where Windows keeps its own window buttons, in pixels from the top left of what Glint draws.
/// They are never seen (Glint draws its own over them), but under see-through glass they would
/// show, so the glass is kept solid there.
pub fn caption_buttons(hwnd: HWND) -> Option<RECT> {
    let (mut b, mut window, mut origin) = (RECT::default(), RECT::default(), POINT::default());
    // SAFETY: plain queries on our own window, into valid out-structs of the sizes passed.
    unsafe {
        DwmGetWindowAttribute(hwnd, DWMWA_CAPTION_BUTTON_BOUNDS, &mut b as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32).ok()?;
        GetWindowRect(hwnd, &mut window).ok()?;
        ClientToScreen(hwnd, &mut origin).ok().ok()?;
    }
    // The bounds count from the window's own top left, which is outside what we draw.
    let (dx, dy) = (origin.x - window.left, origin.y - window.top);
    (b.right > b.left && b.bottom > b.top).then(|| RECT { left: b.left - dx, top: b.top - dy, right: b.right - dx, bottom: b.bottom - dy })
}

/// How wide 98 / 2000's raised window frame is, in DIPs: 4 round a window of those skins (Glint
/// draws it inside the window, and the window's parts sit inside it); none while maximised (its
/// frame is then off the screen, as in Windows) or for any other skin.
pub fn classic_border(theme: &Theme, maximized: bool) -> f32 {
    if theme.era.classic() && !maximized {
        CLASSIC_BORDER
    } else {
        0.0
    }
}

pub const CLASSIC_BORDER: f32 = 4.0;

/// 98 / 2000's window frame just inside `rect` (the whole window): from the outside, the light
/// face and highlight along the top and left, the dark and shadow along the bottom and right,
/// then two rows of face.
pub fn paint_classic_border(r: &mut Renderer, theme: &Theme, rect: Rect) {
    let face = theme.toolbar;
    let b = CLASSIC_BORDER;
    r.fill_rect(Rect::new(rect.x, rect.y, rect.w, b), face);
    r.fill_rect(Rect::new(rect.x, rect.bottom() - b, rect.w, b), face);
    r.fill_rect(Rect::new(rect.x, rect.y, b, rect.h), face);
    r.fill_rect(Rect::new(rect.right() - b, rect.y, b, rect.h), face);
    crate::retro::edge(r, theme, rect, crate::retro::Edge::RaisedWindow, face);
}

/// Whether `hwnd` is maximised.
pub fn zoomed(hwnd: HWND) -> bool {
    // SAFETY: a plain query on a window handle.
    unsafe { IsZoomed(hwnd).as_bool() }
}

/// Hides the window from the screen until its first frame is ready (no white flash at start).
pub fn cloak(hwnd: HWND, on: bool) {
    // (A test copy run hidden keeps every window cloaked: testhide.rs.)
    let v = BOOL::from(on || testhide::on());
    // SAFETY: as in `init`.
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CLOAK, &v as *const _ as *const _, 4);
    }
}

/// Native popup menus in dark or light. Uses uxtheme's SetPreferredAppMode (ordinal 135) and
/// FlushMenuThemes (136), which Windows 10 1903+ has but doesn't document; skipped if missing.
fn dark_menus(dark: bool) {
    type SetMode = unsafe extern "system" fn(i32) -> i32;
    type Flush = unsafe extern "system" fn();
    // SAFETY: the two functions are looked up by ordinal and only called if present, with the
    // signatures Windows has used since 1903 (int -> int, void -> void).
    unsafe {
        // Normally already loaded (the common controls use it); load it only if not, so switching
        // the theme back and forth doesn't pile up references to the DLL.
        let Ok(ux) = GetModuleHandleW(w!("uxtheme.dll")).or_else(|_| LoadLibraryW(w!("uxtheme.dll"))) else { return };
        let set = GetProcAddress(ux, windows::core::PCSTR(135usize as *const u8));
        let flush = GetProcAddress(ux, windows::core::PCSTR(136usize as *const u8));
        if let (Some(set), Some(flush)) = (set, flush) {
            let set: SetMode = std::mem::transmute(set);
            let flush: Flush = std::mem::transmute(flush);
            set(if dark { 2 } else { 3 }); // ForceDark / ForceLight
            flush();
            // (The icons beside the menus' words go with them.)
            crate::menu::popup::set_dark(dark);
        }
    }
}

// ---------------------------------------------------------------- other windows

// Small window helpers the windows share.

/// The part of `hwnd` you can see (screen pixels): Windows 10 / 11 add invisible borders round a
/// window's rectangle.
pub fn visible_rect(hwnd: HWND) -> RECT {
    let mut r = RECT::default();
    // SAFETY: plain queries on our own windows with valid out-structs.
    unsafe {
        if DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32).is_err() || r.right <= r.left {
            let _ = GetWindowRect(hwnd, &mut r);
        }
    }
    r
}

/// Places `hwnd` so the part of it you can see is `x, y, w, h`, its invisible borders outside it.
pub fn place_visible(hwnd: HWND, (x, y, w, h): (i32, i32, i32, i32)) {
    let mut whole = RECT::default();
    // SAFETY: a plain query and a move of our own window.
    unsafe {
        let _ = GetWindowRect(hwnd, &mut whole);
        let seen = visible_rect(hwnd);
        let (l, t) = (seen.left - whole.left, seen.top - whole.top);
        let (r, b) = (whole.right - seen.right, whole.bottom - seen.bottom);
        let _ = SetWindowPos(hwnd, None, x - l, y - t, w + l + r, h + t + b, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

/// The low and high 16 bits of a message's WPARAM or LPARAM.
pub fn lo_word(v: usize) -> u32 {
    (v & 0xffff) as u32
}

pub fn hi_word(v: usize) -> u32 {
    ((v >> 16) & 0xffff) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Maximised with an auto-hide taskbar, the window leaves a little of that edge free, so the
    /// taskbar can come up; other edges, and a window that doesn't reach the edge, stay as they are.
    #[test]
    fn a_maximised_window_leaves_room_for_an_auto_hide_taskbar() {
        let monitor = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let none = room_for_hidden_taskbars(monitor, monitor, [false; 4]);
        assert_eq!((none.left, none.top, none.right, none.bottom), (0, 0, 1920, 1080));
        let bottom = room_for_hidden_taskbars(monitor, monitor, [false, false, false, true]);
        assert_eq!((bottom.left, bottom.top, bottom.right, bottom.bottom), (0, 0, 1920, 1078));
        let left_top = room_for_hidden_taskbars(monitor, monitor, [true, true, false, false]);
        assert_eq!((left_top.left, left_top.top, left_top.right, left_top.bottom), (2, 2, 1920, 1080));
        // A second monitor to the left, taskbar on its right edge.
        let second = RECT { left: -1280, top: 0, right: 0, bottom: 1024 };
        let r = room_for_hidden_taskbars(second, second, [false, false, true, false]);
        assert_eq!((r.left, r.right), (-1280, -2));
        // A taskbar that is always shown already keeps the window off its edge.
        let work = RECT { left: 0, top: 0, right: 1920, bottom: 1032 };
        let r = room_for_hidden_taskbars(work, monitor, [false, false, false, true]);
        assert_eq!(r.bottom, 1032);
    }

    /// Maximised onto the screen to the right (Win+Shift+Arrow) while the left one has an auto-hide
    /// taskbar on its right edge: the window isn't squeezed to nothing by the other screen's edge.
    #[test]
    fn a_window_maximised_onto_another_screen_keeps_its_size() {
        let left = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let right_screen = RECT { left: 1920, top: 0, right: 3840, bottom: 1080 };
        let r = room_for_hidden_taskbars(right_screen, left, [true, true, true, true]);
        assert_eq!((r.left, r.top, r.right, r.bottom), (1920, 0, 3840, 1080));
    }

    /// The auto-hide taskbar question goes to Explorer once per screen, not at every sizing message,
    /// and again only after Windows says something changed.
    #[test]
    fn auto_hide_taskbars_are_asked_once_per_screen_until_a_change() {
        let cache = Mutex::new(TaskbarCache { round: 0, known: Vec::new() });
        let asked = Cell::new(0);
        let ask = |_: RECT| {
            asked.set(asked.get() + 1);
            [false, false, false, true]
        };
        let one = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let two = RECT { left: 1920, top: 0, right: 3840, bottom: 1080 };
        assert_eq!(cached_edges(&cache, one, ask), [false, false, false, true]);
        assert_eq!(cached_edges(&cache, one, ask), [false, false, false, true]);
        assert_eq!(asked.get(), 1);
        cached_edges(&cache, two, ask);
        cached_edges(&cache, two, ask);
        assert_eq!(asked.get(), 2);
        forget_in(&cache);
        cached_edges(&cache, one, ask);
        assert_eq!(asked.get(), 3);
        // An answer asked just before a forget isn't kept after it.
        let cache2 = Mutex::new(TaskbarCache { round: 0, known: Vec::new() });
        cached_edges(&cache2, one, |_| {
            forget_in(&cache2);
            [true; 4]
        });
        assert!(cache2.lock().unwrap().known.is_empty());
    }
}
