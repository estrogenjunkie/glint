//! Popup menus in the skin's look. Windows draws popup menus itself, in its own look; Glint's items
//! (and the ones of Windows and other apps beside them) are switched to "the owner draws it" just
//! before a menu opens ([`dress`]) and drawn here when the menu asks ([`handle`], first thing in
//! each window's message handler):
//!
//! - any skin of today: as the menus Glint draws whole (kit/droplist.rs `DropLook`): the skin's
//!   panel, a rounded box round the item under the mouse, an icon by each line, keys in grey on the
//!   right, a tick at the end;
//! - 98 / 2000: the grey face, a navy (or the scheme's) bar over the item under the mouse, white
//!   words on it, greyed items pressed into the face, etched lines between groups;
//! - XP: white, the blue bar, grey lines;
//! - 7: light grey with the picture column on the left and its double line, the rounded pale blue
//!   box over the item under the mouse, black words.
//!
//! The older ones take the skin's menu colours (`menu`, `menu-text`, `menu-selection`,
//! `menu-selection-text`, `menu-border`); Glint's own words have their line icon (menuicons.rs) in
//! the left column, and a ticked item its tick there instead.
//!
//! The submenus that are Windows' own (Send to...), items Windows' helpers draw themselves and
//! Windows' whole menu ("Show more options") stay as Windows draws them, and so does every menu
//! while one of Windows' contrast themes is on.

use std::cell::RefCell;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, ExcludeClipRect, HBITMAP, SRCCOPY,
    CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, FillRect, GetDC, GetTextExtentPoint32W, ReleaseDC,
    RoundRect, SelectObject, SetBkMode, SetTextColor, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, FW_BOLD, FW_NORMAL, HBRUSH, HDC,
    HFONT, HGDIOBJ, NULL_BRUSH, PS_SOLID, TRANSPARENT, GetStockObject,
};
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_CHECKED, ODS_DISABLED, ODS_GRAYED, ODS_SELECTED, ODT_MENU};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    GetMenuItemCount, GetMenuItemInfoW, SetMenuInfo, SetMenuItemInfoW, HMENU, MENUINFO, MENUITEMINFOW, MENU_ITEM_TYPE, MFS_DEFAULT,
    MFT_BITMAP, MFT_OWNERDRAW, MFT_SEPARATOR, MIIM_DATA, MIIM_FTYPE, MIIM_ID, MIIM_STATE, MIIM_STRING, MIIM_SUBMENU, MIM_BACKGROUND, WM_DRAWITEM,
    WM_MEASUREITEM, HBMMENU_CALLBACK, MFS_CHECKED, MFS_DISABLED, MFS_HILITE, MIIM_BITMAP, MIIM_CHECKMARKS, MNC_EXECUTE, MNC_SELECT, WM_MENUCHAR,
};

use crate::kit::droplist::{self, DropLook};
use crate::menu::menuicons::{self, MenuIcon};
use crate::menu::popup::IconAt;
use crate::skin::parts::MenuPick;
use crate::theme::{Color, Era, Theme};

/// The menu colours and font of the skin in use, when it has them.
#[derive(Clone)]
struct Style {
    era: Era,
    back: Color,
    text: Color,
    selection: Color,
    selection_text: Color,
    border: Color,
    disabled: Color,
    /// The light and shadow of 98 / 2000's etched lines and pressed-in words.
    light: Color,
    shadow: Color,
    /// The edge's other two colours, for the menu's frame (the face's light, the dark).
    light_face: Color,
    dark: Color,
    font: Vec<u16>,
    /// The font's size in points.
    points: f32,
}

/// How a skin of today draws its menus.
#[derive(Clone)]
struct Now {
    look: DropLook,
    family: Vec<u16>,
}

/// What a screen reader finds at the start of an item's data to read its words (MSAAMENUINFO):
/// Windows can't tell it the words of an item it doesn't draw.
#[repr(C)]
struct Spoken {
    signature: u32,
    len: u32,
    words: *const u16,
}

impl Default for Spoken {
    fn default() -> Spoken {
        Spoken { signature: 0xAA0D_F00D, len: 0, words: std::ptr::null() }
    }
}

/// One of Glint's items, as the menu draws it.
#[derive(Default)]
#[repr(C)]
struct Item {
    /// (First: see there. Its words are `said`.)
    spoken: Spoken,
    said: Vec<u16>,
    /// The words before a tab, and the key after it ("Ctrl+C"), without the end zero.
    text: Vec<u16>,
    key: Vec<u16>,
    separator: bool,
    default: bool,
    icon: Option<MenuIcon>,
    dot: Option<Color>,
    /// Another app's own picture beside its words, or that it draws one when asked.
    picture: Option<Theirs>,
    /// It opens a submenu.
    opens: bool,
    /// The first or the last of its menu, and whether something in it has a picture, or a tick or
    /// submenu.
    first: bool,
    last: bool,
    pictures: bool,
    marks: bool,
}

/// Another app's picture for its item.
enum Theirs {
    /// A copy of it, and its size in pixels.
    Copy(HBITMAP, i32, i32),
    /// The app draws it (HBMMENU_CALLBACK): its item's id and data, which it wants back.
    Asked(u32, usize),
}

impl Drop for Theirs {
    fn drop(&mut self) {
        if let Theirs::Copy(p, ..) = self {
            // SAFETY: our own copy, in no DC any more.
            let _ = unsafe { DeleteObject(HGDIOBJ(p.0)) };
        }
    }
}

/// An item of one of Windows' own lists, as it was before it was dressed.
struct Was {
    menu: isize,
    pos: u32,
    kind: u32,
    data: usize,
    picture: HBITMAP,
    words: Vec<u16>,
    /// The data it has while it's dressed.
    ours: usize,
}

thread_local! {
    /// The menu on screen is a dressed one (others are Windows' own: a text box's, say).
    static DRESSED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The items of Windows' own lists dressed now.
    static LATE: RefCell<Vec<Was>> = const { RefCell::new(Vec::new()) };
    static STYLE: RefCell<Option<Style>> = const { RefCell::new(None) };
    /// The same for a skin of today (one of the two is set).
    static NOW: RefCell<Option<Now>> = const { RefCell::new(None) };
    /// The items of the menus dressed so far (their addresses are the items' data, so each is
    /// boxed: its address stays put while the list grows). Kept until the next menu is dressed:
    /// by then the last one has closed.
    #[allow(clippy::vec_box)]
    static ITEMS: RefCell<Vec<Box<Item>>> = const { RefCell::new(Vec::new()) };
    /// The brush the menus are filled with (0: none yet).
    static BRUSH: RefCell<isize> = const { RefCell::new(0) };
}

// ---------------------------------------------------------------- 98 / 2000's menu frame
//
// Windows draws a popup menu's frame itself: today's thin grey line and soft shadow. 98 and 2000
// gave menus a raised 3D edge and no shadow, so for those skins every menu window this thread
// makes (class "#32768") is caught as it is made (a hook on the thread's sent messages, the one that
// runs before them: Windows 11 doesn't tell the one after about menus) and its frame drawn again
// after Windows has drawn it (the window's procedure is wrapped).

thread_local! {
    /// The hook watching for menu windows (0: none yet).
    static HOOK: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
    /// The menu windows wrapped so far, their own procedures, and how often each was shaped.
    static WRAPPED: RefCell<Vec<(isize, isize, u8)>> = const { RefCell::new(Vec::new()) };
    /// The menu class's drop shadow was taken off (98 / 2000) and is to come back for other skins.
    static SHADOW_OFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The colours of the frame when the skin is 98 / 2000's: (outer top / left, inner top / left,
/// inner bottom / right, outer bottom / right, face).
fn frame_colours() -> Option<[Color; 5]> {
    STYLE.with(|s| {
        let s = s.borrow();
        let s = s.as_ref().filter(|s| s.era.classic())?;
        Some([s.light_face, s.light, s.shadow, s.dark, s.back])
    })
}

/// The rim's colours in a skin of today: the menu's face, its edge, and whether its corners are
/// round.
fn rim_now() -> Option<(Color, Color, bool)> {
    if crate::menu::popup::high_contrast() {
        return None;
    }
    NOW.with(|n| n.borrow().as_ref().map(|n| (n.look.back, n.look.back.mix(n.look.line.with_alpha(1.0), n.look.line.a), n.look.radius > 3.0)))
}

/// Starts watching for menu windows (once; it stays for the life of the thread, and does nothing
/// for XP's and 7's).
fn watch_menus() {
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowsHookExW, WH_CALLWNDPROC};
    HOOK.with(|h| {
        if h.get() != 0 {
            return;
        }
        // SAFETY: a hook on our own thread, with a procedure of the right signature.
        if let Ok(hook) = unsafe { SetWindowsHookExW(WH_CALLWNDPROC, Some(menu_hook), None, GetCurrentThreadId()) } {
            h.set(hook.0 as isize);
        }
    });
}

/// The hook: a window of the menu class is being made.
unsafe extern "system" fn menu_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetClassLongPtrW, GetClassNameW, SetClassLongPtrW, SetWindowLongPtrW, CS_DROPSHADOW, CWPSTRUCT, GCL_STYLE, GWLP_WNDPROC, HHOOK,
        WM_CREATE,
    };
    // SAFETY: (the whole body) for a hook code of 0 or more, lparam points to the message's
    // CWPSTRUCT; the window is one of this thread's.
    unsafe {
        if code >= 0 && lparam.0 != 0 {
            let m = &*(lparam.0 as *const CWPSTRUCT);
            if m.message == WM_CREATE {
                let mut name = [0u16; 16];
                let n = GetClassNameW(m.hwnd, &mut name) as usize;
                if name[..n] == *"#32768".encode_utf16().collect::<Vec<u16>>() {
                    let classic = DRESSED.with(|d| d.get()) && frame_colours().is_some();
                    let style = GetClassLongPtrW(m.hwnd, GCL_STYLE);
                    if classic && style & CS_DROPSHADOW.0 as usize != 0 {
                        SetClassLongPtrW(m.hwnd, GCL_STYLE, (style & !(CS_DROPSHADOW.0 as usize)) as isize);
                        SHADOW_OFF.with(|s| s.set(true));
                    } else if !classic && SHADOW_OFF.with(|s| s.replace(false)) {
                        SetClassLongPtrW(m.hwnd, GCL_STYLE, (style | CS_DROPSHADOW.0 as usize) as isize);
                    }
                    let key = m.hwnd.0 as isize;
                    if !WRAPPED.with(|w| w.borrow().iter().any(|w| w.0 == key)) {
                        let old = SetWindowLongPtrW(m.hwnd, GWLP_WNDPROC, menu_proc as *const () as isize);
                        if old != 0 {
                            WRAPPED.with(|w| w.borrow_mut().push((key, old, 0)));
                        }
                    }
                }
            }
        }
        let hook = HOOK.with(|h| h.get());
        CallNextHookEx(Some(HHOOK(hook as *mut _)), code, wparam, lparam)
    }
}

/// Asks Windows 11 for the menu's corners and the colour of its edge (older ones have square menus,
/// their edge drawn in [`paint_rim`]).
///
/// # Safety
/// `hwnd` must be a live window.
unsafe fn shape(hwnd: HWND, edge: Color, round: bool) {
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DWMWCP_ROUND};
    let corners = if round { DWMWCP_ROUND } else { DWMWCP_DONOTROUND };
    let edge = cref(edge);
    // SAFETY: both values live across the calls, which are told their size.
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &corners as *const _ as *const _, 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &edge as *const _ as *const _, 4);
    }
}

/// The rim Windows drew round the items, in the menu's own colour, with its edge.
///
/// # Safety
/// `dc` is a DC of the whole window `hwnd`.
unsafe fn paint_rim(hwnd: HWND, dc: HDC, face: Color, edge: Color) {
    use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetWindowRect};
    // SAFETY: (the whole body) plain queries, and plain GDI on the caller's DC.
    unsafe {
        let (mut wr, mut cr) = (RECT::default(), RECT::default());
        if GetWindowRect(hwnd, &mut wr).is_err() || GetClientRect(hwnd, &mut cr).is_err() {
            return;
        }
        let (w, h) = (wr.right - wr.left, wr.bottom - wr.top);
        // (A menu taller than the screen has its arrows in there: only the rim itself is painted.)
        let rim = ((w - cr.right) / 2).clamp(0, 12);
        if rim == 0 || h < 2 * rim {
            return;
        }
        let ring = |k: i32, n: i32, c: Color| {
            fill(dc, RECT { left: k, top: k, right: w - k, bottom: k + n }, c);
            fill(dc, RECT { left: k, top: h - k - n, right: w - k, bottom: h - k }, c);
            fill(dc, RECT { left: k, top: k, right: k + n, bottom: h - k }, c);
            fill(dc, RECT { left: w - k - n, top: k, right: w - k, bottom: h - k }, c);
        };
        ring(0, rim, face);
        ring(0, 1, edge);
    }
}

/// A menu window's procedure, wrapped: Windows' own, then the skin's frame over the edge it drew.
unsafe extern "system" fn menu_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    use windows::Win32::Graphics::Gdi::{GetWindowDC, HDC};
    use windows::Win32::UI::WindowsAndMessaging::{CallWindowProcW, SetWindowLongPtrW, GWLP_WNDPROC, PRF_NONCLIENT, WM_NCDESTROY, WM_NCPAINT, WM_PAINT, WM_PRINT, WM_SHOWWINDOW, WM_WINDOWPOSCHANGED, WNDPROC};
    /// How often a menu window is given its corners.
    const SHAPED_MOST: u8 = 8;
    let key = hwnd.0 as isize;
    let Some(old) = WRAPPED.with(|w| w.borrow().iter().find(|w| w.0 == key).map(|w| w.1)) else {
        return LRESULT(0);
    };
    // SAFETY: (the whole body) `old` is the procedure Windows gave the window, called with its own
    // message; the DCs are this window's (or the one WM_PRINT passed) and released here.
    unsafe {
        let proc: WNDPROC = std::mem::transmute::<isize, WNDPROC>(old);
        if msg == WM_NCDESTROY {
            SetWindowLongPtrW(hwnd, GWLP_WNDPROC, old);
            WRAPPED.with(|w| w.borrow_mut().retain(|w| w.0 != key));
            return CallWindowProcW(proc, hwnd, msg, wparam, lparam);
        }
        let result = CallWindowProcW(proc, hwnd, msg, wparam, lparam);
        // (Not round a menu that Windows draws whole.)
        let dressed = DRESSED.with(|d| d.get());
        let (rim, raised) = (rim_now().filter(|_| dressed), frame_colours().filter(|_| dressed));
        // Windows gives a menu its own corners while it opens: ours have to come after them. (Asked
        // a few times and no more, in case asking makes it paint its edge again.)
        if let Some((_, edge, round)) = rim.filter(|_| matches!(msg, WM_SHOWWINDOW | WM_WINDOWPOSCHANGED | WM_NCPAINT | WM_PAINT)) {
            let again = WRAPPED.with(|w| w.borrow_mut().iter_mut().find(|w| w.0 == key && w.2 < SHAPED_MOST).map(|w| w.2 += 1).is_some());
            if again {
                shape(hwnd, edge, round);
            }
        }
        if rim.is_some() || raised.is_some() {
            let paint = |dc: HDC| match (rim, raised) {
                (Some((face, edge, _)), _) => paint_rim(hwnd, dc, face, edge),
                (None, Some(colours)) => paint_frame(hwnd, dc, colours),
                (None, None) => {}
            };
            match msg {
                WM_NCPAINT | WM_PAINT => {
                    let dc = GetWindowDC(Some(hwnd));
                    if !dc.is_invalid() {
                        paint(dc);
                        ReleaseDC(Some(hwnd), dc);
                    }
                }
                WM_PRINT if lparam.0 as u32 & PRF_NONCLIENT as u32 != 0 && wparam.0 != 0 => paint(HDC(wparam.0 as *mut _)),
                _ => {}
            }
        }
        result
    }
}

/// 98 / 2000's menu frame in the window's outer three pixels: a raised edge and a row of face.
///
/// # Safety
/// `dc` is a DC of the whole window `hwnd`.
unsafe fn paint_frame(hwnd: HWND, dc: HDC, [outer_tl, inner_tl, inner_br, outer_br, face]: [Color; 5]) {
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
    // SAFETY: (the whole body) plain GDI on the caller's DC.
    unsafe {
        let mut wr = RECT::default();
        if GetWindowRect(hwnd, &mut wr).is_err() {
            return;
        }
        let (w, h) = (wr.right - wr.left, wr.bottom - wr.top);
        if w < 8 || h < 8 {
            return;
        }
        // One ring `k` pixels in: `tl` along the top and left, `br` along the bottom and right.
        let ring = |k: i32, tl: Color, br: Color| {
            fill(dc, RECT { left: k, top: k, right: w - k - 1, bottom: k + 1 }, tl);
            fill(dc, RECT { left: k, top: k, right: k + 1, bottom: h - k - 1 }, tl);
            fill(dc, RECT { left: k, top: h - k - 1, right: w - k, bottom: h - k }, br);
            fill(dc, RECT { left: w - k - 1, top: k, right: w - k, bottom: h - k }, br);
        };
        ring(0, outer_tl, outer_br);
        ring(1, inner_tl, inner_br);
        ring(2, face, face);
    }
}

/// Takes the skin's menu look.
pub fn set_style(theme: &Theme) {
    let style = (theme.era.old() && theme.menu.a > 0.0).then(|| {
        let (light, light_face, shadow, dark) = crate::retro::bevel_colours(theme, theme.menu);
        let family = theme.font.split(',').next().unwrap_or("Segoe UI").trim().to_string();
        Style {
            era: theme.era,
            back: theme.menu,
            text: theme.menu_text,
            selection: theme.menu_selection,
            selection_text: theme.menu_selection_text,
            border: theme.menu_border,
            disabled: theme.disabled,
            light,
            shadow,
            light_face,
            dark,
            font: family.encode_utf16().chain(std::iter::once(0)).collect(),
            points: if theme.era == Era::Win7 { 9.0 } else { 8.0 },
        }
    });
    let now = style.is_none().then(|| {
        let look = DropLook::menu(theme);
        let family = look.font.split(',').next().unwrap_or("Segoe UI").trim().encode_utf16().chain(std::iter::once(0)).collect();
        Now { look, family }
    });
    let back = style.as_ref().map(|s| s.back).or(now.as_ref().map(|n| n.look.back));
    if now.is_some() || style.as_ref().is_some_and(|s| s.era.classic()) {
        watch_menus();
    }
    STYLE.with(|s| *s.borrow_mut() = style);
    NOW.with(|n| *n.borrow_mut() = now);
    BRUSH.with(|b| {
        let mut b = b.borrow_mut();
        if *b != 0 {
            // SAFETY: our own brush, no longer selected anywhere.
            unsafe {
                let _ = DeleteObject(HGDIOBJ(*b as *mut _));
            }
            *b = 0;
        }
        if let Some(c) = back {
            // SAFETY: a plain solid brush.
            *b = unsafe { CreateSolidBrush(COLORREF(c.to_colorref())) }.0 as isize;
        }
    });
}

/// Whether menus are drawn here (not in one of Windows' contrast themes, unless the skin is an
/// older Windows').
pub fn on() -> bool {
    STYLE.with(|s| s.borrow().is_some()) || NOW.with(|n| n.borrow().is_some()) && !crate::menu::popup::high_contrast()
}

/// Switches the items of `h` (and of its submenus, but not those in `skip`: Windows' own) to
/// "the owner draws it", and fills the menus with the skin's colour. `icons` says which have a line
/// icon or a dot.
///
/// # Safety
/// `h` must be a live menu.
pub unsafe fn dress(h: HMENU, skip: &[isize], icons: &[IconAt]) {
    if !on() {
        return;
    }
    ITEMS.with(|i| i.borrow_mut().clear());
    DRESSED.with(|d| d.set(true));
    // SAFETY: as for this function.
    unsafe { dress_one(h, skip, icons, false) };
}

/// A list of Windows' own ("Send to", another app's) that opens from a dressed menu and has just
/// filled itself: dressed the same, until [`undress`].
///
/// # Safety
/// `h` must be a live menu.
pub unsafe fn dress_late(h: HMENU) {
    if on() && DRESSED.with(|d| d.get()) {
        // SAFETY: as for this function; the lists in it are dressed when they open themselves.
        unsafe { dress_one(h, &[], &[], true) };
    }
}

/// Gives Windows' own lists their items back as they were: only `h`'s, or all of them (the menu has
/// closed). Before a
/// list fills itself again, and before anything in it is run (its maker looks at its items' data).
///
/// # Safety
/// The menus dressed by [`dress_late`] must still be there.
pub unsafe fn undress(h: Option<HMENU>) {
    if h.is_none() {
        DRESSED.with(|d| d.set(false));
    }
    let mine: Vec<Was> = LATE.with(|l| {
        let mut l = l.borrow_mut();
        let (mine, rest) = l.drain(..).partition(|w| h.is_none_or(|h| h.0 as isize == w.menu));
        *l = rest;
        mine
    });
    for mut w in mine {
        let menu = HMENU(w.menu as *mut _);
        let size = std::mem::size_of::<MENUITEMINFOW>() as u32;
        // SAFETY: (all calls) a live menu, as the caller promised; the words outlive the call.
        unsafe {
            let info = MENUINFO { cbSize: std::mem::size_of::<MENUINFO>() as u32, fMask: MIM_BACKGROUND, ..Default::default() };
            let _ = SetMenuInfo(menu, &info);
            let mut now = MENUITEMINFOW { cbSize: size, fMask: MIIM_DATA, ..Default::default() };
            // (Not one its maker has put something else in the place of.)
            if GetMenuItemInfoW(menu, w.pos, true, &mut now).is_err() || now.dwItemData != w.ours {
                continue;
            }
            let mut set = MENUITEMINFOW { cbSize: size, fMask: MIIM_FTYPE | MIIM_DATA | MIIM_BITMAP, fType: MENU_ITEM_TYPE(w.kind), dwItemData: w.data, hbmpItem: w.picture, ..Default::default() };
            if w.kind & MFT_SEPARATOR.0 == 0 {
                set.fMask |= MIIM_STRING;
                set.dwTypeData = windows::core::PWSTR(w.words.as_mut_ptr());
                set.cch = w.words.len() as u32 - 1;
            }
            let _ = SetMenuItemInfoW(menu, w.pos, true, &set);
        }
    }
}

/// # Safety
/// As for `dress`.
unsafe fn dress_one(h: HMENU, skip: &[isize], icons: &[IconAt], late: bool) {
    // SAFETY: (the whole body) `h` is live; the text buffer outlives the call that fills it.
    unsafe {
        let brush = BRUSH.with(|b| *b.borrow());
        if brush != 0 {
            let info = MENUINFO { cbSize: std::mem::size_of::<MENUINFO>() as u32, fMask: MIM_BACKGROUND, hbrBack: HBRUSH(brush as *mut _), ..Default::default() };
            let _ = SetMenuInfo(h, &info);
        }
        let n = GetMenuItemCount(Some(h)).max(0) as u32;
        let mut ours: Vec<(Was, Box<Item>)> = Vec::new();
        let back = NOW.with(|n| n.borrow().as_ref().map(|n| n.look.back)).or(STYLE.with(|s| s.borrow().as_ref().map(|s| s.back))).unwrap_or(Color::hex(0xffffff));
        for pos in 0..n {
            let mut buf = [0u16; 260];
            let mut mii = MENUITEMINFOW {
                cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_FTYPE | MIIM_STATE | MIIM_ID | MIIM_SUBMENU | MIIM_DATA | MIIM_STRING | MIIM_BITMAP | MIIM_CHECKMARKS,
                dwTypeData: windows::core::PWSTR(buf.as_mut_ptr()),
                cch: buf.len() as u32 - 1,
                ..Default::default()
            };
            if GetMenuItemInfoW(h, pos, true, &mut mii).is_err() {
                continue;
            }
            let sub = mii.hSubMenu.0 as isize;
            if sub != 0 && !late && !skip.contains(&sub) {
                dress_one(mii.hSubMenu, skip, icons, false);
            }
            // Items their maker draws, and pictures, stay as they are.
            if mii.fType.0 & (MFT_OWNERDRAW.0 | MFT_BITMAP.0) != 0 {
                continue;
            }
            let separator = mii.fType.0 & MFT_SEPARATOR.0 != 0;
            let len = buf.iter().position(|&c| c == 0).unwrap_or(0);
            let words = &buf[..len];
            let was = Was { menu: h.0 as isize, pos, kind: mii.fType.0, data: mii.dwItemData, picture: mii.hbmpItem, words: buf[..=len].to_vec(), ours: 0 };
            let (text, key) = match words.iter().position(|&c| c == '\t' as u16) {
                Some(t) => (words[..t].to_vec(), words[t + 1..].to_vec()),
                None => (words.to_vec(), Vec::new()),
            };
            let mark = icons.iter().find(|i| i.menu == h.0 as isize && i.pos == pos);
            let mut item = Box::new(Item {
                text,
                key,
                separator,
                default: mii.fState.0 & MFS_DEFAULT.0 != 0,
                icon: mark.and_then(|m| m.icon),
                dot: mark.and_then(|m| m.dot),
                opens: sub != 0,
                marks: sub != 0 || mii.fState.0 & MFS_CHECKED.0 != 0,
                first: pos == 0,
                last: pos + 1 == n,
                ..Default::default()
            });
            if mark.is_none() && !separator {
                item.picture = if mii.hbmpItem == HBMMENU_CALLBACK {
                    Some(Theirs::Asked(mii.wID, mii.dwItemData))
                } else {
                    copy_of(mii.hbmpItem, back).or_else(|| copy_of(mii.hbmpUnchecked, back))
                };
            }
            item.pictures = item.icon.is_some() || item.dot.is_some() || item.picture.is_some();
            ours.push((was, item));
        }
        let (pictures, marks) = (ours.iter().any(|(_, i)| i.pictures), ours.iter().any(|(_, i)| i.marks));
        for (mut was, mut item) in ours {
            (item.pictures, item.marks) = (pictures, marks);
            item.said = strip_amp(&item.text);
            item.said.push(0);
            (item.spoken.len, item.spoken.words) = (item.said.len() as u32 - 1, item.said.as_ptr());
            let data = &*item as *const Item as usize;
            ITEMS.with(|i| i.borrow_mut().push(item));
            let set = MENUITEMINFOW {
                cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                // (No picture: Windows makes an item that has one as tall as the picture.)
                fMask: MIIM_FTYPE | MIIM_DATA | MIIM_BITMAP,
                fType: MENU_ITEM_TYPE(was.kind | MFT_OWNERDRAW.0),
                dwItemData: data,
                ..Default::default()
            };
            let _ = SetMenuItemInfoW(h, was.pos, true, &set);
            if late {
                was.ours = data;
                LATE.with(|l| l.borrow_mut().push(was));
            }
        }
    }
}

/// A copy of another app's menu picture, with its see-through (a picture without any has the
/// colour of its top left corner taken out). None for no picture, or one of Windows' standard ones.
///
/// # Safety
/// `from` must be a picture or one of Windows' standard numbers.
unsafe fn copy_of(from: HBITMAP, back: Color) -> Option<Theirs> {
    use windows::Win32::Graphics::Gdi::{GetDIBits, GetObjectW, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS};
    /// Bigger than this it's no menu picture.
    const MOST: i32 = 256;
    if (-1..=16).contains(&(from.0 as isize)) {
        return None;
    }
    // SAFETY: (the whole body) `about` and `px` have the sizes the calls are told.
    unsafe {
        let mut about = BITMAP::default();
        let size = std::mem::size_of::<BITMAP>() as i32;
        if GetObjectW(HGDIOBJ(from.0), size, Some(&mut about as *mut _ as *mut _)) != size {
            return None;
        }
        let (w, h) = (about.bmWidth, about.bmHeight.abs());
        if !(1..=MOST).contains(&w) || !(1..=MOST).contains(&h) {
            return None;
        }
        let header = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // the top row first
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let mut info = BITMAPINFO { bmiHeader: header, ..Default::default() };
        let mut px = vec![0u32; (w * h) as usize];
        let dc = GetDC(None);
        let got = GetDIBits(dc, from, 0, h as u32, Some(px.as_mut_ptr() as *mut _), &mut info, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        if got == 0 {
            return None;
        }
        whole(&mut px, about.bmBitsPixel == 32);
        seen_on(&mut px, back);
        crate::menu::popup::picture_of(w as usize, h as usize, &px).map(|p| Theirs::Copy(p, w, h))
    }
}

/// Gives pixels their see-through: they have it (`has`, and some is more than nothing), or all are
/// solid but those of the top left corner's colour.
fn whole(px: &mut [u32], has: bool) {
    if has && px.iter().any(|p| p >> 24 != 0) {
        // (No colour is more than its see-through allows: Windows draws it wrong otherwise.)
        for p in px {
            let a = *p >> 24;
            let c = |at: u32| (*p >> at & 0xff).min(a) << at;
            *p = a << 24 | c(16) | c(8) | c(0);
        }
        return;
    }
    let out = px.first().map_or(0, |p| p & 0xff_ffff);
    for p in px {
        let c = *p & 0xff_ffff;
        *p = if c == out { 0 } else { 0xff00_0000 | c };
    }
}

/// A line icon in greys alone, too close to the menu's colour to be seen (white on a light menu,
/// black on a dark one), gets its lights and darks swapped. (Not a filled picture, such as a white
/// page: that one is meant to be white, and its own lines show it.)
fn seen_on(px: &mut [u32], back: Color) {
    /// The most of its square that lines alone cover.
    const LINES_MOST: f32 = 0.45;
    let (mut light, mut all) = (0.0f32, 0.0f32);
    for p in px.iter() {
        let [a, r, g, b] = p.to_be_bytes();
        if r.max(g).max(b) - r.min(g).min(b) > 24 {
            return;
        }
        light += g as f32;
        all += a as f32;
    }
    let behind = 0.3 * back.r + 0.59 * back.g + 0.11 * back.b;
    if all == 0.0 || all > LINES_MOST * 255.0 * px.len() as f32 || (light / all - behind).abs() > 0.35 {
        return;
    }
    for p in px {
        let a = *p >> 24;
        let c = |at: u32| (a - (*p >> at & 0xff).min(a)) << at;
        *p = a << 24 | c(16) | c(8) | c(0);
    }
}

/// The item behind a menu item's data, if it is one of ours.
fn ours(data: usize) -> bool {
    data != 0 && ITEMS.with(|i| i.borrow().iter().any(|b| &**b as *const Item as usize == data))
}

/// For the windows' message handlers: draws and measures Glint's items while a dressed menu is
/// open. Some(result) when the message was for one of them.
pub fn handle(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    if msg == WM_MENUCHAR {
        return letter(wparam, lparam);
    }
    if (msg != WM_MEASUREITEM && msg != WM_DRAWITEM) || lparam.0 == 0 {
        return None;
    }
    let style = STYLE.with(|s| s.borrow().clone());
    let now = NOW.with(|n| n.borrow().clone());
    // SAFETY: for these two messages lparam points to the struct Windows passed; its first field
    // says what kind of control it is about.
    unsafe {
        if *(lparam.0 as *const u32) != ODT_MENU.0 {
            return None;
        }
        // SAFETY: (the rest) the items stay alive while their menu is open (see ITEMS).
        let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
        if msg == WM_MEASUREITEM {
            let m = &mut *(lparam.0 as *mut MEASUREITEMSTRUCT);
            if !ours(m.itemData) {
                return None;
            }
            let item = &*(m.itemData as *const Item);
            let (w, h) = match (&style, &now) {
                (Some(style), _) => measure(hwnd, style, item, scale),
                (None, Some(now)) => measure_now(hwnd, now, item, scale),
                (None, None) => return None,
            };
            m.itemWidth = w;
            m.itemHeight = h;
            return Some(LRESULT(1));
        }
        let d = &*(lparam.0 as *const DRAWITEMSTRUCT);
        if !ours(d.itemData) {
            return None;
        }
        let item = &*(d.itemData as *const Item);
        match (&style, &now) {
            (Some(style), _) => draw(d, style, item, scale),
            (None, Some(now)) => draw_now(d, now, item, scale),
            (None, None) => return None,
        }
        Some(LRESULT(1))
    }
}

/// A letter pressed in an open menu goes to the item that has it (Windows can't read the words of
/// items it doesn't draw): the one letter marked with "&", or else the first one. One such item is
/// picked, of more the next is lit.
fn letter(wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    let c = char::from_u32((wparam.0 & 0xffff) as u32)?.to_lowercase().next()?;
    let h = HMENU(lparam.0 as *mut _);
    // SAFETY: the menu is the one on screen; the calls fill in `mii`. Its items stay alive while
    // it's open (see ITEMS).
    let (words, lit) = unsafe {
        let n = GetMenuItemCount(Some(h)).max(0) as u32;
        let mut words = Vec::new();
        let mut lit = None;
        for pos in 0..n {
            let mut mii = MENUITEMINFOW { cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32, fMask: MIIM_DATA | MIIM_STATE, ..Default::default() };
            if GetMenuItemInfoW(h, pos, true, &mut mii).is_err() || !ours(mii.dwItemData) {
                continue;
            }
            if mii.fState.0 & MFS_HILITE.0 != 0 {
                lit = Some(pos);
            }
            let item = &*(mii.dwItemData as *const Item);
            if !item.separator && mii.fState.0 & MFS_DISABLED.0 == 0 {
                words.push((pos, String::from_utf16_lossy(&item.text)));
            }
        }
        (words, lit)
    };
    if words.is_empty() {
        return None;
    }
    let (pos, only) = at_letter(&words, lit, c)?;
    let how = if only { MNC_EXECUTE } else { MNC_SELECT };
    Some(LRESULT((how << 16 | pos) as isize))
}

/// The item among `words` (place, words) that `c` goes to from `lit`, and whether it's the only one.
fn at_letter(words: &[(u32, String)], lit: Option<u32>, c: char) -> Option<(u32, bool)> {
    let is = |found: Option<char>| found.and_then(|f| f.to_lowercase().next()) == Some(c);
    let marked = |w: &str| {
        let mut chars = w.chars();
        while let Some(x) = chars.next() {
            if x == '&' {
                match chars.next() {
                    Some('&') => {}
                    other => return other,
                }
            }
        }
        None
    };
    let mut hits: Vec<u32> = words.iter().filter(|(_, w)| is(marked(w))).map(|(p, _)| *p).collect();
    if hits.is_empty() {
        hits = words.iter().filter(|(_, w)| is(w.chars().next())).map(|(p, _)| *p).collect();
    }
    let next = hits.iter().find(|p| lit.is_none_or(|l| **p > l)).or(hits.first())?;
    Some((*next, hits.len() == 1))
}

/// The left column (the check mark's, 7's picture column) and the room after the words.
fn gutters(style: &Style) -> (f32, f32) {
    match style.era {
        Era::Win7 => (30.0, 24.0),
        Era::Xp => (24.0, 22.0),
        _ => (20.0, 20.0),
    }
}

/// # Safety
/// Plain GDI calls on a screen DC of `hwnd`.
unsafe fn measure(hwnd: HWND, style: &Style, item: &Item, scale: f32) -> (u32, u32) {
    if item.separator {
        return (10, ((if style.era == Era::Win7 { 6.0 } else { 9.0 }) * scale).round() as u32);
    }
    // SAFETY: (the whole body) the DC and font are ours and released / deleted here.
    unsafe {
        let dc = GetDC(Some(hwnd));
        let font = make_font(style, scale, item.default);
        let old = SelectObject(dc, HGDIOBJ(font.0));
        let mut size = SIZE::default();
        let mut key = SIZE::default();
        let text = strip_amp(&item.text);
        let _ = GetTextExtentPoint32W(dc, &text, &mut size);
        if !item.key.is_empty() {
            let _ = GetTextExtentPoint32W(dc, &item.key, &mut key);
        }
        SelectObject(dc, old);
        let _ = DeleteObject(HGDIOBJ(font.0));
        ReleaseDC(Some(hwnd), dc);
        let (left, right) = gutters(style);
        let w = (left + 6.0) * scale + size.cx as f32 + if key.cx > 0 { 24.0 * scale + key.cx as f32 } else { 0.0 } + right * scale;
        let h = (if style.era == Era::Win7 { 22.0 } else { 19.0 }) * scale;
        (w.round() as u32, h.round() as u32)
    }
}

/// Where an item of today's look has its things, in pixels from its left (and right) edge.
struct Across {
    /// The box round it when it's lit.
    row: i32,
    icon: i32,
    words: i32,
    end: i32,
    mark: i32,
}

/// (The menu's window has a rim of its own, [`RIM`]: with it, the same places as in droplist.rs.)
fn across(item: &Item, scale: f32) -> Across {
    let px = |v: f32| (v * scale).round() as i32;
    let row = droplist::EDGE - RIM;
    let first = row + droplist::SIDE;
    Across {
        row: px(row),
        icon: px(first),
        words: px(first + if item.pictures { droplist::ICON + droplist::ICON_GAP } else { 0.0 }),
        end: px(first + if item.marks { droplist::END_W } else { 0.0 }),
        mark: px(first + 5.0),
    }
}

/// About how wide the edge is that Windows keeps round a menu's items, in DIPs.
const RIM: f32 = 3.0;

/// # Safety
/// As for `measure`.
unsafe fn measure_now(hwnd: HWND, now: &Now, item: &Item, scale: f32) -> (u32, u32) {
    let px = |v: f32| (v * scale).round() as i32;
    let ends = px(droplist::EDGE - RIM) * (item.first as i32 + item.last as i32);
    if item.separator {
        return (10, (px(now.look.line_h) + ends) as u32);
    }
    // SAFETY: (the whole body) the DC and font are ours and released / deleted here.
    unsafe {
        let dc = GetDC(Some(hwnd));
        let font = font_now(now, scale);
        let old = SelectObject(dc, HGDIOBJ(font.0));
        let wide = |t: &[u16]| {
            let mut size = SIZE::default();
            if !t.is_empty() {
                let _ = GetTextExtentPoint32W(dc, t, &mut size);
            }
            size.cx
        };
        let (words, key) = (wide(&strip_amp(&item.text)), wide(&item.key));
        SelectObject(dc, old);
        let _ = DeleteObject(HGDIOBJ(font.0));
        ReleaseDC(Some(hwnd), dc);
        let at = across(item, scale);
        let w = at.words + words + if key > 0 { px(droplist::KEYS_GAP) + key } else { 0 } + at.end;
        (w.max(px(150.0)) as u32, (px(now.look.row_h) + ends) as u32)
    }
}

/// # Safety
/// Creates a GDI font; the caller deletes it.
unsafe fn font_now(now: &Now, scale: f32) -> HFONT {
    use windows::Win32::Graphics::Gdi::{CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS};
    let height = -((crate::theme::size::FONT * scale).round() as i32);
    // SAFETY: the face name is zero-terminated and outlives the call.
    unsafe { CreateFontW(height, 0, 0, 0, FW_NORMAL.0 as i32, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, PCWSTR(now.family.as_ptr())) }
}

/// An item of today's look (as `kit::droplist` paints a row).
///
/// # Safety
/// Plain GDI calls on the DC in `d`.
unsafe fn draw_now(d: &DRAWITEMSTRUCT, now: &Now, item: &Item, scale: f32) {
    let look = &now.look;
    let px = |v: f32| (v * scale).round() as i32;
    let (w, h) = (d.rcItem.right - d.rcItem.left, d.rcItem.bottom - d.rcItem.top);
    let selected = d.itemState.0 & ODS_SELECTED.0 != 0;
    let disabled = d.itemState.0 & (ODS_GRAYED.0 | ODS_DISABLED.0) != 0;
    let checked = d.itemState.0 & ODS_CHECKED.0 != 0;
    // SAFETY: (the whole body) the picture, its DC and the other GDI objects are made and let go
    // here; the DC drawn on in the end is Windows'.
    unsafe {
        // (Drawn whole first, so nothing flickers.)
        let dc = CreateCompatibleDC(Some(d.hDC));
        let sheet = CreateCompatibleBitmap(d.hDC, w, h);
        let old_sheet = SelectObject(dc, HGDIOBJ(sheet.0));
        fill(dc, RECT { left: 0, top: 0, right: w, bottom: h }, look.back);
        let at = across(item, scale);
        let ends = px(droplist::EDGE - RIM);
        let top = if item.first { ends } else { 0 };
        let bottom = h - if item.last { ends } else { 0 };
        let mid = (top + bottom) / 2;
        let solid = |c: Color| look.back.mix(c.with_alpha(1.0), c.a);
        if item.separator {
            if look.gap_line {
                hline(dc, at.row + px(8.0), w - at.row - px(8.0), mid, look.back.mix(look.line.with_alpha(1.0), look.line.a * 0.7));
            }
        } else {
            let accent = look.pick_look == MenuPick::Accent;
            let hot = selected && !disabled;
            let lit = hot && accent;
            if hot {
                let c = solid(if accent { look.pick } else { look.tint });
                round_box(dc, RECT { left: at.row, top, right: w - at.row, bottom }, look.row_radius() * scale, c);
                if look.pick_look == MenuPick::TintLine {
                    fill(dc, RECT { left: at.row, top, right: at.row + px(droplist::PICK_LINE_W), bottom }, look.pick);
                }
            }
            let ink = |on: Color| if lit { look.on_pick } else if disabled { look.muted } else { on };
            let side = menuicons::side_at(scale);
            let (x, y) = (at.icon, mid - side as i32 / 2);
            if let Some(icon) = item.icon {
                let c = if hot && !accent { look.pick } else { ink(look.muted) };
                menuicons::draw(dc, icon, x, y, side, if disabled { c.with_alpha(c.a * 0.5) } else { c });
            } else if let Some(c) = item.dot {
                let r = 5.0 * scale;
                let c = if disabled { solid(c.with_alpha(0.5)) } else { c };
                round_box(dc, RECT { left: x + px(3.0), top: mid - px(5.0), right: x + px(3.0) + px(10.0), bottom: mid - px(5.0) + px(10.0) }, r, c);
            }
            if let Some(p) = &item.picture {
                draw_theirs(dc, d, p, x, mid, side as i32, disabled);
            }
            let font = font_now(now, scale);
            let old = SelectObject(dc, HGDIOBJ(font.0));
            SetBkMode(dc, TRANSPARENT);
            let mut rc = RECT { left: at.words, top, right: w - at.end, bottom };
            let flags = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX;
            SetTextColor(dc, cref(solid(ink(look.text))));
            DrawTextW(dc, &mut strip_amp(&item.text), &mut rc, DT_LEFT | flags);
            if !item.key.is_empty() {
                SetTextColor(dc, cref(solid(ink(look.muted))));
                DrawTextW(dc, &mut item.key.clone(), &mut rc, DT_RIGHT | flags);
            }
            SelectObject(dc, old);
            let _ = DeleteObject(HGDIOBJ(font.0));
            let mark = if item.opens { Some((MenuIcon::Opens, look.muted)) } else { checked.then_some((MenuIcon::Tick, look.accent)) };
            if let Some((icon, c)) = mark {
                menuicons::draw(dc, icon, w - at.mark - side as i32 / 2, y, side, ink(c));
            }
        }
        let _ = BitBlt(d.hDC, d.rcItem.left, d.rcItem.top, w, h, Some(dc), 0, 0, SRCCOPY);
        SelectObject(dc, old_sheet);
        let _ = DeleteObject(HGDIOBJ(sheet.0));
        let _ = DeleteDC(dc);
        // Windows draws a submenu's arrow over the item afterwards, in its own colour: not here.
        ExcludeClipRect(d.hDC, d.rcItem.left, d.rcItem.top, d.rcItem.right, d.rcItem.bottom);
    }
}

/// Another app's picture, in the `n` pixels wide place of an icon at `x`, its middle at `mid`.
///
/// # Safety
/// As for [`ask_for_picture`].
unsafe fn draw_theirs(dc: HDC, d: &DRAWITEMSTRUCT, picture: &Theirs, x: i32, mid: i32, n: i32, disabled: bool) {
    match picture {
        Theirs::Copy(p, w, h) => {
            // (At its own size when it fits, else shrunk to it.)
            let k = (n as f32 / *w.max(h) as f32).min(1.0);
            let (dw, dh) = ((*w as f32 * k).round() as i32, (*h as f32 * k).round() as i32);
            let (left, top) = (x + (n - dw) / 2, mid - dh / 2);
            // SAFETY: as for this function; the picture is our own copy.
            unsafe { menuicons::blend(dc, *p, (*w, *h), RECT { left, top, right: left + dw, bottom: top + dh }, if disabled { 110 } else { 255 }) };
        }
        // SAFETY: as for this function.
        Theirs::Asked(id, data) => unsafe { ask_for_picture(dc, d, *id, *data, RECT { left: x, top: mid - n / 2, right: x + n, bottom: mid - n / 2 + n }) },
    }
}

/// Has another app draw its item's picture in `to`, as Windows' own menus do.
///
/// # Safety
/// `dc` is a live DC, `d` the message about the item.
unsafe fn ask_for_picture(dc: HDC, d: &DRAWITEMSTRUCT, id: u32, data: usize, to: RECT) {
    let mut size = MEASUREITEMSTRUCT { CtlType: ODT_MENU, itemID: id, itemData: data, ..Default::default() };
    if crate::menu::popup::forward(WM_MEASUREITEM, WPARAM(0), LPARAM(&mut size as *mut _ as isize)).is_none() {
        return;
    }
    let (w, h) = (size.itemWidth as i32, size.itemHeight as i32);
    let (x, y) = ((to.left + to.right - w) / 2, (to.top + to.bottom - h) / 2);
    let draw = DRAWITEMSTRUCT { itemID: id, itemData: data, hDC: dc, rcItem: RECT { left: x, top: y, right: x + w, bottom: y + h }, ..*d };
    let _ = crate::menu::popup::forward(WM_DRAWITEM, WPARAM(0), LPARAM(&draw as *const _ as isize));
}

/// A box with round, smooth corners in `c`.
///
/// # Safety
/// As for `fill`.
unsafe fn round_box(dc: HDC, rc: RECT, r: f32, c: Color) {
    let (w, h) = ((rc.right - rc.left).max(0) as usize, (rc.bottom - rc.top).max(0) as usize);
    let r = r.min(w as f32 / 2.0).min(h as f32 / 2.0).max(0.5);
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    // How much of the pixel in column `x` of row `y` the box covers.
    let cover = |x: usize, y: usize| {
        let away = |v: usize, all: usize| (r - (v as f32 + 0.5)).max(v as f32 + 0.5 - (all as f32 - r)).max(0.0);
        (r + 0.5 - away(x, w).hypot(away(y, h))).clamp(0.0, 1.0)
    };
    let px: Vec<u32> = (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .map(|(x, y)| {
            let a = cover(x, y);
            byte(a) << 24 | byte(a * c.r) << 16 | byte(a * c.g) << 8 | byte(a * c.b)
        })
        .collect();
    let Some(p) = crate::menu::popup::picture_of(w, h, &px) else { return };
    // SAFETY: our own picture, deleted here.
    unsafe {
        menuicons::blend(dc, p, (w as i32, h as i32), rc, 255);
        let _ = DeleteObject(HGDIOBJ(p.0));
    }
}

/// The words without their "&" marks (for measuring).
fn strip_amp(text: &[u16]) -> Vec<u16> {
    let amp = '&' as u16;
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if text[i] == amp && i + 1 < text.len() {
            i += 1;
        }
        out.push(text[i]);
        i += 1;
    }
    out
}

/// # Safety
/// Creates a GDI font; the caller deletes it.
unsafe fn make_font(style: &Style, scale: f32, bold: bool) -> HFONT {
    let height = -((style.points * 96.0 / 72.0 * scale).round() as i32);
    // SAFETY: the face name is zero-terminated and outlives the call.
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            if bold { FW_BOLD.0 as i32 } else { FW_NORMAL.0 as i32 },
            0,
            0,
            0,
            windows::Win32::Graphics::Gdi::DEFAULT_CHARSET,
            windows::Win32::Graphics::Gdi::OUT_DEFAULT_PRECIS,
            windows::Win32::Graphics::Gdi::CLIP_DEFAULT_PRECIS,
            // 98 / 2000 drew menus in crisp, unsmoothed letters.
            if style.era.classic() { windows::Win32::Graphics::Gdi::NONANTIALIASED_QUALITY } else { windows::Win32::Graphics::Gdi::CLEARTYPE_QUALITY },
            0,
            PCWSTR(style.font.as_ptr()),
        )
    }
}

fn cref(c: Color) -> COLORREF {
    COLORREF(c.to_colorref())
}

/// # Safety
/// Plain GDI calls on the DC Windows passed.
unsafe fn fill(dc: HDC, rc: RECT, c: Color) {
    // SAFETY: a brush made and deleted here.
    unsafe {
        let b = CreateSolidBrush(cref(c));
        FillRect(dc, &rc, b);
        let _ = DeleteObject(HGDIOBJ(b.0));
    }
}

/// # Safety
/// As for `fill`.
unsafe fn hline(dc: HDC, x0: i32, x1: i32, y: i32, c: Color) {
    // SAFETY: as for this function.
    unsafe { fill(dc, RECT { left: x0, top: y, right: x1, bottom: y + 1 }, c) };
}

/// # Safety
/// Plain GDI calls on the DC in `d`.
unsafe fn draw(d: &DRAWITEMSTRUCT, style: &Style, item: &Item, scale: f32) {
    let dc = d.hDC;
    let rc = d.rcItem;
    let px = |v: f32| (v * scale).round() as i32;
    let selected = d.itemState.0 & ODS_SELECTED.0 != 0;
    let disabled = d.itemState.0 & (ODS_GRAYED.0 | ODS_DISABLED.0) != 0;
    let checked = d.itemState.0 & ODS_CHECKED.0 != 0;
    let (left, _) = gutters(style);
    // SAFETY: (the whole body) GDI objects made here are deleted here; the DC is Windows'.
    unsafe {
        fill(dc, rc, style.back);
        if style.era == Era::Win7 {
            // The picture column and its double line.
            let x = rc.left + px(left) - px(2.0);
            fill(dc, RECT { left: rc.left, top: rc.top, right: x, bottom: rc.bottom }, Color::hex(0xf1f1f1));
            fill(dc, RECT { left: x, top: rc.top, right: x + 1, bottom: rc.bottom }, Color::hex(0xe2e3e3));
            fill(dc, RECT { left: x + 1, top: rc.top, right: x + 2, bottom: rc.bottom }, Color::hex(0xffffff));
        }
        if item.separator {
            let y = (rc.top + rc.bottom) / 2;
            match style.era {
                Era::Win98 | Era::Win2000 => {
                    hline(dc, rc.left + 1, rc.right - 1, y - 1, style.shadow);
                    hline(dc, rc.left + 1, rc.right - 1, y, style.light);
                }
                Era::Win7 => {
                    let x = rc.left + px(left) + px(2.0);
                    hline(dc, x, rc.right, y - 1, Color::hex(0xe0e0e0));
                    hline(dc, x, rc.right, y, Color::hex(0xffffff));
                }
                _ => hline(dc, rc.left + px(2.0), rc.right - px(2.0), y, style.border),
            }
            return;
        }
        let lit = selected && (!disabled || style.era.classic());
        let mut ink = style.text;
        if lit {
            match style.era {
                Era::Win7 => {
                    let r = RECT { left: rc.left + px(2.0), top: rc.top, right: rc.right - px(2.0), bottom: rc.bottom };
                    fill(dc, RECT { left: r.left + 1, top: r.top + 1, right: r.right - 1, bottom: r.bottom - 1 }, style.selection);
                    let pen = CreatePen(PS_SOLID, 1, COLORREF(Color::hex(0xaecff7).to_colorref()));
                    let old_pen = SelectObject(dc, HGDIOBJ(pen.0));
                    let old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
                    let _ = RoundRect(dc, r.left, r.top, r.right, r.bottom, px(4.0), px(4.0));
                    SelectObject(dc, old_brush);
                    SelectObject(dc, old_pen);
                    let _ = DeleteObject(HGDIOBJ(pen.0));
                    ink = style.selection_text;
                }
                _ => {
                    fill(dc, rc, style.selection);
                    ink = style.selection_text;
                }
            }
        }
        let font = make_font(style, scale, item.default);
        let old = SelectObject(dc, HGDIOBJ(font.0));
        SetBkMode(dc, TRANSPARENT);
        let mut text_rc = RECT { left: rc.left + px(left + 6.0), top: rc.top, right: rc.right - px(20.0), bottom: rc.bottom };
        let mut text = strip_amp(&item.text);
        let mut key = item.key.clone();
        // A menu opened with the mouse shows no underlined letters (Windows 2000 and later).
        let flags = DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX;
        if disabled && style.era.classic() && !lit {
            // Pressed into the face: a light copy one pixel down and right, the shadow over it.
            SetTextColor(dc, cref(style.light));
            let mut moved = RECT { left: text_rc.left + 1, top: text_rc.top + 1, right: text_rc.right + 1, bottom: text_rc.bottom + 1 };
            DrawTextW(dc, &mut text, &mut moved, flags);
            ink = style.shadow;
        } else if disabled {
            ink = if style.era.classic() { style.shadow } else { style.disabled };
        }
        SetTextColor(dc, cref(ink));
        DrawTextW(dc, &mut text, &mut text_rc, flags);
        if !key.is_empty() {
            let mut key_rc = RECT { left: rc.left, top: rc.top, right: rc.right - px(20.0), bottom: rc.bottom };
            DrawTextW(dc, &mut key, &mut key_rc, DT_RIGHT | DT_SINGLELINE | DT_VCENTER);
        }
        SelectObject(dc, old);
        let _ = DeleteObject(HGDIOBJ(font.0));
        if checked {
            // The tick: Windows' 7 by 7 one, every column 3 pixels tall.
            let s = scale.max(1.0).round() as i32;
            let (x0, y0) = (rc.left + px(left / 2.0) - 3 * s, (rc.top + rc.bottom) / 2 - 3 * s);
            for (col, top) in [(0, 2), (1, 3), (2, 4), (3, 3), (4, 2), (5, 1), (6, 0)] {
                let x = x0 + col * s;
                let y = y0 + top * s;
                fill(dc, RECT { left: x, top: y, right: x + s, bottom: y + 3 * s }, ink);
            }
        } else if let Some(c) = item.dot {
            let (x, y, n) = (rc.left + px(left / 2.0 - 5.0), (rc.top + rc.bottom) / 2 - px(5.0), px(10.0));
            round_box(dc, RECT { left: x, top: y, right: x + n, bottom: y + n }, n as f32 / 2.0, c);
        } else if let Some(icon) = item.icon {
            let side = menuicons::side_at(scale);
            // The middle of the left column (7's ends at its double line).
            let column = if style.era == Era::Win7 { px(left) - px(2.0) } else { px(left) + px(2.0) };
            let (x, y) = (rc.left + (column - side as i32) / 2, (rc.top + rc.bottom - side as i32) / 2);
            if disabled && style.era.classic() && !lit {
                // Pressed in, as its words are.
                menuicons::draw(dc, icon, x + 1, y + 1, side, style.light);
            }
            menuicons::draw(dc, icon, x, y, side, ink);
        } else if let Some(p) = &item.picture {
            let side = menuicons::side_at(scale) as i32;
            let column = if style.era == Era::Win7 { px(left) - px(2.0) } else { px(left) + px(2.0) };
            draw_theirs(dc, d, p, rc.left + (column - side) / 2, (rc.top + rc.bottom) / 2, side, disabled);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_letter_goes_to_the_item_that_has_it() {
        let words: Vec<(u32, String)> = ["Open", "Cut", "Copy", "Open with &Code", "Fish && chips"].iter().zip(0..).map(|(w, n)| (n, w.to_string())).collect();
        assert_eq!(at_letter(&words, None, 'c'), Some((3, true)), "the marked letter first");
        assert_eq!(at_letter(&words, None, 'o'), Some((0, false)));
        assert_eq!(at_letter(&words, Some(0), 'o'), Some((3, false)), "the next one");
        assert_eq!(at_letter(&words, Some(3), 'o'), Some((0, false)), "round the end");
        assert_eq!(at_letter(&words, None, 'f'), Some((4, true)));
        assert_eq!(at_letter(&words, None, 'z'), None);
    }

    #[test]
    fn a_grey_picture_is_seen_on_any_menu() {
        let (white, black) = (Color::hex(0xffffff), Color::hex(0x141317));
        let mut px = [0, 0xffff_ffff, 0x8080_8080, 0];
        seen_on(&mut px, black);
        assert_eq!(px, [0, 0xffff_ffff, 0x8080_8080, 0], "white lines on a dark menu stay");
        seen_on(&mut px, white);
        assert_eq!(px, [0, 0xff00_0000, 0x8000_0000, 0], "and are black on a light one");
        let mut page = [0xffff_ffff, 0xffff_ffff, 0xff80_8080, 0];
        seen_on(&mut page, white);
        assert_eq!(page, [0xffff_ffff, 0xffff_ffff, 0xff80_8080, 0], "a white page stays a white page");
        let mut colours = [0xffff_ffff, 0xffff_2020, 0, 0, 0, 0];
        seen_on(&mut colours, white);
        assert_eq!(colours, [0xffff_ffff, 0xffff_2020, 0, 0, 0, 0], "a picture in colour stays");
    }

    #[test]
    fn windows_own_lists_get_their_items_back() {
        use windows::Win32::UI::WindowsAndMessaging::{AppendMenuW, CreatePopupMenu, DestroyMenu, MF_SEPARATOR, MF_STRING};
        set_style(&Theme::dark());
        // SAFETY: menus made, looked at and destroyed here.
        unsafe {
            let (ours, theirs) = (CreatePopupMenu().unwrap(), CreatePopupMenu().unwrap());
            AppendMenuW(ours, MF_STRING, 1, windows::core::w!("Open")).unwrap();
            AppendMenuW(theirs, MF_STRING, 7, windows::core::w!("Documents")).unwrap();
            AppendMenuW(theirs, MF_SEPARATOR, 0, None).unwrap();
            let size = std::mem::size_of::<MENUITEMINFOW>() as u32;
            let data = MENUITEMINFOW { cbSize: size, fMask: MIIM_DATA | MIIM_BITMAP, dwItemData: 1234, hbmpItem: HBMMENU_CALLBACK, ..Default::default() };
            SetMenuItemInfoW(theirs, 0, true, &data).unwrap();
            let look = || {
                let mut buf = [0u16; 40];
                let mut mii = MENUITEMINFOW { cbSize: size, fMask: MIIM_FTYPE | MIIM_DATA | MIIM_BITMAP | MIIM_STRING, dwTypeData: windows::core::PWSTR(buf.as_mut_ptr()), cch: 39, ..Default::default() };
                GetMenuItemInfoW(theirs, 0, true, &mut mii).unwrap();
                (mii.fType.0 & MFT_OWNERDRAW.0 != 0, mii.dwItemData, mii.hbmpItem.0 as isize, String::from_utf16_lossy(&buf[..9]))
            };
            let before = look();
            dress(ours, &[], &[]);
            dress_late(theirs);
            let dressed = look();
            assert!(dressed.0 && dressed.1 != 1234 && dressed.2 == 0, "{dressed:?}");
            // (What a screen reader reads.)
            let spoken = &*(dressed.1 as *const Spoken);
            assert_eq!((spoken.signature, String::from_utf16_lossy(std::slice::from_raw_parts(spoken.words, spoken.len as usize))), (0xAA0D_F00D, "Documents".to_string()));
            undress(None);
            assert_eq!(look(), before);
            assert_eq!(before, (false, 1234, -1, "Documents".to_string()));
            let _ = DestroyMenu(ours);
            let _ = DestroyMenu(theirs);
        }
    }

    #[test]
    fn another_apps_picture_keeps_or_gets_its_see_through() {
        let mut own = [0x8040_2010, 0x10ff_0000, 0];
        whole(&mut own, true);
        assert_eq!(own, [0x8040_2010, 0x1010_0000, 0], "no colour over its see-through");
        // None of its own: the corner's colour goes, the rest is solid.
        let mut plain = [0x00c0_c0c0, 0x0012_3456, 0x00c0_c0c0];
        whole(&mut plain, false);
        assert_eq!(plain, [0, 0xff12_3456, 0]);
    }
}
