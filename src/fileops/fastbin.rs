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
//! for the bin, an item another program holds open, files that are only online - goes through
//! Windows as before.
//!
//! Also here: deleting for good, on the drives of this PC ([`delete`]). Windows' engine again does one
//! item after another; here several threads delete at once on a solid-state drive. What can't be
//! deleted this way stays for Windows' engine, with its messages. Links are never gone through.

use std::cell::RefCell;
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
use windows::Win32::System::Registry::{RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD};
use windows::Win32::Storage::FileSystem::{
    DeleteFileW, GetFileInformationByHandle, SetFileAttributesW, BY_HANDLE_FILE_INFORMATION, DELETE, FILE_FLAGS_AND_ATTRIBUTES, FILE_LIST_DIRECTORY,
    FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
};
use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetVolumeInformationW, GetVolumeNameForVolumeMountPointW, MoveFileExW, MOVE_FILE_FLAGS};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::{SHChangeNotify, SHQueryRecycleBinW, SHCNE_CREATE, SHCNE_DELETE, SHCNE_MKDIR, SHCNE_RMDIR, SHCNF_PATHW, SHQUERYRBINFO};

use crate::fileops::{self, exists};
use crate::folder::{extension, file_name, join, parent, wide, wide_path};
use crate::{fileops::copyqueue, fileops::fastcopy, log, preview::peek};

/// Fewer files than this (and no folder): Windows' way, which is quick enough then.
const FEW: usize = 20;
/// How long working out folders' sizes (for the room in the bin and their `$I…` files) may take
/// before the rest is left for Windows' way, which takes longer than this for a folder that big.
const SIZE_TIME: Duration = Duration::from_secs(10);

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
    let start = Instant::now();
    let mut binned = Vec::new();
    let mut left = Vec::new();
    // By drive: each has its own bin folder, setting and room.
    let mut drives: Vec<(String, Vec<&String>)> = Vec::new();
    let mut asked = Vec::new();
    for p in paths {
        match drive_of(p, &mut asked) {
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
        let deadline = Instant::now() + SIZE_TIME;
        let mut sized = Vec::new();
        for p in items {
            match size_of(p, deadline) {
                Some(size) => sized.push((p, size)),
                None => {
                    log::line(&format!("fast bin: {p} goes Windows' way (its size can't be told, or some of it is only online)"));
                    left.push(p.clone());
                }
            }
        }
        if sized.is_empty() {
            continue;
        }
        if !has_room(&root, sized.iter().fold(0, |sum, (_, size)| sum.saturating_add(*size))) {
            left.extend(sized.into_iter().map(|(p, _)| p.clone()));
            continue;
        }
        let deleted = crate::fileops::recycle::now_filetime();
        for (p, size) in sized {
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
    crate::fileops::recycle::saw_full(true);
    // (The desktop's bin icon shows full now, as after Windows' own delete.)
    crate::fileops::recycle::update_bin_icon();
    log::line(&format!("fast bin: {} items in {:.1} ms, {} left for Windows", binned.len(), start.elapsed().as_secs_f64() * 1000.0, left.len()));
    Some(Done { binned, left })
}

/// "C:\" for a path on a fixed drive of this PC that the bin can take; None otherwise. `asked`: what
/// the drives before were found to be, so that each is asked once.
fn drive_of(path: &str, asked: &mut Vec<(char, Option<String>)>) -> Option<String> {
    let b = path.as_bytes();
    if b.len() < 4 || b[1] != b':' || b[2] != b'\\' || !b[0].is_ascii_alphabetic() || !fileops::can_recycle(path) {
        return None;
    }
    // Never anything inside a bin, or a drive itself.
    if path.to_ascii_lowercase().contains("\\$recycle.bin") || !fileops::is_full_item_path(path) {
        return None;
    }
    let letter = drive_letter(path)?;
    if let Some((_, drive)) = asked.iter().find(|(l, _)| *l == letter) {
        return drive.clone();
    }
    let drive = ntfs_drive_of(path);
    asked.push((letter, drive.clone()));
    drive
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

/// The bytes in `path` (a file's size, or everything in a folder). None when that can't be told
/// before `deadline` or for something in it, or when some of it is only online: a move out of the
/// folder a cloud app looks after would fetch all of that first.
fn size_of(path: &str, deadline: Instant) -> Option<u64> {
    let meta = std::fs::symlink_metadata(fileops::std_path(path)).ok()?;
    if meta.file_attributes() & peek::NOT_HERE != 0 {
        return None;
    }
    if !meta.is_dir() {
        return Some(meta.len());
    }
    // (A link to a folder is moved as the link: what it points at stays.)
    if meta.file_type().is_symlink() || meta.file_attributes() & 0x400 != 0 {
        return Some(0);
    }
    let mut total = 0u64;
    let mut stack = vec![path.to_string()];
    while let Some(dir) = stack.pop() {
        for (i, e) in std::fs::read_dir(fileops::std_path(&dir)).ok()?.enumerate() {
            if i % 256 == 0 && Instant::now() > deadline {
                return None;
            }
            let e = e.ok()?;
            let m = e.metadata().ok()?;
            if m.file_attributes() & peek::NOT_HERE != 0 {
                return None;
            }
            if m.is_dir() && !m.file_type().is_symlink() {
                stack.push(join(&dir, &e.file_name().into_string().ok()?));
            } else {
                total = total.saturating_add(m.len());
            }
        }
    }
    Some(total)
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
    let mut seed = crate::fileops::recycle::now_filetime() ^ (std::process::id() as u64).rotate_left(32);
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

// ---------------------------------------------------------------- deleting for good

/// Fewer files and folders than this: Windows' way, which is quick enough then.
const FEW_FOR_GOOD: usize = 100;
/// Files a thread deletes in one folder before it goes to another.
const AT_A_TIME: usize = 64;
/// A delete that takes longer than this shows in the copy queue's list, with Pause and Cancel.
const SHOWS_AFTER: Duration = Duration::from_millis(400);

/// What [`delete`] did.
pub struct Deleted {
    /// The items that are still there (or something in them is), for Windows' way.
    pub left: Vec<String>,
    pub cancelled: bool,
}

/// Deletes `paths` for good, where this way can. None: nothing has changed, and Windows does the
/// lot.
pub fn delete(paths: &[String]) -> Option<Deleted> {
    delete_watched(paths, &Watched::new(format!("Deleting {}", fileops::items_text(paths))))
}

fn delete_watched(paths: &[String], watch: &Watched) -> Option<Deleted> {
    // (A Cancel is an answer of its own at every step: None would have Windows delete it all.)
    let found = find(paths, &|| watch.look()).filter(|_| copyqueue::between_items());
    let Some(found) = found else { return Some(Deleted { left: Vec::new(), cancelled: true }) };
    if found.count() < FEW_FOR_GOOD {
        return None;
    }
    let start = Instant::now();
    let whole = clear(&found, if found.solid { fastcopy::threads() } else { 1 }, watch);
    let left: Vec<String> = paths.iter().filter(|p| exists(p)).cloned().collect();
    let cancelled = !left.is_empty() && !(whole && copyqueue::between_items());
    log::line(&format!("fast delete: {} items in {:.0} ms, {} left for Windows, cancelled {cancelled}", found.count(), start.elapsed().as_secs_f64() * 1000.0, left.len()));
    Some(Deleted { left, cancelled })
}

/// The copy queue's place of a delete, taken only when it goes on for a while.
struct Watched {
    since: Instant,
    label: String,
    ticket: RefCell<Option<copyqueue::Ticket>>,
    /// The same for the threads that help, once there is one.
    share: OnceLock<copyqueue::Share>,
}

impl Watched {
    fn new(label: String) -> Watched {
        Watched { since: Instant::now(), label, ticket: RefCell::new(None), share: OnceLock::new() }
    }

    /// Now and then on the job's own thread: shows it when it's time, and holds it while it's
    /// paused. False: cancelled.
    fn look(&self) -> bool {
        let mut ticket = self.ticket.borrow_mut();
        if ticket.is_none() && self.since.elapsed() >= SHOWS_AFTER {
            let new = copyqueue::Ticket::join_beside(self.label.clone());
            if new.wait_turn() {
                let _ = self.share.set(copyqueue::share());
                *ticket = Some(new);
            }
        }
        copyqueue::between_items()
    }
}

/// A folder and the files directly in it that can go.
struct Folder {
    path: String,
    /// Their names, with a "/" (which no name has) after each.
    names: String,
    count: usize,
    /// Which folder it is, however it's called: its drive's number and its own there.
    id: (u32, u64),
    /// Whether it goes too. (Not the folder that loose files are picked from.)
    goes: bool,
}

/// What [`find`] found, outer folders before the ones in them.
#[derive(Default)]
struct Found {
    folders: Vec<Folder>,
    /// All of it is on solid-state drives.
    solid: bool,
}

impl Found {
    fn count(&self) -> usize {
        self.folders.iter().map(|f| f.count + f.goes as usize).sum()
    }
}

/// Lists all there is to delete. What isn't plain (links, files that are only online, folders that
/// can't be read, Windows' own folders) isn't in it: it stays where it is, and the folders it's in
/// do too. None: cancelled.
fn find(paths: &[String], keep_on: &dyn Fn() -> bool) -> Option<Found> {
    let own = own_folders();
    let mut found = Found { solid: true, ..Default::default() };
    let mut drives: Vec<(char, Option<bool>)> = Vec::new();
    let mut loose: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for p in paths {
        let Some(solid) = deletes_here(p, &mut drives) else { continue };
        let Some(attrs) = fileops::attributes(p).filter(|a| a & (0x400 | peek::NOT_HERE) == 0) else { continue };
        if is_own_folder(p, &own) {
            continue;
        }
        if attrs & 0x10 == 0 {
            let Some(dir) = parent(p) else { continue };
            let at = match loose.get(&dir) {
                Some(&at) => at,
                None => {
                    let Some((_held, id)) = hold(&dir) else { continue };
                    found.folders.push(Folder { path: dir.clone(), names: String::new(), count: 0, id, goes: false });
                    loose.insert(dir, found.folders.len() - 1);
                    found.folders.len() - 1
                }
            };
            let folder = &mut found.folders[at];
            folder.names.push_str(file_name(p));
            folder.names.push('/');
            folder.count += 1;
        } else {
            let first = found.folders.len();
            if !find_in(p, &mut found.folders, keep_on)? {
                found.folders.truncate(first);
                continue;
            }
        }
        found.solid &= solid;
    }
    Some(found)
}

/// Whether `path` is an item this way may delete: one in a folder on a drive of this PC (a USB
/// stick too, not a network drive), never a drive itself or anything in a Recycle Bin. If so,
/// whether the drive is solid-state (asked once for each, and kept in `drives`).
fn deletes_here(path: &str, drives: &mut Vec<(char, Option<bool>)>) -> Option<bool> {
    let letter = drive_letter(path)?;
    let odd = |part: &str| part.is_empty() || part.ends_with('.') || part.ends_with(' ');
    if !fileops::is_full_item_path(path) || path.contains('/') || path[3..].split('\\').any(odd) || path.to_ascii_lowercase().contains("\\$recycle.bin") {
        return None;
    }
    let solid = match drives.iter().find(|(l, _)| *l == letter) {
        Some(&(_, solid)) => solid,
        None => {
            let root = format!("{letter}:\\");
            let w = wide(&root);
            // SAFETY: NUL-terminated root that outlives the call. (DRIVE_REMOVABLE, DRIVE_FIXED)
            let here = matches!(unsafe { GetDriveTypeW(PCWSTR(w.as_ptr())) }, 2 | 3);
            let solid = here.then(|| fastcopy::solid_state(&root));
            drives.push((letter, solid));
            solid
        }
    }?;
    // (Another disk mounted in a folder: what kind that is, the letter doesn't say.)
    Some(solid && fileops::item_volume(path).len() == 2)
}

/// Lists the folder `top` and all in it. Some(false): something in it is only online, and Windows
/// should do the whole folder. None: cancelled.
fn find_in(top: &str, folders: &mut Vec<Folder>, keep_on: &dyn Fn() -> bool) -> Option<bool> {
    let mut todo = vec![top.to_string()];
    while let Some(path) = todo.pop() {
        if !keep_on() {
            return None;
        }
        // (Held while it's listed, so that it's this folder that is, and no other in its place.)
        let Some((_held, id)) = hold(&path) else { continue };
        let mut folder = Folder { path, names: String::new(), count: 0, id, goes: true };
        let Ok(items) = std::fs::read_dir(fileops::std_path(&folder.path)) else { continue };
        for item in items.flatten() {
            let (Ok(about), Ok(name)) = (item.metadata(), item.file_name().into_string()) else { continue };
            let attrs = about.file_attributes();
            if attrs & peek::NOT_HERE != 0 {
                return Some(false);
            }
            if attrs & 0x400 != 0 {
                continue;
            }
            if attrs & 0x10 != 0 {
                todo.push(join(&folder.path, &name));
            } else {
                folder.names.push_str(&name);
                folder.names.push('/');
                folder.count += 1;
            }
        }
        folders.push(folder);
    }
    Some(true)
}

/// Opens the folder `path`, and says which it is. While it's open nothing can take its place: it
/// can't be renamed, moved or deleted. None for a link to a folder.
fn hold(path: &str) -> Option<(std::fs::File, (u32, u64))> {
    // (The right to list it: with less than that, Windows doesn't keep others from renaming it.)
    let dir = fastcopy::open_itself(path, FILE_LIST_DIRECTORY.0 | FILE_READ_ATTRIBUTES.0, FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0).ok()?;
    let mut about = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: an open handle and a valid out-pointer.
    unsafe { GetFileInformationByHandle(HANDLE(dir.as_raw_handle()), &mut about) }.ok()?;
    (about.dwFileAttributes & (0x10 | 0x400) == 0x10).then_some((dir, (about.dwVolumeSerialNumber, (about.nFileIndexHigh as u64) << 32 | about.nFileIndexLow as u64)))
}

/// Deletes what [`find`] found: the files, `threads` at once, then the folders that are empty now,
/// inner ones first. False: cancelled.
fn clear(found: &Found, threads: usize, watch: &Watched) -> bool {
    // A few files of each folder in turn: threads that delete in the same folder wait for each
    // other. As (the turn, the folder, where the names start and end).
    let mut parts: Vec<(usize, usize, usize, usize)> = Vec::new();
    for (i, f) in found.folders.iter().enumerate() {
        let (mut start, mut turn) = (0, 0);
        while start < f.names.len() {
            let len = f.names[start..].match_indices('/').nth(AT_A_TIME - 1).map_or(f.names.len() - start, |(at, _)| at + 1);
            parts.push((turn, i, start, start + len));
            start += len;
            turn += 1;
        }
    }
    parts.sort_unstable();
    let (all, done) = (found.count().max(1), AtomicUsize::new(0));
    let tick = || {
        if watch.look() {
            copyqueue::progress(1_000_000, (done.load(Ordering::SeqCst) as u64 * 1_000_000 / all as u64) as u32);
        }
    };
    let share = &watch.share;
    let keep_on = || {
        if let Some(share) = share.get() {
            share.enter();
        }
        copyqueue::between_items()
    };
    let whole = std::sync::atomic::AtomicBool::new(true);
    let stopped = || {
        whole.store(false, Ordering::SeqCst);
        false
    };
    let files = |i: usize| {
        let (_, folder, start, end) = parts[i];
        let folder = &found.folders[folder];
        // (The same folder as was listed, and it stays that until these files are gone.)
        let Some(_held) = hold(&folder.path).filter(|(_, id)| *id == folder.id) else { return true };
        for name in folder.names[start..end].split_terminator('/') {
            if !keep_on() {
                return stopped();
            }
            delete_file(&join(&folder.path, name));
            done.fetch_add(1, Ordering::SeqCst);
        }
        true
    };
    fastcopy::several(parts.len(), threads, &files, &tick);
    // By how deep they are, the deepest first: those of one depth don't get in each other's way.
    let mut folders: Vec<(usize, &Folder)> = found.folders.iter().filter(|f| f.goes).map(|f| (f.path.matches('\\').count(), f)).collect();
    folders.sort_by_key(|&(depth, _)| std::cmp::Reverse(depth));
    for same in folders.chunk_by(|a, b| a.0 == b.0) {
        if !whole.load(Ordering::SeqCst) {
            break;
        }
        let remove = |i: usize| {
            if !keep_on() {
                return stopped();
            }
            let folder = same[i].1;
            if hold(&folder.path).is_some_and(|(_, id)| id == folder.id) {
                fastcopy::remove_empty(&folder.path);
            }
            done.fetch_add(1, Ordering::SeqCst);
            true
        };
        fastcopy::several(same.len(), threads, &remove, &tick);
    }
    whole.into_inner()
}

/// Deletes one file, also a read-only one. Something else that has its name now (a link, a
/// folder) stays, as does a file another program holds.
fn delete_file(path: &str) {
    let Ok(file) = fastcopy::open_itself(path, DELETE.0 | FILE_READ_ATTRIBUTES.0, fastcopy::SHARE_ALL) else { return };
    let Ok(attrs) = file.metadata().map(|m| m.file_attributes()) else { return };
    // ERROR_INVALID_FUNCTION, NOT_SUPPORTED, INVALID_PARAMETER, CALL_NOT_IMPLEMENTED: drives that
    // aren't NTFS (USB sticks) don't know this way.
    if attrs & (0x10 | 0x400) != 0 || !matches!(fastcopy::dispose(&file), Err(1 | 50 | 87 | 120)) {
        return;
    }
    drop(file);
    let w = wide_path(path);
    // SAFETY: a NUL-terminated path that outlives the calls.
    unsafe {
        if attrs & 1 != 0 {
            let _ = SetFileAttributesW(PCWSTR(w.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(attrs & !1));
        }
        if DeleteFileW(PCWSTR(w.as_ptr())).is_err() && attrs & 1 != 0 {
            let _ = SetFileAttributesW(PCWSTR(w.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(attrs));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::fileops::fastcopy::tests::{all, filled, junction, read_only, Scratch};

    fn listed(paths: &[String]) -> Found {
        find(paths, &|| true).expect("not cancelled")
    }

    #[test]
    fn everything_asked_for_is_deleted_and_nothing_else() {
        let s = Scratch::new("good-all");
        let top = filled(&s, 300);
        read_only(join(&top, "3\\inner\\file 3 \u{1f600}.txt").as_ref(), true);
        read_only(join(&top, "4\\inner").as_ref(), true);
        let mut deep = join(&top, "deep");
        while deep.len() < 300 {
            deep = join(&deep, "a folder with a long name");
        }
        std::fs::create_dir_all(fileops::std_path(&deep)).unwrap();
        std::fs::write(fileops::std_path(&join(&deep, "a.txt")), "deep").unwrap();
        for name in ["loose.txt", "stays.txt"] {
            std::fs::write(s.at(name), name).unwrap();
        }
        let out = delete(&[top.clone(), s.at("loose.txt")]).expect("enough of them");
        assert!(!out.cancelled && out.left.is_empty(), "{:?}", out.left);
        assert!(!exists(&top) && !exists(&s.at("loose.txt")));
        assert_eq!(std::fs::read_to_string(s.at("stays.txt")).unwrap(), "stays.txt");
        assert!(exists(&s.at("to")));
    }

    #[test]
    fn a_link_stays_for_windows_and_nothing_behind_it_is_touched() {
        let s = Scratch::new("good-link");
        let top = filled(&s, 200);
        std::fs::create_dir(s.at("elsewhere")).unwrap();
        std::fs::write(s.at("elsewhere\\a.txt"), "a").unwrap();
        junction(&join(&top, "2\\link"), &s.at("elsewhere"));
        junction(&s.at("link itself"), &s.at("elsewhere"));
        let out = delete(&[top.clone(), s.at("link itself")]).expect("enough of them");
        assert_eq!(out.left, [top.clone(), s.at("link itself")]);
        assert_eq!(all(top.as_ref()).iter().map(|(n, ..)| n.as_str()).collect::<Vec<_>>(), ["2\\", "2\\link\\", "2\\link\\a.txt"], "all but the link and its folder went");
        assert_eq!(std::fs::read_to_string(s.at("elsewhere\\a.txt")).unwrap(), "a");
        for link in [join(&top, "2\\link"), s.at("link itself")] {
            std::fs::remove_dir(link).unwrap();
        }
    }

    #[test]
    fn a_folder_swapped_for_a_link_meanwhile_is_left_alone() {
        let s = Scratch::new("good-swap");
        let top = filled(&s, 70);
        let found = listed(&[top.clone()]);
        // One of the folders moves away, and a link takes its place: to one with the same names in it.
        std::fs::create_dir_all(s.at("two\\inner")).unwrap();
        std::fs::write(s.at("two\\inner\\file 2 \u{1f600}.txt"), "not this one").unwrap();
        std::fs::rename(join(&top, "2"), s.at("two before")).unwrap();
        junction(&join(&top, "2"), &s.at("two"));
        let watch = Watched::new("good-swap".into());
        assert!(clear(&found, 8, &watch));
        assert_eq!(std::fs::read_to_string(s.at("two\\inner\\file 2 \u{1f600}.txt")).unwrap(), "not this one");
        assert!(exists(&join(&top, "2")) && exists(&s.at("two\\inner")), "the link stays, and what it leads to");
        assert_eq!(all(s.at("two before").as_ref()).len(), 11, "as does what moved away");
        assert!(!exists(&join(&top, "3")), "the others went");
        std::fs::remove_dir(join(&top, "2")).unwrap();
    }

    #[test]
    fn a_file_in_use_stays_and_the_rest_goes() {
        use std::os::windows::fs::OpenOptionsExt;
        let s = Scratch::new("good-held");
        let top = filled(&s, 200);
        let name = "5\\inner\\file 5 \u{1f600}.txt";
        let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(join(&top, name)).unwrap();
        let out = delete(&[top.clone()]).expect("enough of them");
        assert_eq!((out.left.as_slice(), out.cancelled), ([top.clone()].as_slice(), false));
        assert_eq!(all(top.as_ref()).iter().map(|(n, ..)| n.as_str()).collect::<Vec<_>>(), ["5\\", "5\\inner\\", name]);
        drop(held);
    }

    #[test]
    fn a_folder_with_something_only_online_is_left_whole() {
        let s = Scratch::new("good-online");
        let top = filled(&s, 200);
        let before = all(top.as_ref()).len();
        let w = wide_path(&join(&top, "6\\inner\\file 6 \u{1f600}.txt"));
        // SAFETY: a NUL-terminated path that outlives the call. (FILE_ATTRIBUTE_OFFLINE)
        unsafe { SetFileAttributesW(PCWSTR(w.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(0x1000)) }.unwrap();
        assert!(delete(&[top.clone()]).is_none());
        assert_eq!(all(top.as_ref()).len(), before);
    }

    #[test]
    fn a_delete_that_takes_long_shows_and_can_be_cancelled() {
        let s = Scratch::new("good-cancel");
        let top = filled(&s, 200);
        let before = all(top.as_ref()).len();
        let label = format!("fast delete test {}", std::process::id());
        let mut watch = Watched::new(label.clone());
        let shown = || copyqueue::shown().into_iter().find(|t| t.label == label);
        assert!(watch.look() && shown().is_none(), "not at once");
        watch.since = Instant::now() - SHOWS_AFTER;
        assert!(watch.look());
        let id = shown().expect("in the list now").id;
        let found = listed(&[top.clone()]);
        copyqueue::cancel(id);
        assert!(!clear(&found, 8, &watch));
        assert_eq!(all(top.as_ref()).len(), before, "nothing went after the Cancel");
        assert!(find(&[top.clone()], &|| watch.look()).is_none());
        // Never handed to Windows, which would delete it after all.
        for paths in [vec![top.clone()], vec![join(&top, "nothing.txt")]] {
            assert!(delete_watched(&paths, &watch).expect("an answer").cancelled);
        }
        assert_eq!(all(top.as_ref()).len(), before);
        drop(watch);
        assert!(shown().is_none());
    }

    #[test]
    fn drives_bins_and_windows_own_folders_are_never_deleted_this_way() {
        let here = |p: &str| deletes_here(p, &mut Vec::new()).is_some();
        for never in ["C:\\", "C:", "a.txt", "\\\\nas\\x\\a", "C:\\$Recycle.Bin\\S-1\\$RABC", "C:\\a\\..\\b", "C:\\a\\.", "C:\\a\\", "C:\\a/b", "\\\\?\\C:\\a\\b"] {
            assert!(!here(never), "{never}");
        }
        assert!(here(&join(&std::env::temp_dir().to_string_lossy(), "a.txt")));
        let own = own_folders();
        let windows = std::env::var("SystemRoot").unwrap();
        for f in own.iter().chain([&windows, &parent(&crate::shell::known_folders()[0].path).unwrap()]) {
            assert!(!exists(f) || is_own_folder(f, &own), "{f}");
        }
        assert!(!is_own_folder(&std::env::temp_dir().to_string_lossy(), &own));
    }

    #[test]
    fn a_few_items_are_deleted_windows_way() {
        let s = Scratch::new("good-few");
        let top = filled(&s, 10);
        assert!(delete(&[top.clone()]).is_none());
        assert!(delete(&[]).is_none());
        assert_eq!(all(top.as_ref()).iter().filter(|(n, ..)| !n.ends_with('\\')).count(), 11);
    }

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
        let info = crate::fileops::recycle::parse_info(&bytes).expect("reads");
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
        let mut asked = Vec::new();
        assert!(drive_of("\\\\nas\\x\\a", &mut asked).is_none());
        assert!(drive_of("C:\\", &mut asked).is_none());
        assert!(drive_of("C:\\$Recycle.Bin\\S-1\\$RABC.txt", &mut asked).is_none());
        // Asked once for each drive, and the answer is kept.
        let mut known = vec![('C', Some("C:\\".to_string())), ('Q', None)];
        assert_eq!(drive_of("c:\\a\\b.txt", &mut known).as_deref(), Some("C:\\"));
        assert_eq!(known.len(), 2);
    }

    #[test]
    fn what_is_only_online_or_cant_be_counted_goes_windows_way() {
        let s = Scratch::new("bin-size");
        let top = filled(&s, 60);
        let later = Instant::now() + Duration::from_secs(60);
        let bytes: usize = all(top.as_ref()).iter().map(|(_, text, _)| text.len()).sum();
        assert_eq!(size_of(&top, later), Some(bytes as u64));
        assert_eq!(size_of(&join(&top, "nothing.txt"), later), Some(0));
        assert_eq!(size_of(&join(&top, "empty"), later), Some(0));
        assert_eq!(size_of(&join(&top, "not there"), later), None);
        // Not counted in time is not the same as small.
        assert_eq!(size_of(&top, Instant::now() - Duration::from_millis(1)), None);
        // A link is only a link, however much is behind it.
        junction(&s.at("link"), &top);
        assert_eq!(size_of(&s.at("link"), later), Some(0));
        std::fs::remove_dir(s.at("link")).unwrap();
        let online = join(&top, "3\\inner\\file 3 \u{1f600}.txt");
        let w = wide_path(&online);
        // SAFETY: a NUL-terminated path that outlives the call. (FILE_ATTRIBUTE_OFFLINE)
        unsafe { SetFileAttributesW(PCWSTR(w.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(0x1000)) }.unwrap();
        assert_eq!(size_of(&online, later), None);
        assert_eq!(size_of(&top, later), None, "a folder with such a file in it");
        assert!(size_of(&join(&top, "4"), later).is_some(), "another one can go");
    }
}
