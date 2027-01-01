//! The sidebar's eject button: letting go of a USB drive, a memory card or a disc, so it can be
//! taken out.
//!
//! - A stick, a card or a disc goes the way File Explorer's own Eject does it (the shell's `eject`).
//! - An external hard disk or SSD calls itself a fixed disk, which the shell's Eject handles badly.
//!   Windows' device manager is asked instead, as "Safely Remove Hardware" does.
//!
//! Windows asks every program that watches the drive to let go first, Glint's window too (WM_DEVICECHANGE,
//! watch.rs), so this must never run on the UI thread. A drive counts as ejected only once Windows
//! no longer has it: neither way says so reliably.

use std::time::{Duration, Instant};

use windows::core::{s, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_Parent, CM_Request_Device_EjectW, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW, CR_SUCCESS,
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, PNP_VETO_TYPE, SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA,
};
use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::Storage::FileSystem::{CreateFileW, GetDriveTypeW, GetVolumeInformationW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Ioctl::{GUID_DEVINTERFACE_DISK, IOCTL_STORAGE_GET_DEVICE_NUMBER};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::UI::Shell::{IContextMenu, IShellFolder, SHBindToParent, CMF_NORMAL, CMINVOKECOMMANDINFO};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::WindowsAndMessaging::{CreatePopupMenu, DestroyMenu, DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE, SW_SHOWNORMAL};

use crate::folder::wide;
use crate::log;
use crate::tags;

/// How long Windows gets to take the drive away after it said yes.
const GONE_WAIT: Duration = Duration::from_secs(8);
/// CMIC_MASK_FLAG_NO_UI: no message box of the shell's own when the drive is in use.
const NO_UI: u32 = 0x0400;

/// Whether a drive gets the eject button. `kind` is `Drive::kind_name`, `ready` whether something is in it.
/// The drive Windows runs from never does. Asks the disk what it's plugged into, so not on the UI thread.
pub fn can_eject(root: &str, kind: &str, ready: bool) -> bool {
    let Some(&letter) = root.as_bytes().first() else { return false };
    let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    let system = system.as_bytes().first().is_some_and(|s| s.eq_ignore_ascii_case(&letter));
    offered(kind, ready, system, || tags::on_outside_bus(letter))
}

fn offered(kind: &str, ready: bool, system: bool, outside: impl Fn() -> bool) -> bool {
    match kind {
        _ if system => false,
        // (A DVD drive's tray opens when it's empty too.)
        "CD Drive" => true,
        // (An empty slot of a card reader has nothing to take out.)
        "Removable Disk" => ready,
        "Local Disk" => ready && outside(),
        _ => false,
    }
}

/// Ejects the drive at `root` ("D:\"). True once it's gone. Takes seconds; not on the UI thread.
pub fn eject(root: &str) -> bool {
    let root_w = wide(root);
    // SAFETY: a NUL-terminated path that outlives the call.
    let fixed = unsafe { GetDriveTypeW(PCWSTR(root_w.as_ptr())) } == 3;
    // SAFETY: paired with CoUninitialize below, on this thread.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let asked = if fixed { ask_device_manager(root) } else { ask_shell(root) };
    if let Err(e) = &asked {
        log::line(&format!("eject {root}: {e}"));
    }
    let done = asked.is_ok() && wait_until_gone(root);
    if com {
        // SAFETY: matches the CoInitializeEx above.
        unsafe { CoUninitialize() };
    }
    done
}

/// Whether there's nothing at `root` to read any more: the drive is gone, or its disc or card is.
fn is_gone(root: &str) -> bool {
    let w = wide(root);
    // SAFETY: a NUL-terminated path that outlives the call.
    unsafe { GetVolumeInformationW(PCWSTR(w.as_ptr()), None, None, None, None, None) }.is_err()
}

fn wait_until_gone(root: &str) -> bool {
    let until = Instant::now() + GONE_WAIT;
    loop {
        // The shell may finish its work through this thread's messages.
        let mut msg = MSG::default();
        // SAFETY: this thread's own messages.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if is_gone(root) {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

/// File Explorer's Eject, without its message boxes.
fn ask_shell(root: &str) -> Result<(), String> {
    let pidl = crate::menu::shellmenu::parse(root).ok_or("the shell doesn't know the drive")?;
    let mut child: *mut ITEMIDLIST = std::ptr::null_mut();
    // SAFETY: `pidl` outlives everything made from it here (`child` points into it); the menu is
    // destroyed once, on the thread that made it.
    unsafe {
        let parent: IShellFolder = SHBindToParent(pidl.0, Some(&mut child)).map_err(|e| e.to_string())?;
        let items: IContextMenu = parent.GetUIObjectOf(HWND::default(), &[child as *const ITEMIDLIST], None).map_err(|e| e.to_string())?;
        let menu = CreatePopupMenu().map_err(|e| e.to_string())?;
        let asked = items.QueryContextMenu(menu, 0, 1, 0x7FFF, CMF_NORMAL).ok().and_then(|()| {
            let info = CMINVOKECOMMANDINFO {
                cbSize: std::mem::size_of::<CMINVOKECOMMANDINFO>() as u32,
                fMask: NO_UI,
                lpVerb: s!("eject"),
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            };
            items.InvokeCommand(&info)
        });
        let _ = DestroyMenu(menu);
        asked.map_err(|e| e.to_string())
    }
}

/// "Safely Remove Hardware" for the disk the drive is on: the USB device first, then the disk itself
/// when that doesn't take the request.
fn ask_device_manager(root: &str) -> Result<(), String> {
    let disk = disk_device(root).ok_or("its disk was not found")?;
    let mut parent = 0u32;
    // SAFETY: a valid out-pointer.
    let parent = (unsafe { CM_Get_Parent(&mut parent, disk, 0) } == CR_SUCCESS).then_some(parent);
    let mut refused = String::new();
    for device in [parent, Some(disk)].into_iter().flatten() {
        let mut veto = PNP_VETO_TYPE(0);
        let mut who = [0u16; 260];
        // SAFETY: both out-buffers outlive the call. Given them, Windows shows no message of its own.
        let r = unsafe { CM_Request_Device_EjectW(device, Some(&mut veto), Some(&mut who), 0) };
        if r == CR_SUCCESS && veto.0 == 0 {
            return Ok(());
        }
        if refused.is_empty() {
            let len = who.iter().position(|&c| c == 0).unwrap_or(who.len());
            refused = format!("refused, result {}, reason {} {}", r.0, veto.0, String::from_utf16_lossy(&who[..len]));
        }
    }
    Err(refused)
}

/// The number of the physical disk behind `device` (a drive as `\\.\D:`, or a disk device's path).
fn disk_number(device: PCWSTR) -> Option<u32> {
    // STORAGE_DEVICE_NUMBER: the device's type, its number, the partition's number.
    let mut out = [0u32; 3];
    // SAFETY: the path is the caller's NUL-terminated one; the buffer is given with its true size
    // and the handle closed once. No access is asked for and nothing is read from the disk.
    unsafe {
        let handle = CreateFileW(device, 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None).ok()?;
        let mut got = 0u32;
        let asked = DeviceIoControl(handle, IOCTL_STORAGE_GET_DEVICE_NUMBER, None, 0, Some(out.as_mut_ptr().cast()), 12, Some(&mut got), None);
        let _ = CloseHandle(handle);
        asked.ok()?;
    }
    (out[0] == 7).then_some(out[1]) // FILE_DEVICE_DISK
}

/// The device of the disk the drive at `root` is on.
fn disk_device(root: &str) -> Option<u32> {
    let volume = wide(&format!("\\\\.\\{}", root.trim_end_matches('\\')));
    let wanted = disk_number(PCWSTR(volume.as_ptr()))?;
    let mut found = None;
    // SAFETY: the device list is freed once at the end. Each struct carries its size as Windows asks,
    // and the detail buffer is as long as Windows said it needs, aligned for the struct in it; the
    // path in it is NUL-terminated by Windows.
    unsafe {
        let list = SetupDiGetClassDevsW(Some(&GUID_DEVINTERFACE_DISK), PCWSTR::null(), None, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE).ok()?;
        for i in 0..256 {
            let mut disk = SP_DEVICE_INTERFACE_DATA { cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32, ..Default::default() };
            if SetupDiEnumDeviceInterfaces(list, None, &GUID_DEVINTERFACE_DISK, i, &mut disk).is_err() {
                break;
            }
            let mut need = 0u32;
            let _ = SetupDiGetDeviceInterfaceDetailW(list, &disk, None, 0, Some(&mut need), None);
            if need == 0 {
                continue;
            }
            let mut buffer = vec![0u64; need as usize / 8 + 2];
            let detail = buffer.as_mut_ptr().cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
            (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            let mut info = SP_DEVINFO_DATA { cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
            if SetupDiGetDeviceInterfaceDetailW(list, &disk, Some(detail), need, None, Some(&mut info)).is_err() {
                continue;
            }
            if disk_number(PCWSTR(std::ptr::addr_of!((*detail).DevicePath).cast())) == Some(wanted) {
                found = Some(info.DevInst);
                break;
            }
        }
        let _ = SetupDiDestroyDeviceInfoList(list);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// USB drives, cards and discs can be ejected; the PC's own disks, network drives and the drive
    /// Windows runs from can't.
    #[test]
    fn only_what_can_be_taken_out_is_offered() {
        let inside = || false;
        let outside = || true;
        assert!(offered("Removable Disk", true, false, inside));
        assert!(!offered("Removable Disk", false, false, inside), "an empty card slot");
        assert!(offered("CD Drive", true, false, inside));
        assert!(offered("CD Drive", false, false, inside), "an empty tray opens too");
        assert!(offered("Local Disk", true, false, outside), "an external hard disk");
        assert!(!offered("Local Disk", true, false, inside));
        assert!(!offered("Network Drive", true, false, outside));
        assert!(!offered("RAM Disk", true, false, outside));
        for kind in ["Removable Disk", "Local Disk"] {
            assert!(!offered(kind, true, true, outside), "Windows running from a USB disk");
        }
    }

    /// This only looks: nothing is ejected.
    #[test]
    fn the_windows_drive_is_never_offered() {
        let c = format!("{}\\", std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into()));
        assert!(!can_eject(&c, "Local Disk", true));
        assert!(!is_gone(&c));
    }
}
