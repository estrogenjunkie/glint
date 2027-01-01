//! What the skin editor does outside its own messages: showing and closing its window, and everything
//! that waits for an answer (drop-down lists, Windows' file dialogs), which the main window runs for it
//! afterwards; and the work done in the background, with where its results wait.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MonitorFromRect, MonitorFromWindow, RedrawWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST, RDW_ALLCHILDREN, RDW_INVALIDATE,
    RDW_UPDATENOW,
};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, FileSaveDialog, IFileOpenDialog, IFileSaveDialog, IShellItem, SHCreateItemFromParsingName, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM,
    FOS_OVERWRITEPROMPT, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, GetWindow, IsIconic, PostMessageW, SetWindowPos, ShowWindow, GW_OWNER, SWP_NOACTIVATE, SWP_NOZORDER, SW_RESTORE, SW_SHOW, WM_APP,
};

use super::pictures::Small;
use crate::app::AppState;
use crate::frame::{self, place_visible, visible_rect};
use crate::kit::droplist::{self, DropList};
use crate::skin;
use crate::ui::{Command, Menu, Rect};

/// A background result waits in RESULTS.
pub const WM_APP_BG: u32 = WM_APP + 82;
/// How big the window is at first (DIPs).
const W: f32 = 1120.0;
const H: f32 = 660.0;

/// Something the main window does for this window after the message (see the module comment).
#[derive(Clone, Debug)]
pub enum Job {
    /// Show this window (just made) here, cloaked until its first frame.
    Show(RECT),
    /// Bring it to the front ("Edit skins" while it's open).
    Activate,
    /// A button's menu, at `menu.at` (this window's client DIPs).
    Menu(Menu),
    /// A drop-down's list under the box at this rect (client DIPs).
    Drop(DropList, Rect),
    /// Windows' "Open" dialog for a skin file.
    Import,
    /// Windows' "Save as" dialog, suggesting this file name.
    Export(String),
    /// Windows' "Open" dialog for a wallpaper, starting in this folder.
    Picture(Option<PathBuf>),
    /// Put the window here (after a DPI change).
    Place(RECT),
    Close,
}

/// What a job brought back.
#[derive(Clone, Debug, PartialEq)]
pub enum JobDone {
    Nothing,
    /// The item picked in a menu or a list (0: none).
    Picked(u32),
    Import(PathBuf),
    Export(PathBuf),
    Picture(PathBuf),
}

/// What the main window should do after this window handled something.
#[derive(Clone, Debug)]
pub enum Ask {
    Command(Command),
    Job(Job),
    /// Paint the main window again (the skin it shows changed).
    RedrawMain,
}

/// Results of background work.
#[derive(Debug)]
pub enum Bg {
    /// A skin file read for "Import", with the pictures and the other half it needs brought in (or why
    /// it couldn't be read).
    Imported(Result<skin::Import, String>),
    /// The skins folder exists now: open it in a tab.
    Open(PathBuf),
    /// The pictures next to the skin (in `dir`), newest first.
    Nearby { dir: PathBuf, found: Vec<PathBuf> },
    /// A picture read small, no bigger than `side` (None: it can't be read, or `too_big`).
    Read { path: String, side: u32, small: Option<Small>, too_big: bool },
}

/// Background results waiting for their window: (the window's number, the result).
static RESULTS: Mutex<Vec<(u64, Bg)>> = Mutex::new(Vec::new());

static NEXT_SERIAL: AtomicU64 = AtomicU64::new(1);

/// The number of the skin editor that is open (0: none).
static OPEN_SERIAL: AtomicU64 = AtomicU64::new(0);

/// Takes out of `results` the imports whose window is gone (any number but `open`): the skins are
/// still added, by the window open now or by the main window, so a picture and folder copied in
/// are never left without their skin.
pub fn take_left_imports_from(results: &mut Vec<(u64, Bg)>, open: u64) -> Vec<Result<skin::Import, String>> {
    let mut left = Vec::new();
    let mut i = 0;
    while i < results.len() {
        if results[i].0 != open && matches!(results[i].1, Bg::Imported(_)) {
            if let (_, Bg::Imported(import)) = results.remove(i) {
                left.push(import);
            }
        } else {
            i += 1;
        }
    }
    left
}

/// Adds the skins of imports that finished after their skin editor closed (the main window calls
/// this when it hears of it, and when the skin editor closes). Returns what to say.
pub fn take_left_imports(app: &mut AppState) -> Vec<String> {
    let left = take_left_imports_from(&mut RESULTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner), OPEN_SERIAL.load(Ordering::SeqCst));
    left.into_iter()
        .filter_map(|import| match import {
            Ok(import) => Some(app.skins.take_import(import).1),
            Err(why) => Some(why),
        })
        .filter(|s| !s.is_empty())
        .collect()
}

/// The skin editor is gone: imports still running hand their skin to the main window.
pub fn closed() {
    OPEN_SERIAL.store(0, Ordering::SeqCst);
}

/// Hands a background result to the window (by its handle and number) and wakes it.
pub fn post(hwnd: isize, serial: u64, bg: Bg) {
    RESULTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((serial, bg));
    // SAFETY: posting to a window by handle; if it's gone the message is simply dropped.
    unsafe {
        let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_APP_BG, WPARAM(0), LPARAM(0));
    }
}

/// A new window's number; imports finish into that window from now on.
pub fn open() -> u64 {
    let serial = NEXT_SERIAL.fetch_add(1, Ordering::Relaxed);
    OPEN_SERIAL.store(serial, Ordering::SeqCst);
    serial
}

/// Whether window `serial` is the one that is open.
pub fn is_open(serial: u64) -> bool {
    OPEN_SERIAL.load(Ordering::SeqCst) == serial
}

/// Everything that waits for window `serial`, and the imports of windows closed before they finished.
#[allow(clippy::type_complexity)]
pub fn take_results(serial: u64) -> (Vec<Result<skin::Import, String>>, Vec<Bg>) {
    let mut all = RESULTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let left = take_left_imports_from(&mut all, serial);
    (left, std::mem::take(&mut *all).into_iter().filter(|(n, _)| *n == serial).map(|(_, b)| b).collect())
}

/// Runs a job for the window `hwnd` (no state is touched: the main window calls this outside its
/// guard, since lists, menus and the file dialogs run their own message loop).
pub fn run_job(hwnd: HWND, scale: f32, job: Job, show_menu: fn(HWND, &Menu, f32) -> u32) -> JobDone {
    // SAFETY: window operations on our own window, with no borrow of any state held.
    unsafe {
        match job {
            Job::Show(r) => {
                frame::cloak(hwnd, true);
                let _ = ShowWindow(hwnd, SW_SHOW);
                // (Put there again now that Windows knows its borders.)
                place_visible(hwnd, (r.left, r.top, r.right - r.left, r.bottom - r.top));
                let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN);
                frame::cloak(hwnd, false);
                let _ = frame::testhide::front(hwnd);
            }
            Job::Activate => {
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                let _ = frame::testhide::front(hwnd);
            }
            Job::Menu(menu) => return JobDone::Picked(show_menu(hwnd, &menu, scale)),
            Job::Drop(mut list, at) => {
                let mut corners = [POINT { x: (at.x * scale).round() as i32, y: (at.y * scale).round() as i32 }, POINT { x: (at.right() * scale).round() as i32, y: (at.bottom() * scale).round() as i32 }];
                for p in &mut corners {
                    let _ = ClientToScreen(hwnd, p);
                }
                list.under = RECT { left: corners[0].x, top: corners[0].y, right: corners[1].x, bottom: corners[1].y };
                return JobDone::Picked(droplist::show(hwnd, &list));
            }
            Job::Import => return open_file(hwnd).map_or(JobDone::Nothing, JobDone::Import),
            Job::Export(name) => return save_file(hwnd, &name).map_or(JobDone::Nothing, JobDone::Export),
            Job::Picture(start) => return open_picture(hwnd, start.as_deref()).map_or(JobDone::Nothing, JobDone::Picture),
            Job::Place(r) => {
                let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            Job::Close => {
                // The main window gets the focus back (not whatever Windows would pick).
                if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
                    let _ = frame::testhide::front(owner);
                }
                let _ = DestroyWindow(hwnd);
            }
        }
    }
    JobDone::Nothing
}

/// The file types the file dialogs offer.
fn filters() -> [COMDLG_FILTERSPEC; 3] {
    [
        COMDLG_FILTERSPEC { pszName: w!("Skins (*.glint, *.zip)"), pszSpec: w!("*.glint;*.zip") },
        COMDLG_FILTERSPEC { pszName: w!("Text files (*.txt)"), pszSpec: w!("*.txt") },
        COMDLG_FILTERSPEC { pszName: w!("All files"), pszSpec: w!("*.*") },
    ]
}

/// The file types "Export" offers: a skin with its wallpaper (a zip) first when it has one.
fn save_filters(zip: bool) -> Vec<COMDLG_FILTERSPEC> {
    let packed = COMDLG_FILTERSPEC { pszName: w!("Skin with its wallpaper (*.zip)"), pszSpec: w!("*.zip") };
    let plain = COMDLG_FILTERSPEC { pszName: w!("Skin only (*.glint)"), pszSpec: w!("*.glint") };
    let all = COMDLG_FILTERSPEC { pszName: w!("All files"), pszSpec: w!("*.*") };
    if zip { vec![packed, plain, all] } else { vec![plain, all] }
}

/// Windows' "Open" dialog for a skin file. None if cancelled.
fn open_file(owner: HWND) -> Option<PathBuf> {
    // SAFETY: COM is set up on this (the UI) thread (main.rs); the interfaces are released when
    // dropped and the returned string is freed with CoTaskMemFree.
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let options = dialog.GetOptions().ok()?;
        let _ = dialog.SetOptions(options | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST);
        let _ = dialog.SetTitle(w!("Import a skin"));
        let _ = dialog.SetFileTypes(&filters());
        dialog.Show(Some(owner)).ok()?;
        let name = dialog.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let text = name.to_string().ok();
        CoTaskMemFree(Some(name.0 as *const _));
        text.filter(|t| !t.is_empty()).map(PathBuf::from)
    }
}

/// Windows' "Open" dialog for a wallpaper, starting in `start` (the skin's folder). None if
/// cancelled.
fn open_picture(owner: HWND, start: Option<&std::path::Path>) -> Option<PathBuf> {
    // SAFETY: as in `open_file`; the folder's name is NUL-terminated and outlives the call.
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let options = dialog.GetOptions().ok()?;
        let _ = dialog.SetOptions(options | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST);
        let _ = dialog.SetTitle(w!("Pick a wallpaper"));
        let types = [
            COMDLG_FILTERSPEC { pszName: w!("Pictures"), pszSpec: w!("*.jpg;*.jpeg;*.png;*.bmp;*.gif;*.webp;*.tif;*.tiff;*.jxr;*.heic") },
            COMDLG_FILTERSPEC { pszName: w!("All files"), pszSpec: w!("*.*") },
        ];
        let _ = dialog.SetFileTypes(&types);
        if let Some(dir) = start.filter(|d| d.is_dir()) {
            let wide: Vec<u16> = dir.as_os_str().to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
            if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(wide.as_ptr()), None) {
                let _ = dialog.SetFolder(&item);
            }
        }
        dialog.Show(Some(owner)).ok()?;
        let name = dialog.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let text = name.to_string().ok();
        CoTaskMemFree(Some(name.0 as *const _));
        text.filter(|t| !t.is_empty()).map(PathBuf::from)
    }
}

/// Windows' "Save as" dialog, suggesting `file_name`. None if cancelled.
fn save_file(owner: HWND, file_name: &str) -> Option<PathBuf> {
    // SAFETY: as in `open_file`.
    unsafe {
        let dialog: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let options = dialog.GetOptions().ok()?;
        let _ = dialog.SetOptions(options | FOS_FORCEFILESYSTEM | FOS_OVERWRITEPROMPT);
        let _ = dialog.SetTitle(w!("Export the skin"));
        let zip = file_name.to_ascii_lowercase().ends_with(".zip");
        let _ = dialog.SetFileTypes(&save_filters(zip));
        let _ = dialog.SetDefaultExtension(if zip { w!("zip") } else { w!("glint") });
        let _ = dialog.SetFileName(&HSTRING::from(file_name));
        dialog.Show(Some(owner)).ok()?;
        let name = dialog.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let text = name.to_string().ok();
        CoTaskMemFree(Some(name.0 as *const _));
        text.filter(|t| !t.is_empty()).map(PathBuf::from)
    }
}

/// Where the window opens (screen pixels): where it was last, if that's still on a
/// screen; else W x H in the middle of the main window's screen (smaller on a small one).
pub fn opens_at(owner: HWND, bounds: Option<[i32; 4]>, scale: f32) -> RECT {
    if let Some([x, y, w, h]) = bounds {
        let r = RECT { left: x, top: y, right: x + w, bottom: y + h };
        // Where it was, pulled fully onto the nearest screen's work area (a monitor unplugged or
        // moved since would leave its title bar out of reach).
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: plain queries with a valid out-struct.
        if w > 0 && h > 0 && unsafe { GetMonitorInfoW(MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST), &mut info) }.as_bool() {
            return pull_onto(r, info.rcWork);
        }
    }
    let main = visible_rect(owner);
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: plain queries with a valid out-struct.
    let work = unsafe { if GetMonitorInfoW(MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST), &mut info).as_bool() { info.rcWork } else { main } };
    let (ww, wh) = (work.right - work.left, work.bottom - work.top);
    let w = ((W * scale) as i32).min(ww * 19 / 20).max(1);
    let h = ((H * scale) as i32).min(wh * 19 / 20).max(1);
    let (x, y) = (work.left + (ww - w) / 2, work.top + (wh - h) / 2);
    RECT { left: x, top: y, right: x + w, bottom: y + h }
}

/// `r` moved (and made smaller if it must) to lie fully inside `work`.
pub fn pull_onto(r: RECT, work: RECT) -> RECT {
    let w = (r.right - r.left).min(work.right - work.left).max(1);
    let h = (r.bottom - r.top).min(work.bottom - work.top).max(1);
    let x = r.left.clamp(work.left, (work.right - w).max(work.left));
    let y = r.top.clamp(work.top, (work.bottom - h).max(work.top));
    RECT { left: x, top: y, right: x + w, bottom: y + h }
}
