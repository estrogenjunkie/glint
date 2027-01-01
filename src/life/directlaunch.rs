//! Win+E on newer Windows 11 (25H2, build 26200): Explorer no longer runs the registry key that
//! "Win+E opens Glint" sets (registry.rs) - it first hands Win+E to File Explorer's own "direct
//! launch" window, whose handle it keeps in a per-session registry value:
//!
//!   HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\SessionInfo\<session>\
//!     DirectLaunchHandlers, value "microsoft.windows.explorer" (a window handle)
//!
//! Explorer reads that value on every Win+E. When it's missing (or its window is gone), Explorer
//! falls back to the old way: it runs the {52205fd8} "opennewwindow" key - Glint's. So taking that
//! value away gives Win+E back to Glint: no admin, no keyboard hook, nothing running while Glint is
//! quit, and it works while an admin app (a game) is in front, because Explorer itself gets Win+E.
//! (Read in explorer.exe 10.0.26100.6713: 0xdf2b2 tries the direct launch, 0xdf2d9 falls back to
//! 0x70c44 = ShellExecuteEx "opennewwindow" on shell:::{52205fd8-...}. Proven with real presses,
//! 17 Nov 2026: Glint opened on the desktop and with an admin game in front, no File Explorer.)
//!
//! Explorer writes the value again each time it starts (sign-in, an Explorer restart), so whoever
//! of Glint runs then takes it away again: the main Glint at start and while it runs, and the
//! background part ("Temp Win+E fix", catcher.rs), which watches the value. Only Explorer's own
//! window is taken away: any other program's value is left alone. The taskbar's File Explorer icon
//! keeps opening File Explorer (proven the same day).

use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::Security::{GetTokenInformation, TokenSessionId, TOKEN_QUERY};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegGetValueW, RegNotifyChangeKeyValue, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_NOTIFY, KEY_QUERY_VALUE,
    KEY_SET_VALUE, REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME, RRF_RT_REG_DWORD,
};
use windows::Win32::System::Threading::{
    CreateEventW, WaitForSingleObject, INFINITE, GetCurrentProcess, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, IsWindow};

use crate::folder::wide;
use crate::log;

/// The value Explorer reads on Win+E.
const VALUE: &str = "microsoft.windows.explorer";

/// The key that holds it, for this Windows session.
fn key_path() -> Option<String> {
    let mut token = HANDLE::default();
    let mut session = 0u32;
    let mut size = 0u32;
    // SAFETY: our own process token, read into a u32 of the right size, closed once.
    let read = unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_ok() && {
            let ok = GetTokenInformation(token, TokenSessionId, Some(&mut session as *mut u32 as *mut _), 4, &mut size).is_ok();
            let _ = CloseHandle(token);
            ok
        }
    };
    read.then(|| format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\SessionInfo\{session}\DirectLaunchHandlers"))
}

/// Opens the key (it may not be there yet, early at sign-in).
fn open(path: &str, access: windows::Win32::System::Registry::REG_SAM_FLAGS) -> Option<HKEY> {
    let p = wide(path);
    let mut key = HKEY::default();
    // SAFETY: NUL-terminated path; `key` is closed by the caller.
    unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(p.as_ptr()), None, access, &mut key) }.is_ok().then_some(key)
}

/// The window handle in the value, if there is one.
fn handler(key: HKEY) -> Option<u32> {
    let name = wide(VALUE);
    let (mut v, mut size) = (0u32, 4u32);
    // SAFETY: a DWORD read into a u32.
    unsafe { RegGetValueW(key, PCWSTR::null(), PCWSTR(name.as_ptr()), RRF_RT_REG_DWORD, None, Some(&mut v as *mut u32 as *mut _), Some(&mut size)) }
        .is_ok()
        .then_some(v)
}

/// Whether `h` is a live window of explorer.exe.
fn is_explorers(h: u32) -> bool {
    let hwnd = HWND(h as usize as *mut _);
    let mut pid = 0u32;
    // SAFETY: window lookups by handle (a stale one just fails); the process handle is closed once.
    unsafe {
        if h == 0 || !IsWindow(Some(hwnd)).as_bool() || GetWindowThreadProcessId(hwnd, Some(&mut pid)) == 0 {
            return false;
        }
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(process);
        ok && String::from_utf16_lossy(&buf[..len as usize]).rsplit('\\').next().is_some_and(|n| n.eq_ignore_ascii_case("explorer.exe"))
    }
}

/// Takes Explorer's Win+E window out of the value, so Win+E runs Glint's registry key. Does nothing
/// if it isn't there, or if another program put its own window there. Whether it took it away.
pub fn release() -> bool {
    let Some(path) = key_path() else { return false };
    let Some(key) = open(&path, KEY_QUERY_VALUE | KEY_SET_VALUE) else { return false };
    let taken = handler(key).is_some_and(is_explorers) && {
        let name = wide(VALUE);
        // SAFETY: deletes one value of a key we opened for writing.
        unsafe { RegDeleteValueW(key, PCWSTR(name.as_ptr())) }.is_ok()
    };
    // SAFETY: closes the key opened above, once.
    unsafe {
        let _ = RegCloseKey(key);
    }
    if taken {
        log::line("Win+E: took File Explorer's direct launch away, Win+E opens Glint again");
    }
    taken
}

/// One round of the watch: the change notice is armed first, then the value is taken away, then
/// the round waits for a change. So a value Explorer writes back between the two is always seen
/// (taken away first, a write before the notice was armed went unnoticed until the next change).
/// Whether the key was there to watch (else it's only taken away, if it can be).
fn watch_round<W>(arm: impl FnOnce() -> Option<W>, release: impl FnOnce() -> bool, wait: impl FnOnce(W)) -> bool {
    let armed = arm();
    release();
    match armed {
        Some(w) => {
            wait(w);
            true
        }
        None => false,
    }
}

/// Opens the key at `path` and arms a notice of its next change (an event that is set then).
fn arm(path: &str) -> Option<(HKEY, HANDLE)> {
    let key = open(path, KEY_NOTIFY)?;
    // SAFETY: a fresh manual-reset event and an asynchronous notice on a key we opened; on failure
    // both are closed here.
    unsafe {
        let Ok(event) = CreateEventW(None, true, false, PCWSTR::null()) else {
            let _ = RegCloseKey(key);
            return None;
        };
        if RegNotifyChangeKeyValue(key, false, REG_NOTIFY_CHANGE_LAST_SET | REG_NOTIFY_CHANGE_NAME, Some(event), true).is_err() {
            let _ = RegCloseKey(key);
            let _ = CloseHandle(event);
            return None;
        }
        Some((key, event))
    }
}

/// Whether this process watches already.
static WATCHING: AtomicBool = AtomicBool::new(false);

/// Takes it away now and each time Explorer puts it back, on a thread of its own, for as long as
/// this process runs and `wanted()` says so (checked each time something changes). Once per process.
pub fn keep_released(wanted: fn() -> bool) {
    if WATCHING.swap(true, Ordering::SeqCst) {
        return;
    }
    let started = crate::shell::background("Win+E release", move || {
        loop {
            if !wanted() {
                break;
            }
            let Some(path) = key_path() else { break };
            let watched = watch_round(|| arm(&path), release, |(key, event)| {
                // SAFETY: waits for the change armed in `arm` (or the key going, at sign-out);
                // the key and the event are ours and closed once afterwards.
                unsafe {
                    WaitForSingleObject(event, INFINITE);
                    let _ = RegCloseKey(key);
                    let _ = CloseHandle(event);
                }
            });
            if watched {
                // Explorer may write the value a moment after making the key.
                std::thread::sleep(std::time::Duration::from_millis(200));
            } else {
                // Not there (yet): look again shortly.
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
        }
        WATCHING.store(false, Ordering::SeqCst);
    });
    if !started {
        WATCHING.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod order_tests {
    use super::watch_round;
    use std::cell::RefCell;

    /// The change notice is armed before the value is taken away, so a write in between is seen.
    #[test]
    fn the_watch_is_armed_before_the_value_is_taken_away() {
        let steps = RefCell::new(Vec::new());
        let watched = watch_round(
            || {
                steps.borrow_mut().push("arm");
                Some(())
            },
            || {
                steps.borrow_mut().push("release");
                true
            },
            |()| steps.borrow_mut().push("wait"),
        );
        assert!(watched);
        assert_eq!(*steps.borrow(), ["arm", "release", "wait"]);
        // No key to watch: it's still taken away, and nothing waits.
        steps.borrow_mut().clear();
        assert!(!watch_round(|| None::<()>, || { steps.borrow_mut().push("release"); false }, |()| steps.borrow_mut().push("wait")));
        assert_eq!(*steps.borrow(), ["release"]);
    }
}
