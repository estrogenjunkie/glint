//! "Show in folder" from a browser (and the same from other programs): Glint selects the file.
//!
//! Those programs call Windows' SHOpenFolderAndSelectItems. When Glint opens folders, Windows starts
//! `glint.exe "<folder>"` - the folder only, never the file. Then it waits (up to about 20 seconds)
//! for a window of that folder to show up in its list of folder windows (IShellWindows), and asks
//! that window's view to select the file (IShellView::SelectItem). Glint isn't in that list, so the
//! file was never selected.
//!
//! So a glint.exe started with a folder puts a stand-in in that list for a few seconds: a hidden,
//! empty window on a thread of its own, at that folder. When Windows asks it to select a file, the
//! stand-in hands "this folder, this file" to the main Glint, which selects it and scrolls to it as
//! for `glint.exe "<file>"`. Nothing waits for it: the folder opens at once, as before, and the
//! file is selected when Windows' question comes (usually a moment later). A folder opened any
//! other way (a double-click, a shortcut) gets no question; the stand-in just goes after a few
//! seconds.
//!
//! The stand-in answers only what Windows needs for this: the browser part of IWebBrowserApp (its
//! window, "not visible"), IServiceProvider (it is its own view) and IShellView (SelectItem). It
//! never shows, never takes the focus and touches no settings.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::core::{implement, IUnknownImpl, Interface, Ref, BOOL, BSTR, GUID, HRESULT, PCWSTR};
use windows::Win32::Foundation::{
    DISP_E_MEMBERNOTFOUND, DISP_E_UNKNOWNNAME, E_FAIL, E_NOINTERFACE, E_NOTIMPL, E_POINTER, HWND, LPARAM, LRESULT, RECT, SHANDLE_PTR, VARIANT_BOOL,
    VARIANT_FALSE, VARIANT_TRUE, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CLOAK};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IDispatch, IDispatch_Impl, IServiceProvider, IServiceProvider_Impl, ITypeInfo,
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, DISPATCH_FLAGS, DISPPARAMS, EXCEPINFO,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::IOleWindow_Impl;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::System::Variant::{InitVariantFromBuffer, VariantClear, VARIANT};
use windows::Win32::UI::Controls::LPFNSVADDPROPSHEETPAGE;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    ILCombine, ILGetSize, IShellBrowser, IShellItem, IShellView, IShellView_Impl, IShellWindows, IWebBrowserApp, IWebBrowserApp_Impl, IWebBrowser_Impl,
    SHCreateItemFromIDList, SHGetDesktopFolder, ShellWindows, FOLDERSETTINGS, SIGDN_PARENTRELATIVEPARSING, SVSI_EDIT, SVSI_ENSUREVISIBLE, SVSI_FOCUSED,
    SVSI_SELECT, SWC_BROWSER, _SVGIO,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, KillTimer, PostMessageW, PostQuitMessage, RegisterClassExW, SetTimer,
    TranslateMessage, MSG, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

use crate::folder::{self, wide};
use crate::life::{self, Request, Target};
use crate::log;

/// How long the stand-in waits for Windows' question. Windows asks within a moment of starting
/// glint.exe (it looks for the folder's window over and over); a busy PC can take a few seconds.
const WAIT: Duration = Duration::from_secs(5);
/// Windows taking longer than this to let the stand-in into its list is written to the log.
const SLOW: Duration = Duration::from_millis(1000);
/// How long to look for the main Glint's door with the file to select (it may be starting).
const SEND_WAIT: Duration = Duration::from_secs(10);
/// The stand-in window's "Windows asked for a file" message (the files are in `Asked`).
const WM_ASKED: u32 = WM_APP + 1;
const TIMER: usize = 1;
/// After a question, the stand-in waits this long for more (a program that selects several files
/// asks once for each), then hands them all over.
const MORE_WAIT: Duration = Duration::from_millis(300);
const MORE_TIMER: usize = 2;

/// The files Windows asked one stand-in to select, in order. (Windows may call from a thread of
/// its own.)
type Asked = Arc<std::sync::Mutex<Vec<String>>>;

/// The stand-in: on its way into Windows' list, or waiting there, on its thread.
pub struct StandIn {
    thread: JoinHandle<()>,
    state: Arc<State>,
}

/// What the stand-in's thread and the one that started it tell each other.
#[derive(Default)]
struct State {
    /// Its window (0 until it has one).
    window: AtomicIsize,
    /// It isn't wanted any more (`cancel`).
    cancelled: AtomicBool,
}

/// The names Windows asked for, as one `Target::select` (several joined by
/// [`crate::life::SELECT_SEP`], which no Windows file name has). None for none.
fn selection(names: Vec<String>) -> Option<String> {
    let mut unique: Vec<String> = Vec::new();
    for n in names {
        if !unique.iter().any(|u| u.eq_ignore_ascii_case(&n)) {
            unique.push(n);
        }
    }
    (!unique.is_empty()).then(|| unique.join(&crate::life::SELECT_SEP.to_string()))
}

impl StandIn {
    /// A glint.exe that handed its folder over waits here until the stand-in is done (Windows asked
    /// and the file went to the main Glint, or nobody asked within a few seconds): the process
    /// ending would take the stand-in with it.
    pub fn wait(self) {
        let _ = self.thread.join();
    }

    /// The stand-in goes by itself, as soon as it can (this glint.exe opens a window of its own: no
    /// main Glint to tell). Doesn't wait for that.
    pub fn cancel(self) {
        // (In this order: a stand-in without a window yet looks at `cancelled` once it has one.)
        self.state.cancelled.store(true, Ordering::SeqCst);
        let window = self.state.window.load(Ordering::SeqCst);
        if window != 0 {
            // SAFETY: a post to a window of ours (fails harmlessly if it's gone already).
            unsafe {
                let _ = PostMessageW(Some(HWND(window as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// Puts the stand-in for `target`'s folder in Windows' list of folder windows, if Windows might ask
/// about a file in it: a folder on disk (not a file, a zip, This PC or a shell place). Returns at
/// once: getting into the list can take a while (Explorer answers for it), and Windows keeps looking
/// for much longer than that. So a glint.exe that ends waits for the stand-in first (`wait`).
pub fn start(target: &Target) -> Option<StandIn> {
    start_with(target, |t| {
        if !life::send(&Request::Open(Some(t)), SEND_WAIT) {
            log::line("show in folder: the main Glint didn't take the file to select");
        }
    })
}

/// `start`, with what to do with the folder and file Windows asked for (tests catch it).
fn start_with(target: &Target, deliver: impl FnOnce(Target) + Send + 'static) -> Option<StandIn> {
    if target.select.is_some() || target.folder.is_empty() {
        return None;
    }
    let target = target.clone();
    let state = Arc::new(State::default());
    let its = state.clone();
    let thread = std::thread::Builder::new()
        .name("show in folder".into())
        // (`wanted` looks at the disk, so on this thread too.)
        .spawn(move || {
            if wanted(&target) {
                run(&target.folder, &its, deliver);
            }
        })
        .ok()?;
    Some(StandIn { thread, state })
}

/// Whether Windows might ask about a file in `target`'s folder. (Looks at the disk.)
fn wanted(target: &Target) -> bool {
    if target.select.is_some() || target.folder.is_empty() || crate::archive::is_archive_name(&target.folder) {
        return false;
    }
    std::fs::metadata(&target.folder).is_ok_and(|m| m.is_dir())
}

/// The stand-in's thread: its own COM apartment and window, in the list until asked or timed out.
fn run(dir: &str, state: &State, deliver: impl FnOnce(Target)) {
    // SAFETY: this thread's own apartment, undone at the end of this function.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }.is_ok();
    let started = Instant::now();
    let window = make_window();
    let asked = Asked::default();
    let listed = window.and_then(|w| List::enter(dir, w, asked.clone()));
    if started.elapsed() > SLOW {
        log::line(&format!("show in folder: Windows took {} ms to take the stand-in", started.elapsed().as_millis()));
    }
    if let (Some(w), Some(list)) = (window, listed) {
        // (In this order: whoever cancels it either sees the window or is seen here.)
        state.window.store(w.0 as isize, Ordering::SeqCst);
        if !state.cancelled.load(Ordering::SeqCst) {
            pump(w);
        }
        let names = asked.lock().ok().and_then(|mut a| selection(std::mem::take(&mut *a)));
        if let Some(names) = names.filter(|_| !state.cancelled.load(Ordering::SeqCst)) {
            log::line(&format!("show in folder: Windows asked for {names:?} in {dir:?} after {} ms", started.elapsed().as_millis()));
            deliver(Target { folder: dir.to_string(), select: Some(names) });
        }
        drop(list);
    }
    if let Some(w) = window {
        // SAFETY: our own window, on the thread that made it.
        unsafe {
            let _ = DestroyWindow(w);
        }
    }
    if com {
        // SAFETY: matches the CoInitializeEx above; every COM object of this thread is gone.
        unsafe { CoUninitialize() };
    }
}

/// The stand-in's window: hidden, empty, never activated (Windows' list wants a window for it).
fn make_window() -> Option<HWND> {
    let class = wide("GlintShowInFolder");
    // SAFETY: standard class registration (registering it twice just fails) and creation of a
    // never-shown window; the strings live across the calls.
    unsafe {
        let instance = GetModuleHandleW(None).ok()?;
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            PCWSTR(class.as_ptr()),
            PCWSTR(class.as_ptr()),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .ok()?;
        // Should anything ever show it: it stays off the screen.
        let cloak = BOOL(1);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CLOAK, &cloak as *const BOOL as *const c_void, std::mem::size_of::<BOOL>() as u32);
        Some(hwnd)
    }
}

/// Runs the stand-in's messages (and Windows' calls to it, which come as messages) until it is
/// asked, closed or out of time.
fn pump(hwnd: HWND) {
    // SAFETY: the standard message loop of this thread, with a timer on our own window.
    unsafe {
        if SetTimer(Some(hwnd), TIMER, WAIT.as_millis() as u32, None) == 0 {
            return;
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = KillTimer(Some(hwnd), TIMER);
        let _ = KillTimer(Some(hwnd), MORE_TIMER);
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        // Asked: a moment more for further files (each question starts the moment again).
        WM_ASKED => {
            // SAFETY: a timer on our own window.
            unsafe {
                let _ = SetTimer(Some(hwnd), MORE_TIMER, MORE_WAIT.as_millis() as u32, None);
            }
            LRESULT(0)
        }
        // Out of time, no more questions, or told to go: the loop ends (the window goes after it).
        WM_CLOSE => {
            // SAFETY: ends this thread's message loop.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER || wparam.0 == MORE_TIMER => {
            // SAFETY: as above.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        // SAFETY: default handling for everything else.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// The stand-in's place in Windows' list of folder windows; leaves it when dropped.
struct List {
    windows: IShellWindows,
    pending: i32,
    cookie: i32,
    _stand_in: IDispatch,
}

impl List {
    /// Enters the stand-in for `dir` with window `hwnd`. None if Windows wouldn't have it.
    fn enter(dir: &str, hwnd: HWND, asked: Asked) -> Option<List> {
        let pidl = Pidl::of(dir)?;
        // SAFETY: COM is set up on this thread; the VARIANT holds a copy of the folder's item id
        // list and is cleared after the calls that read it.
        unsafe {
            let mut at = InitVariantFromBuffer(pidl.0 as *const c_void, ILGetSize(Some(pidl.0))).ok()?;
            let stand_in: IWebBrowserApp = StandInView { hwnd, folder: pidl, asked }.into();
            let Ok(stand_in) = stand_in.cast::<IDispatch>() else {
                let _ = VariantClear(&mut at);
                return None;
            };
            let Ok(windows) = CoCreateInstance::<_, IShellWindows>(&ShellWindows, None, CLSCTX_ALL) else {
                let _ = VariantClear(&mut at);
                return None;
            };
            let none = VARIANT::default();
            let thread = GetCurrentThreadId() as i32;
            let result = (|| {
                let pending = windows.RegisterPending(thread, &at, &none, SWC_BROWSER).ok()?;
                let cookie = match windows.Register(&stand_in, hwnd.0 as isize as i32, SWC_BROWSER) {
                    Ok(c) => c,
                    Err(_) => {
                        let _ = windows.Revoke(pending);
                        return None;
                    }
                };
                let list = List { windows: windows.clone(), pending, cookie, _stand_in: stand_in.clone() };
                windows.OnNavigate(cookie, &at).ok()?;
                Some(list)
            })();
            let _ = VariantClear(&mut at);
            result
        }
    }
}

impl Drop for List {
    fn drop(&mut self) {
        // SAFETY: our own entries in the list, each left once ("Register" may reuse the pending
        // entry's number).
        unsafe {
            let _ = self.windows.Revoke(self.cookie);
            if self.pending != self.cookie {
                let _ = self.windows.Revoke(self.pending);
            }
        }
    }
}

/// An item id list the shell made (freed with CoTaskMemFree).
struct Pidl(*mut ITEMIDLIST);

impl Pidl {
    /// The folder `dir` as the shell names it - the same way the program asking will have named it
    /// (through the desktop folder, so known folders like Downloads match too).
    fn of(dir: &str) -> Option<Pidl> {
        let text = wide(dir);
        let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        // SAFETY: `text` is NUL-terminated and lives across the call; `pidl` is a plain out-value.
        unsafe {
            let desktop = SHGetDesktopFolder().ok()?;
            desktop.ParseDisplayName(HWND::default(), None, PCWSTR(text.as_ptr()), None, &mut pidl, std::ptr::null_mut()).ok()?;
        }
        (!pidl.is_null()).then_some(Pidl(pidl))
    }
}

impl Drop for Pidl {
    fn drop(&mut self) {
        // SAFETY: the shell allocated it with the COM allocator; freed once.
        unsafe { CoTaskMemFree(Some(self.0 as *const c_void)) };
    }
}

/// The name of `child` (an item of the folder `folder`), as it is on disk ("report.pdf").
fn child_name(folder: *const ITEMIDLIST, child: *const ITEMIDLIST) -> Option<String> {
    // SAFETY: both lists are valid for the call (the folder's is ours, the child's Windows'); the
    // combined list and the name are freed once each after use.
    unsafe {
        let full = ILCombine(Some(folder), Some(child));
        if full.is_null() {
            return None;
        }
        let item: Option<IShellItem> = SHCreateItemFromIDList(full).ok();
        CoTaskMemFree(Some(full as *const c_void));
        let text = item?.GetDisplayName(SIGDN_PARENTRELATIVEPARSING).ok()?;
        let name = text.to_string().ok();
        CoTaskMemFree(Some(text.0 as *const c_void));
        // A plain name in the folder, nothing that climbs out of it.
        name.filter(|n| !n.is_empty() && !n.contains(['\\', '/']) && folder::file_name(n) == n)
    }
}

/// What Windows talks to (see the top of this file). Windows may call it from a thread of its own.
#[implement(IWebBrowserApp, IServiceProvider, IShellView)]
struct StandInView {
    hwnd: HWND,
    /// The folder's item id list.
    folder: Pidl,
    asked: Asked,
}

impl IShellView_Impl for StandInView_Impl {
    fn TranslateAccelerator(&self, _msg: *const MSG) -> HRESULT {
        E_NOTIMPL
    }
    fn EnableModeless(&self, _enable: BOOL) -> windows::core::Result<()> {
        Ok(())
    }
    fn UIActivate(&self, _state: u32) -> windows::core::Result<()> {
        Ok(())
    }
    fn Refresh(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn CreateViewWindow(&self, _previous: Ref<IShellView>, _fs: *const FOLDERSETTINGS, _browser: Ref<IShellBrowser>, _rect: *const RECT) -> windows::core::Result<HWND> {
        Err(E_NOTIMPL.into())
    }
    fn DestroyViewWindow(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn GetCurrentInfo(&self) -> windows::core::Result<FOLDERSETTINGS> {
        Ok(FOLDERSETTINGS::default())
    }
    fn AddPropertySheetPages(&self, _reserved: u32, _pfn: LPFNSVADDPROPSHEETPAGE, _lparam: LPARAM) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn SaveViewState(&self) -> windows::core::Result<()> {
        Ok(())
    }
    /// Windows' question: select this file. (It may first ask to deselect everything, with no
    /// file: nothing to do for that.)
    fn SelectItem(&self, item: *const ITEMIDLIST, flags: u32) -> windows::core::Result<()> {
        let wanted = (SVSI_SELECT.0 | SVSI_FOCUSED.0 | SVSI_ENSUREVISIBLE.0 | SVSI_EDIT.0) as u32;
        if item.is_null() || flags & wanted == 0 {
            return Ok(());
        }
        if let Some(name) = child_name(self.folder.0, item) {
            if let Ok(mut a) = self.asked.lock() {
                a.push(name);
            }
            // The main Glint is told from the message loop, not from inside Windows' call (the
            // program asking waits on it).
            // SAFETY: a post to our own window.
            unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_ASKED, WPARAM(0), LPARAM(0));
            }
        }
        Ok(())
    }
    fn GetItemObject(&self, _item: &_SVGIO, _riid: *const GUID, ppv: *mut *mut c_void) -> windows::core::Result<()> {
        if !ppv.is_null() {
            // SAFETY: Windows' out-pointer, checked for null.
            unsafe { *ppv = std::ptr::null_mut() };
        }
        Err(E_NOINTERFACE.into())
    }
}

impl IOleWindow_Impl for StandInView_Impl {
    fn GetWindow(&self) -> windows::core::Result<HWND> {
        if self.hwnd.is_invalid() {
            Err(E_FAIL.into())
        } else {
            Ok(self.hwnd)
        }
    }
    fn ContextSensitiveHelp(&self, _enter: BOOL) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
}

impl IServiceProvider_Impl for StandInView_Impl {
    /// Every service Windows asks for (the browser, its view) is the stand-in itself.
    fn QueryService(&self, _service: *const GUID, riid: *const GUID, ppv: *mut *mut c_void) -> windows::core::Result<()> {
        if ppv.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: Windows' out-pointer, checked for null; QueryInterface fills it or leaves it null.
        unsafe {
            *ppv = std::ptr::null_mut();
            self.QueryInterface(riid, ppv).ok()
        }
    }
}

impl IDispatch_Impl for StandInView_Impl {
    fn GetTypeInfoCount(&self) -> windows::core::Result<u32> {
        Ok(0)
    }
    fn GetTypeInfo(&self, _index: u32, _lcid: u32) -> windows::core::Result<ITypeInfo> {
        Err(E_NOTIMPL.into())
    }
    fn GetIDsOfNames(&self, _riid: *const GUID, _names: *const PCWSTR, _count: u32, _lcid: u32, _ids: *mut i32) -> windows::core::Result<()> {
        Err(DISP_E_UNKNOWNNAME.into())
    }
    fn Invoke(
        &self,
        _id: i32,
        _riid: *const GUID,
        _lcid: u32,
        _flags: DISPATCH_FLAGS,
        _params: *const DISPPARAMS,
        _result: *mut VARIANT,
        _excep: *mut EXCEPINFO,
        _arg_err: *mut u32,
    ) -> windows::core::Result<()> {
        Err(DISP_E_MEMBERNOTFOUND.into())
    }
}

impl StandInView_Impl {
    fn me(&self) -> windows::core::Result<IDispatch> {
        let app: IWebBrowserApp = self.to_interface();
        app.cast()
    }
}

impl IWebBrowser_Impl for StandInView_Impl {
    fn GoBack(&self) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn GoForward(&self) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn GoHome(&self) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn GoSearch(&self) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Navigate(&self, _url: &BSTR, _flags: *const VARIANT, _frame: *const VARIANT, _post: *const VARIANT, _headers: *const VARIANT) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Refresh(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn Refresh2(&self, _level: *const VARIANT) -> windows::core::Result<()> {
        Ok(())
    }
    fn Stop(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn Application(&self) -> windows::core::Result<IDispatch> {
        self.me()
    }
    fn Parent(&self) -> windows::core::Result<IDispatch> {
        self.me()
    }
    fn Container(&self) -> windows::core::Result<IDispatch> {
        self.me()
    }
    fn Document(&self) -> windows::core::Result<IDispatch> {
        self.me()
    }
    fn TopLevelContainer(&self) -> windows::core::Result<VARIANT_BOOL> {
        Ok(VARIANT_TRUE)
    }
    fn Type(&self) -> windows::core::Result<BSTR> {
        Ok(BSTR::from("Glint"))
    }
    fn Left(&self) -> windows::core::Result<i32> {
        Ok(0)
    }
    fn SetLeft(&self, _v: i32) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Top(&self) -> windows::core::Result<i32> {
        Ok(0)
    }
    fn SetTop(&self, _v: i32) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Width(&self) -> windows::core::Result<i32> {
        Ok(0)
    }
    fn SetWidth(&self, _v: i32) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Height(&self) -> windows::core::Result<i32> {
        Ok(0)
    }
    fn SetHeight(&self, _v: i32) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn LocationName(&self) -> windows::core::Result<BSTR> {
        Ok(BSTR::new())
    }
    fn LocationURL(&self) -> windows::core::Result<BSTR> {
        Ok(BSTR::new())
    }
    fn Busy(&self) -> windows::core::Result<VARIANT_BOOL> {
        Ok(VARIANT_FALSE)
    }
}

impl IWebBrowserApp_Impl for StandInView_Impl {
    fn Quit(&self) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn ClientToWindow(&self, _cx: *mut i32, _cy: *mut i32) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn PutProperty(&self, _property: &BSTR, _value: &VARIANT) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn GetProperty(&self, _property: &BSTR) -> windows::core::Result<VARIANT> {
        Err(E_NOTIMPL.into())
    }
    fn Name(&self) -> windows::core::Result<BSTR> {
        Ok(BSTR::from("Glint"))
    }
    fn HWND(&self) -> windows::core::Result<SHANDLE_PTR> {
        Ok(SHANDLE_PTR(self.hwnd.0 as isize))
    }
    fn FullName(&self) -> windows::core::Result<BSTR> {
        Ok(BSTR::from(std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()))
    }
    fn Path(&self) -> windows::core::Result<BSTR> {
        self.FullName()
    }
    fn Visible(&self) -> windows::core::Result<VARIANT_BOOL> {
        Ok(VARIANT_FALSE)
    }
    fn SetVisible(&self, _v: VARIANT_BOOL) -> windows::core::Result<()> {
        Ok(())
    }
    fn StatusBar(&self) -> windows::core::Result<VARIANT_BOOL> {
        Ok(VARIANT_FALSE)
    }
    fn SetStatusBar(&self, _v: VARIANT_BOOL) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn StatusText(&self) -> windows::core::Result<BSTR> {
        Ok(BSTR::new())
    }
    fn SetStatusText(&self, _text: &BSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn ToolBar(&self) -> windows::core::Result<i32> {
        Ok(0)
    }
    fn SetToolBar(&self, _v: i32) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn MenuBar(&self) -> windows::core::Result<VARIANT_BOOL> {
        Ok(VARIANT_FALSE)
    }
    fn SetMenuBar(&self, _v: VARIANT_BOOL) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn FullScreen(&self) -> windows::core::Result<VARIANT_BOOL> {
        Ok(VARIANT_FALSE)
    }
    fn SetFullScreen(&self, _v: VARIANT_BOOL) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use windows::Win32::UI::Shell::{ILCreateFromPathW, ILFindLastID, ILFree, SHOpenFolderAndSelectItems, SWFO_NEEDDISPATCH};

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("glint-showin-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Only a folder on disk gets a stand-in: a file (it is selected already), a zip, This PC ("")
    /// and a folder that isn't there don't.
    #[test]
    fn only_a_folder_on_disk_waits_for_windows() {
        let dir = temp_dir("wanted");
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        std::fs::write(dir.join("b.zip"), b"x").unwrap();
        let at = |p: std::path::PathBuf, select: Option<&str>| Target { folder: p.to_string_lossy().into_owned(), select: select.map(str::to_string) };
        assert!(wanted(&at(dir.clone(), None)));
        assert!(!wanted(&at(dir.clone(), Some("a.txt"))));
        assert!(!wanted(&at(dir.join("a.txt"), None)));
        assert!(!wanted(&at(dir.join("b.zip"), None)));
        assert!(!wanted(&at(dir.join("gone"), None)));
        assert!(!wanted(&Target::default()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Waits until Windows finds the stand-in for `folder` in its list, looking again and again as
    /// it does itself. Tests ask Windows to show a folder only then: otherwise it would open the
    /// folder with whatever opens folders on this PC.
    fn wait_until_listed(folder: &str) {
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            // SAFETY: test-only shell calls on this thread's apartment; the VARIANT is cleared.
            let found = unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).unwrap();
                let pidl = Pidl::of(folder).unwrap();
                let mut at = InitVariantFromBuffer(pidl.0 as *const c_void, ILGetSize(Some(pidl.0))).unwrap();
                let mut hwnd = 0i32;
                let found = windows.FindWindowSW(&at, &VARIANT::default(), SWC_BROWSER, &mut hwnd, SWFO_NEEDDISPATCH);
                let _ = VariantClear(&mut at);
                found.is_ok() && hwnd != 0
            };
            if found {
                return;
            }
            assert!(Instant::now() < until, "Windows doesn't see the stand-in: stopping before it would open another program");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The folder doesn't wait for the stand-in: starting it and sending it away both return at
    /// once, and one sent away goes from Windows' list by itself, without handing anything over.
    #[test]
    fn nothing_waits_for_the_stand_in() {
        if crate::frame::is_wine() {
            return;
        }
        let dir = temp_dir("quick");
        let target = Target { folder: dir.to_string_lossy().into_owned(), select: None };
        // Sent away on its way into the list, and once in it.
        for listed in [false, true] {
            let begun = Instant::now();
            let stand_in = start_with(&target, |t| panic!("nobody asked, but {t:?} was handed over")).unwrap();
            assert!(begun.elapsed() < Duration::from_millis(200), "starting took {:?}", begun.elapsed());
            if listed {
                wait_until_listed(&target.folder);
                // (Windows sees it a moment before its thread has said which window it is.)
                while stand_in.state.window.load(Ordering::SeqCst) == 0 {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            let StandIn { thread, state } = stand_in;
            let (done_tx, done) = mpsc::channel();
            let waits = std::thread::spawn(move || {
                let went = thread.join().is_ok();
                let _ = done_tx.send(went);
            });
            let begun = Instant::now();
            StandIn { thread: std::thread::spawn(|| {}), state }.cancel();
            assert!(begun.elapsed() < Duration::from_millis(200), "sending it away took {:?}", begun.elapsed());
            assert_eq!(done.recv_timeout(WAIT - Duration::from_secs(1)), Ok(true), "it goes well before its time is up");
            waits.join().unwrap();
        }
        // A folder that isn't there: its thread ends by itself, so `wait` doesn't sit there.
        let begun = Instant::now();
        let gone = Target { folder: dir.join("gone").to_string_lossy().into_owned(), select: None };
        start_with(&gone, |_| {}).unwrap().wait();
        assert!(begun.elapsed() < WAIT / 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What a browser's "Show in folder" does (SHOpenFolderAndSelectItems, as Chrome and Firefox call
    /// it): Windows finds the stand-in, asks it for the file, and the file reaches Glint. Windows
    /// doesn't sit and wait for 20 seconds either. Real Windows only (Wine has no folder windows).
    #[test]
    fn show_in_folder_hands_the_file_to_glint() {
        if crate::frame::is_wine() {
            return;
        }
        let dir = temp_dir("asked");
        let names = ["report 2026.pdf", "Ærlig blåbær ✨.txt"];
        for name in names {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        for name in names {
            let folder = dir.to_string_lossy().into_owned();
            let (tx, rx) = mpsc::channel();
            let stand_in = start_with(&Target { folder: folder.clone(), select: None }, move |t| tx.send(t).unwrap())
                .expect("the stand-in");
            wait_until_listed(&folder);
            let file = wide(&dir.join(name).to_string_lossy());
            let dir_w = wide(&folder);
            // SAFETY: test-only shell calls on this thread's apartment; every list made is freed.
            unsafe {
                let folder_pidl = ILCreateFromPathW(PCWSTR(dir_w.as_ptr()));
                let file_pidl = ILCreateFromPathW(PCWSTR(file.as_ptr()));
                assert!(!folder_pidl.is_null() && !file_pidl.is_null());
                let child = ILFindLastID(file_pidl) as *const ITEMIDLIST;
                let asked = Instant::now();
                let result = SHOpenFolderAndSelectItems(folder_pidl, Some(&[child]), 0);
                let took = asked.elapsed();
                ILFree(Some(folder_pidl));
                ILFree(Some(file_pidl));
                assert!(result.is_ok(), "SHOpenFolderAndSelectItems: {result:?}");
                assert!(took < Duration::from_secs(3), "Windows waited {took:?}");
            }
            let got = rx.recv_timeout(Duration::from_secs(5)).expect("Windows asked the stand-in for the file");
            assert_eq!(got, Target { folder, select: Some(name.to_string()) });
            stand_in.wait();
        }
        // Several files at once (a download manager's "show in folder"): all of them reach Glint.
        let folder = dir.to_string_lossy().into_owned();
        let (tx, rx) = mpsc::channel();
        let stand_in = start_with(&Target { folder: folder.clone(), select: None }, move |t| tx.send(t).unwrap()).expect("the stand-in");
        wait_until_listed(&folder);
        // SAFETY: as above.
        unsafe {
            let dir_w = wide(&folder);
            let folder_pidl = ILCreateFromPathW(PCWSTR(dir_w.as_ptr()));
            let files: Vec<_> = names.iter().map(|n| ILCreateFromPathW(PCWSTR(wide(&dir.join(n).to_string_lossy()).as_ptr()))).collect();
            assert!(!folder_pidl.is_null() && files.iter().all(|f| !f.is_null()));
            let children: Vec<*const ITEMIDLIST> = files.iter().map(|&f| ILFindLastID(f) as *const ITEMIDLIST).collect();
            let result = SHOpenFolderAndSelectItems(folder_pidl, Some(&children), 0);
            ILFree(Some(folder_pidl));
            for f in files {
                ILFree(Some(f));
            }
            assert!(result.is_ok(), "SHOpenFolderAndSelectItems: {result:?}");
        }
        let got = rx.recv_timeout(Duration::from_secs(5)).expect("Windows asked for the files");
        let mut picked: Vec<String> = got.select.unwrap_or_default().split(crate::life::SELECT_SEP).map(str::to_string).collect();
        picked.sort();
        let mut want: Vec<String> = names.iter().map(|n| n.to_string()).collect();
        want.sort();
        assert_eq!(picked, want);
        stand_in.wait();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn several_names_asked_become_one_selection() {
        assert_eq!(selection(Vec::new()), None);
        assert_eq!(selection(vec!["a.txt".into()]).as_deref(), Some("a.txt"));
        assert_eq!(selection(vec!["a.txt".into(), "B.txt".into(), "A.TXT".into()]).as_deref(), Some("a.txt|B.txt"));
    }
}
