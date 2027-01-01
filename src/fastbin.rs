//! A fast way into the Recycle Bin, for folders and many items on this PC's own drives. Windows'
//! copy engine walks a folder item by item before it moves it to the bin, which takes long for a
//! folder of thousands of files. A move inside one drive is only a rename, so Glint does what
//! Windows' bin does, at once:
//!
//! - it writes the `$I…` file (Windows 10/11's format: where the item was, its size, when it was
//!   deleted) into `X:\$Recycle.Bin\<your user id>\`,
//! - and renames the item to the matching `$R…` name next to it.
//!
//! Windows' bin, File Explorer and Glint's own Recycle Bin then list it, restore it and empty it as
//! any other deleted item. Nothing needs admin: the folder is yours.
//!
//! Only where nothing can go wrong in a way Windows would handle differently: a fixed NTFS drive
//! of this PC, whose bin folder is already there, that isn't set to delete at once and has room
//! for the items (its "Maximum size"). Anything else - USB sticks, network drives, paths too long
//! for the bin, an item another program holds open - goes through Windows as before.

use std::path::Path;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
use windows::Win32::System::Registry::{RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD};
use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetVolumeInformationW, GetVolumeNameForVolumeMountPointW, MoveFileExW, MOVE_FILE_FLAGS};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::{SHChangeNotify, SHQueryRecycleBinW, SHCNE_CREATE, SHCNE_DELETE, SHCNE_MKDIR, SHCNE_RMDIR, SHCNF_PATHW, SHQUERYRBINFO};

use crate::fileops::{self, exists};
use crate::folder::{extension, file_name, join, wide};
use crate::log;

/// Fewer files than this (and no folder): Windows' way, which is quick enough then.
const FEW: usize = 20;
/// How long working out folders' sizes (for their `$I…` files) may take before the rest is left
/// uncounted.
const SIZE_TIME: std::time::Duration = std::time::Duration::from_secs(2);

/// What the fast way did: the items now in the bin, and the ones left for Windows' way.
pub struct Done {
    pub binned: Vec<String>,
    pub left: Vec<String>,
}

/// Moves `paths` to the Recycle Bin the fast way where it can. None when it doesn't apply at all
/// (too few items, or none on a drive it works on): Windows does the lot.
pub fn recycle(paths: &[String]) -> Option<Done> {
    let folders = paths.iter().filter(|p| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())).count();
    if folders == 0 && paths.len() < FEW {
        return None;
    }
    let sid = user_sid()?;
    let start = std::time::Instant::now();
    let mut binned = Vec::new();
    let mut left = Vec::new();
    // By drive: each has its own bin folder, setting and room.
    let mut drives: Vec<(String, Vec<&String>)> = Vec::new();
    for p in paths {
        match drive_of(p) {
            Some(d) => match drives.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(&d)) {
                Some((_, list)) => list.push(p),
                None => drives.push((d, vec![p])),
            },
            None => left.push(p.clone()),
        }
    }
    for (root, items) in drives {
        let bin = join(&join(&root, "$Recycle.Bin"), &sid);
        if !usable(&root, &bin) {
            left.extend(items.into_iter().cloned());
            continue;
        }
        let deadline = std::time::Instant::now() + SIZE_TIME;
        let sizes: Vec<u64> = items.iter().map(|p| size_of(p, deadline)).collect();
        if !has_room(&root, sizes.iter().sum()) {
            left.extend(items.into_iter().cloned());
            continue;
        }
        let deleted = crate::recycle::now_filetime();
        for (p, size) in items.into_iter().zip(sizes) {
            match bin_one(p, &bin, size, deleted) {
                Ok(()) => binned.push(p.clone()),
                Err(why) => {
                    log::line(&format!("fast bin: {p} goes Windows' way ({why})"));
                    left.push(p.clone());
                }
            }
        }
    }
    if binned.is_empty() {
        return None; // nothing moved: Windows does the lot
    }
    crate::recycle::saw_full(true);
    // (The desktop's bin icon shows full now, as after Windows' own delete.)
    crate::recycle::update_bin_icon();
    log::line(&format!("fast bin: {} items in {:.1} ms, {} left for Windows", binned.len(), start.elapsed().as_secs_f64() * 1000.0, left.len()));
    Some(Done { binned, left })
}

/// "C:\" for a path on a fixed drive of this PC that the bin can take; None otherwise.
fn drive_of(path: &str) -> Option<String> {
    let b = path.as_bytes();
    if b.len() < 4 || b[1] != b':' || b[2] != b'\\' || !b[0].is_ascii_alphabetic() || !fileops::can_recycle(path) {
        return None;
    }
    // Never anything inside a bin, or a drive itself.
    if path.to_ascii_lowercase().contains("\\$recycle.bin") || !fileops::is_full_item_path(path) {
        return None;
    }
    ntfs_drive_of(path)
}

/// The drive letter of a full path on a drive of this PC (a capital).
pub fn drive_letter(path: &str) -> Option<char> {
    let b = path.as_bytes();
    (b.len() >= 3 && b[1] == b':' && b[2] == b'\\' && b[0].is_ascii_alphabetic()).then(|| (b[0] as char).to_ascii_uppercase())
}

/// The drive ("C:\\") a full path is on, if that is a fixed NTFS drive of this PC.
pub fn ntfs_drive_of(path: &str) -> Option<String> {
    fixed_drive_of(path).filter(|d| d.system == "NTFS").map(|d| d.root)
}

/// A fixed drive of this PC.
pub struct FixedDrive {
    /// "C:\\".
    pub root: String,
    /// "NTFS", "exFAT", "ReFS"...
    pub system: String,
    /// Whether its files can have extra streams (the "came from the internet" mark is one).
    pub streams: bool,
}

/// The drive a full path is on, if that is a fixed drive of this PC.
pub fn fixed_drive_of(path: &str) -> Option<FixedDrive> {
    let root = format!("{}:\\", drive_letter(path)?);
    let w = wide(&root);
    // SAFETY: NUL-terminated root that outlives the call.
    if unsafe { GetDriveTypeW(PCWSTR(w.as_ptr())) } != 3 {
        return None; // not DRIVE_FIXED
    }
    let mut system = [0u16; 32];
    let mut can = 0u32;
    // SAFETY: as above; `system` is a valid buffer, `can` a valid out-pointer.
    unsafe { GetVolumeInformationW(PCWSTR(w.as_ptr()), None, None, None, Some(&mut can), Some(&mut system)) }.ok()?;
    let len = system.iter().position(|&c| c == 0).unwrap_or(system.len());
    let streams = can & 0x40000 != 0; // FILE_NAMED_STREAMS
    Some(FixedDrive { root, system: String::from_utf16_lossy(&system[..len]), streams })
}

/// The user's own folders (Documents, the desktop, their whole folder) and Windows' own.
pub fn own_folders() -> Vec<String> {
    let windows = ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "ProgramData", "PUBLIC"].iter().filter_map(|v| std::env::var(v).ok());
    crate::shell::known_folders().into_iter().map(|k| k.path).chain(windows).filter(|p| !p.is_empty()).collect()
}

/// Whether `path` is one of these folders or has one in it, or is a folder that is set up as
/// something special (Windows marks those read-only or system): more goes with moving or deleting
/// one than its files, and Windows' way knows what.
pub fn is_own_folder(path: &str, own: &[String]) -> bool {
    let Some(attrs) = fileops::attributes(path) else { return true };
    attrs & 0x10 != 0 && (attrs & (1 | 4) != 0 || own.iter().any(|f| fileops::is_same_or_inside(f, path)))
}

/// Whether drive `root`'s bin can take items the fast way: your bin folder is there (Windows
/// makes it, with the right permissions, the first time something is deleted there), and the drive
/// isn't set to "Don't move files to the Recycle Bin".
fn usable(root: &str, bin: &str) -> bool {
    if !Path::new(bin).is_dir() {
        return false;
    }
    bin_allowed(policy("NoRecycleFiles"), bin_setting(root, "NukeOnDelete"))
}

/// Whether things may go to the bin, by the policy "Do not move deleted files to the Recycle Bin"
/// (a managed PC) and the drive's own "Don't move files to the Recycle Bin". When not, Windows'
/// way does the delete (and warns that it's for good).
fn bin_allowed(no_recycle_policy: Option<u32>, nuke_on_delete: Option<u32>) -> bool {
    !matches!(no_recycle_policy, Some(n) if n != 0) && !matches!(nuke_on_delete, Some(n) if n != 0)
}

/// A number set by policy for Explorer (Software\...\Policies\Explorer), the computer's first,
/// then the user's.
fn policy(name: &str) -> Option<u32> {
    let key = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Policies\\Explorer");
    let n = wide(name);
    let read = |root: HKEY| {
        let mut value = 0u32;
        let mut size = 4u32;
        // SAFETY: NUL-terminated strings; `value` holds a DWORD and `size` says so.
        unsafe { RegGetValueW(root, PCWSTR(key.as_ptr()), PCWSTR(n.as_ptr()), RRF_RT_REG_DWORD, None, Some(&mut value as *mut u32 as *mut _), Some(&mut size)) }
            .is_ok()
            .then_some(value)
    };
    read(HKEY_LOCAL_MACHINE).or_else(|| read(HKEY_CURRENT_USER))
}

/// Whether drive `root`'s bin has room for `more` bytes: what it holds plus them stays under its
/// "Maximum size" (Windows' own when it's not set: 5% of the drive).
fn has_room(root: &str, more: u64) -> bool {
    let w = wide(root);
    let mut info = SHQUERYRBINFO { cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
    // SAFETY: NUL-terminated root; `info` has its size set.
    if unsafe { SHQueryRecycleBinW(PCWSTR(w.as_ptr()), &mut info) }.is_err() {
        return false;
    }
    let max = bin_max(policy("RecycleBinSize"), bin_setting(root, "MaxCapacity"), || drive_size(root).unwrap_or(0));
    (info.i64Size.max(0) as u64).saturating_add(more) <= max
}

/// The most a drive's bin may hold, in bytes: the policy "Maximum allowed Recycle Bin size" (a
/// percentage of the drive) wins over the drive's own "Maximum size" (MB); with neither, Windows'
/// own 5% of the drive.
fn bin_max(policy_percent: Option<u32>, setting_mb: Option<u32>, drive: impl Fn() -> u64) -> u64 {
    match (policy_percent, setting_mb) {
        (Some(pct), _) => drive() / 100 * pct.min(100) as u64,
        (None, Some(mb)) => mb as u64 * 1024 * 1024,
        (None, None) => drive() / 20,
    }
}

/// A number in drive `root`'s Recycle Bin settings (HKCU\...\BitBucket\Volume\{its id}).
fn bin_setting(root: &str, name: &str) -> Option<u32> {
    let mut volume = [0u16; 64];
    let w = wide(root);
    // SAFETY: NUL-terminated root; `volume` is big enough for "\\?\Volume{GUID}\".
    unsafe { GetVolumeNameForVolumeMountPointW(PCWSTR(w.as_ptr()), &mut volume) }.ok()?;
    let len = volume.iter().position(|&c| c == 0).unwrap_or(0);
    let volume = String::from_utf16_lossy(&volume[..len]);
    let id = volume.trim_end_matches('\\').rsplit('\\').next()?.trim_start_matches("Volume").to_string();
    let key = format!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\BitBucket\\Volume\\{id}");
    let (k, n) = (wide(&key), wide(name));
    let mut value = 0u32;
    let mut size = 4u32;
    // SAFETY: NUL-terminated strings; `value` holds a DWORD and `size` says so.
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), RRF_RT_REG_DWORD, None, Some(&mut value as *mut u32 as *mut _), Some(&mut size))
    }
    .is_ok()
    .then_some(value)
}

/// The size of drive `root`, in bytes.
fn drive_size(root: &str) -> Option<u64> {
    let w = wide(root);
    let mut total = 0u64;
    // SAFETY: NUL-terminated root; valid out-pointer.
    unsafe { GetDiskFreeSpaceExW(PCWSTR(w.as_ptr()), None, Some(&mut total), None) }.ok()?;
    Some(total)
}

/// The bytes in `path` (a file's size, or everything in a folder), counted until `deadline`.
fn size_of(path: &str, deadline: std::time::Instant) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return 0 };
    if !meta.is_dir() {
        return meta.len();
    }
    // (A link to a folder is moved as the link: what it points at stays.)
    if meta.file_type().is_symlink() || std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0 {
        return 0;
    }
    let mut total = 0;
    let mut stack = vec![std::path::PathBuf::from(path)];
    while let Some(dir) = stack.pop() {
        if std::time::Instant::now() > deadline {
            break;
        }
        let Ok(list) = std::fs::read_dir(&dir) else { continue };
        for e in list.flatten() {
            let Ok(m) = e.metadata() else { continue };
            if m.is_dir() && !m.file_type().is_symlink() {
                stack.push(e.path());
            } else {
                total += m.len();
            }
        }
    }
    total
}

/// Moves one item into `bin` (its `$I…` file first, so the bin never holds an item it can't
/// explain).
fn bin_one(path: &str, bin: &str, size: u64, deleted: u64) -> Result<(), String> {
    let name = file_name(path);
    let ext = extension(name);
    let ext = if ext.is_empty() { String::new() } else { format!(".{ext}") };
    let is_dir = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?.is_dir();
    for _ in 0..20 {
        let code = random_code();
        let (r, i) = (join(bin, &format!("$R{code}{ext}")), join(bin, &format!("$I{code}{ext}")));
        if exists(&r) || exists(&i) {
            continue;
        }
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&i)
            .and_then(|mut f| std::io::Write::write_all(&mut f, &info_bytes(path, size, deleted)))
            .map_err(|e| format!("$I: {e}"))?;
        let (from, to) = (crate::folder::wide_path(path), crate::folder::wide_path(&r));
        // SAFETY: NUL-terminated paths that outlive the call. No flags: never replaces, never
        // copies (the bin is on the same drive, so this is a rename).
        if let Err(e) = unsafe { MoveFileExW(PCWSTR(from.as_ptr()), PCWSTR(to.as_ptr()), MOVE_FILE_FLAGS(0)) } {
            let _ = std::fs::remove_file(&i);
            return Err(e.message().to_string());
        }
        // Explorer windows, the desktop and Glint's own bin hear about it.
        let (old, new) = (wide(path), wide(&r));
        // SAFETY: NUL-terminated paths that outlive the calls.
        unsafe {
            SHChangeNotify(if is_dir { SHCNE_RMDIR } else { SHCNE_DELETE }, SHCNF_PATHW, Some(old.as_ptr() as _), None);
            SHChangeNotify(if is_dir { SHCNE_MKDIR } else { SHCNE_CREATE }, SHCNF_PATHW, Some(new.as_ptr() as _), None);
        }
        return Ok(());
    }
    Err("no free name in the bin".into())
}

/// Six letters and digits, as Windows' `$R…` names have.
fn random_code() -> String {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut seed = crate::recycle::now_filetime() ^ (std::process::id() as u64).rotate_left(32);
    let mut b = [0u8; 8];
    // (Windows' random bytes when it has them.)
    if getrandom(&mut b) {
        seed ^= u64::from_le_bytes(b);
    }
    (0..6)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            CHARS[(seed % CHARS.len() as u64) as usize] as char
        })
        .collect()
}

fn getrandom(b: &mut [u8]) -> bool {
    use windows::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
    // SAFETY: `b` is a valid buffer for the call.
    unsafe { BCryptGenRandom(None, b, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.is_ok()
}

/// An `$I…` file in the Windows 10/11 format: version 2, the size, when, the path's length in
/// characters (with its end zero), the path.
pub fn info_bytes(original: &str, size: u64, deleted: u64) -> Vec<u8> {
    let path: Vec<u16> = original.encode_utf16().chain([0]).collect();
    let mut out = Vec::with_capacity(28 + path.len() * 2);
    out.extend(2u64.to_le_bytes());
    out.extend(size.to_le_bytes());
    out.extend(deleted.to_le_bytes());
    out.extend((path.len() as u32).to_le_bytes());
    out.extend(path.iter().flat_map(|u| u.to_le_bytes()));
    out
}

/// Your user id ("S-1-5-21-…"): the name of your folder in each drive's bin.
pub(crate) fn user_sid() -> Option<String> {
    // SAFETY: our own process's token, read into a buffer of the size Windows asks for, closed
    // after; the string Windows makes is freed with LocalFree.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let mut need = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut need);
        let mut buf = vec![0u64; (need as usize).div_ceil(8).max(1)];
        let got = GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr() as *mut _), need, &mut need);
        let _ = CloseHandle(token);
        got.ok()?;
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut text = windows::core::PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut text).ok()?;
        let sid = text.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(text.0 as *mut _)));
        sid
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policies_for_the_recycle_bin_are_kept() {
        assert!(bin_allowed(None, None));
        assert!(bin_allowed(Some(0), Some(0)));
        assert!(!bin_allowed(Some(1), None), "Do not move deleted files to the Recycle Bin");
        assert!(!bin_allowed(None, Some(1)));
        let drive = || 1_000_000_000u64;
        assert_eq!(bin_max(None, None, drive), 50_000_000);
        assert_eq!(bin_max(None, Some(10), drive), 10 * 1024 * 1024);
        assert_eq!(bin_max(Some(1), Some(10_000), drive), 10_000_000, "the policy wins");
    }

    #[test]
    fn info_files_read_back_as_windows_writes_them() {
        let bytes = info_bytes("C:\\Users\\me\\Holiday \u{1F600} #1", 4096, 133_000_000_000_000_000);
        let info = crate::recycle::parse_info(&bytes).expect("reads");
        assert_eq!((info.original.as_str(), info.size, info.deleted), ("C:\\Users\\me\\Holiday \u{1F600} #1", 4096, 133_000_000_000_000_000));
    }

    #[test]
    fn codes_are_six_letters_or_digits_and_differ() {
        let a = random_code();
        assert_eq!(a.len(), 6);
        assert!(a.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()));
        assert!((0..20).map(|_| random_code()).collect::<std::collections::HashSet<_>>().len() > 15);
    }

    #[test]
    fn only_this_pcs_full_item_paths() {
        assert!(drive_of("\\\\nas\\x\\a").is_none());
        assert!(drive_of("C:\\").is_none());
        assert!(drive_of("C:\\$Recycle.Bin\\S-1\\$RABC.txt").is_none());
    }
}
