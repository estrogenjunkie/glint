//! Disk space (Ctrl+Shift+U): what fills a drive.
//!
//! A look goes through every folder on the drive in the background (with several threads at once on a
//! solid-state drive) and keeps:
//! - the folders and files big enough to matter, as a tree (Big ring, Tree and map and All drives
//!   draw it), each with its kind and when it last changed; smaller ones are folded into their
//!   folder's total;
//! - how much each kind of file takes (videos, games, pictures, ...);
//! - the space no folder shows, as items at the top of the drive: the Recycle Bin, the hibernation
//!   and page files, and the rest (restore points and other files Glint isn't allowed to read).
//!
//! Each look is remembered in a small text file in the config folder, so the next look can say
//! which folders grew or shrank since then ("Changes").
//!
//! As everywhere else in Glint, every file counts (hidden or not), junctions and symbolic links are
//! never followed, and a folder that can't be read counts as empty. A file with several names (hard
//! links) counts once: under the name that comes first when the folders are gone through one by one,
//! whichever thread comes upon it first.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, ERROR_NO_MORE_FILES, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FileIdBothDirectoryInfo, FileIdBothDirectoryRestartInfo, GetCompressedFileSizeW, GetDiskFreeSpaceExW, GetFileInformationByHandleEx, GetVolumeInformationW,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_BOTH_DIR_INFO, FILE_LIST_DIRECTORY, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, WIN32_FIND_DATAW,
};
use windows::Win32::UI::Shell::{SHQueryRecycleBinW, SHQUERYRBINFO};

use crate::{fileops::fastbin, folder, search, shell};

const ATTR_DIRECTORY: u32 = 0x10;
const ATTR_SPARSE: u32 = 0x200;
const ATTR_COMPRESSED: u32 = 0x800;
const ATTR_OFFLINE: u32 = 0x1000;
const ATTR_RECALL_ON_OPEN: u32 = 0x40000;
const ATTR_RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
/// Folders and files smaller than this part of the drive's used space are folded into their parent (but
/// never less than `KEEP_AT_LEAST`), so a drive with a million folders keeps a few thousand.
const KEEP_PART: u64 = 10_000;
const KEEP_AT_LEAST: u64 = 32 * 1024 * 1024;
/// A look remembered for "Changes" is replaced only once it's this old, so looking twice in a
/// row still compares with yesterday's look, not the one from a minute ago.
const REMEMBER_FOR_SECS: u64 = 20 * 60 * 60;
/// "Changes" leaves out changes smaller than this.
const GREW_AT_LEAST: u64 = 100 * 1024 * 1024;
/// "Changes" shows this many folders at most.
const GREW_MAX: usize = 30;
/// The space no folder shows is left out when it's less than this.
const HIDDEN_AT_LEAST: u64 = 1024 * 1024;
/// Files smaller than this aren't checked for a second name (`Links`).
const LINKS_AT_LEAST: u64 = 1024 * 1024;
/// How much of a folder's listing a thread takes in at a time (`list_with_ids`), in bytes.
const LISTING: usize = 64 * 1024;
/// The first line of a remembered look.
const FILE_HEAD: &str = "glint disk space 1";

/// What an item in a look is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum What {
    #[default]
    Folder,
    File,
    /// The drive's Recycle Bin.
    Bin,
    /// Windows' own space no folder shows: restore points and files Glint can't read.
    System,
}

/// What the Recycle Bin and Windows' own space are called among a drive's items.
pub const BIN_NAME: &str = "Recycle Bin";
pub const SYSTEM_NAME: &str = "Restore points and system files";

/// One folder (or big file) in a look: its name, everything inside it, and the folders and files
/// inside it big enough to keep (biggest first).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Node {
    pub name: String,
    pub size: u64,
    pub what: What,
    /// The kind most of it is.
    pub kind: Kind,
    /// When it (or anything inside it) last changed: a FILETIME, 0 when unknown.
    pub date: u64,
    pub kids: Vec<Node>,
}

impl Node {
    /// What's in this folder outside what it kept: its small files and folders.
    pub fn rest(&self) -> u64 {
        self.size.saturating_sub(self.kids.iter().map(|k| k.size).sum())
    }

    /// The folders kept inside this one.
    fn folders(&self) -> impl Iterator<Item = &Node> {
        self.kids.iter().filter(|k| k.what == What::Folder)
    }

    /// The folder or file at `rel` inside this one ("Users\\me"; "" is this one), in any case.
    pub fn find(&self, rel: &str) -> Option<&Node> {
        let mut at = self;
        for part in rel.split('\\').filter(|p| !p.is_empty()) {
            at = at.kids.iter().find(|k| k.name.eq_ignore_ascii_case(part))?;
        }
        Some(at)
    }

    /// Every kept folder with its path inside this one, this one first (""). No files.
    fn walk(&self, prefix: &str, each: &mut dyn FnMut(&str, &Node)) {
        each(prefix, self);
        for k in self.folders() {
            let rel = if prefix.is_empty() { k.name.clone() } else { format!("{prefix}\\{}", k.name) };
            k.walk(&rel, each);
        }
    }
}

/// The kinds of files a look adds up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Kind {
    Videos,
    Games,
    Apps,
    Windows,
    Pictures,
    Music,
    Documents,
    Archives,
    #[default]
    Other,
}

impl Kind {
    pub const ALL: [Kind; 9] = [Kind::Videos, Kind::Games, Kind::Apps, Kind::Windows, Kind::Pictures, Kind::Music, Kind::Documents, Kind::Archives, Kind::Other];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Videos => "Videos",
            Kind::Games => "Games",
            Kind::Apps => "Apps",
            Kind::Windows => "Windows",
            Kind::Pictures => "Pictures",
            Kind::Music => "Music",
            Kind::Documents => "Documents",
            Kind::Archives => "Archives",
            Kind::Other => "Other",
        }
    }

    /// The kind with the most bytes in `kinds` (in `ALL`'s order).
    fn most(kinds: &[u64; 9]) -> Kind {
        Kind::ALL.iter().copied().fold(Kind::Other, |best, k| if kinds[k.index()] > kinds[best.index()] { k } else { best })
    }

    pub fn index(self) -> usize {
        Kind::ALL.iter().position(|&k| k == self).unwrap_or(Kind::ALL.len() - 1)
    }

    /// A file's kind by its extension (lower case, no dot), outside the Windows and game folders.
    pub fn of_extension(ext: &str) -> Kind {
        match ext {
            "mp4" | "mkv" | "mov" | "avi" | "wmv" | "webm" | "m4v" | "flv" | "mpg" | "mpeg" | "ts" | "m2ts" | "3gp" => Kind::Videos,
            "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp" | "heic" | "heif" | "tif" | "tiff" | "raw" | "cr2" | "nef" | "arw" | "dng" | "psd" | "svg" | "ico" | "avif" => Kind::Pictures,
            "mp3" | "flac" | "wav" | "m4a" | "aac" | "ogg" | "opus" | "wma" | "aiff" | "alac" | "mid" => Kind::Music,
            "exe" | "dll" | "msi" | "msix" | "appx" | "sys" | "pak" | "dat" | "bin" | "so" | "jar" | "pdb" | "lib" => Kind::Apps,
            "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "ods" | "odp" | "txt" | "rtf" | "md" | "csv" | "epub" => Kind::Documents,
            "zip" | "7z" | "rar" | "tar" | "gz" | "xz" | "bz2" | "zst" | "iso" | "img" | "vhd" | "vhdx" | "vmdk" | "wim" | "esd" | "cab" => Kind::Archives,
            _ => Kind::Other,
        }
    }
}

/// The folders the game shops keep their games in (lower case), wherever on the drive they are:
/// Steam's, Epic's, Xbox's, Riot's, GOG's, EA's, Ubisoft's and Battle.net's. A folder of games that someone made themselves isn't one: its files count by
/// their extensions.
pub const GAME_FOLDERS: [&str; 8] = ["steamapps", "epic games", "xboxgames", "riot games", "gog galaxy", "ea games", "ubisoft game launcher", "battle.net"];

/// Which part of the drive a folder is in: inside Windows' folder or a game library, everything
/// counts as that kind whatever its extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Zone {
    Any,
    Windows,
    Games,
}

impl Zone {
    /// The zone of folder `name` inside a folder of zone `self`, `depth` folders below the root.
    fn inside(self, name: &str, depth: usize) -> Zone {
        if self != Zone::Any {
            return self;
        }
        let n = name.to_lowercase();
        if depth == 1 && n == "windows" {
            return Zone::Windows;
        }
        if GAME_FOLDERS.contains(&n.as_str()) {
            return Zone::Games;
        }
        Zone::Any
    }
}

/// Space on the drive no folder shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Hidden {
    recycle_bin: u64,
    /// hiberfil.sys.
    hibernation: u64,
    /// pagefile.sys and swapfile.sys.
    page_file: u64,
    /// The rest: restore points and system files Glint can't read.
    other: u64,
}

/// One look at a drive.
#[derive(Clone, Debug, Default)]
pub struct Look {
    /// "C:\\".
    pub root: String,
    pub tree: Node,
    /// Bytes per kind, in `Kind::ALL`'s order.
    pub kinds: [u64; 9],
    pub total: u64,
    pub free: u64,
    /// When it was made (seconds since 1970).
    pub at: u64,
    /// The volume's serial number (0: unknown), so another USB stick that gets the same letter
    /// isn't compared with this one.
    pub serial: u32,
    /// What was deleted from it in Glint since: the folder it was in, the item, and whether it went
    /// to the Recycle Bin (so Ctrl+Z can put it back here too).
    taken: Vec<(String, Node, bool)>,
}

/// A type of file with less than this on a drive isn't listed.
pub const SHOWN: u64 = 1024 * 1024;

impl Look {
    /// The item at the real path `path` was deleted in Glint: it goes from this look, its size to
    /// the Recycle Bin (`binned`) or to the free space. False when this look has no such item.
    pub fn take_out(&mut self, path: &str, binned: bool) -> bool {
        let Some(rel) = self.rel_of(path) else { return false };
        let (dir, name) = rel.rsplit_once('\\').unwrap_or(("", &rel));
        let (dir, name) = (dir.to_string(), name.to_string());
        let mut gone = None;
        change_at(&mut self.tree, &dir, &mut |folder| {
            if let Some(i) = folder.kids.iter().position(|k| matches!(k.what, What::Folder | What::File) && k.name.eq_ignore_ascii_case(&name)) {
                gone = Some(folder.kids.remove(i));
            }
            gone.as_ref().map_or(0, |n| -(n.size as i64))
        });
        let Some(node) = gone else { return false };
        self.shift(&node, true, binned);
        self.taken.push((dir, node, binned));
        true
    }

    /// The item at `path` came back (Ctrl+Z after a delete): into this look again.
    pub fn put_back(&mut self, path: &str) -> bool {
        let Some(rel) = self.rel_of(path) else { return false };
        let same = |(dir, n, _): &(String, Node, bool)| if dir.is_empty() { n.name.eq_ignore_ascii_case(&rel) } else { format!("{dir}\\{}", n.name).eq_ignore_ascii_case(&rel) };
        let Some(i) = self.taken.iter().rposition(same) else { return false };
        if self.tree.find(&self.taken[i].0).is_none() {
            return false; // the folder it was in went too
        }
        let (dir, node, binned) = self.taken.remove(i);
        let back = node.clone();
        change_at(&mut self.tree, &dir, &mut |folder| {
            folder.kids.push(back.clone());
            by_size(&mut folder.kids);
            back.size as i64
        });
        self.shift(&node, false, binned);
        true
    }

    /// `path`'s place inside this look's drive.
    fn rel_of(&self, path: &str) -> Option<String> {
        let start = path.get(..self.root.len())?;
        (start.eq_ignore_ascii_case(&self.root) && path.len() > start.len()).then(|| path[start.len()..].trim_end_matches('\\').to_string())
    }

    /// Counts `node` as gone from the drive's folders (`out`), or as back in them.
    fn shift(&mut self, node: &Node, out: bool, binned: bool) {
        let sign = if out { 1 } else { -1 };
        let k = node.kind.index();
        self.kinds[k] = add(self.kinds[k], -sign * node.size as i64);
        if !binned {
            self.free = add(self.free, sign * node.size as i64).min(self.total);
            return;
        }
        let other = Kind::Other.index();
        self.kinds[other] = add(self.kinds[other], sign * node.size as i64);
        self.tree.size = add(self.tree.size, sign * node.size as i64);
        match self.tree.kids.iter_mut().find(|n| n.what == What::Bin) {
            Some(bin) => bin.size = add(bin.size, sign * node.size as i64),
            None if out => self.tree.kids.push(Node { name: BIN_NAME.into(), size: node.size, what: What::Bin, ..Node::default() }),
            None => {}
        }
        self.tree.kids.retain(|n| n.what != What::Bin || n.size > 0);
        by_size(&mut self.tree.kids);
    }

    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.free)
    }

    /// The kinds with something in them, biggest first.
    pub fn kinds_by_size(&self) -> Vec<(Kind, u64)> {
        let mut v: Vec<(Kind, u64)> = Kind::ALL.iter().map(|&k| (k, self.kinds[k.index()])).filter(|&(_, b)| b >= SHOWN).collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        v
    }
}

/// `n` with `by` more (or less, never under 0).
fn add(n: u64, by: i64) -> u64 {
    n.saturating_add_signed(by)
}

/// Runs `change` on the folder at `rel` inside `node`; what it says it added (or took) counts in
/// every folder on the way, which keep their items biggest first.
fn change_at(node: &mut Node, rel: &str, change: &mut dyn FnMut(&mut Node) -> i64) -> i64 {
    let by = match rel.split_once('\\').unwrap_or((rel, "")) {
        ("", _) => change(node),
        (first, rest) => match node.kids.iter_mut().find(|k| k.name.eq_ignore_ascii_case(first)) {
            Some(kid) => {
                let by = change_at(kid, rest, change);
                by_size(&mut node.kids);
                by
            }
            None => 0,
        },
    };
    node.size = add(node.size, by);
    by
}

/// Seconds since 1970.
pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// For tests: a drive root that is slow to answer, and how slow (like an offline network drive).
#[cfg(test)]
pub static SLOW_ROOT: std::sync::Mutex<Option<(String, std::time::Duration)>> = std::sync::Mutex::new(None);

/// A drive's total and free bytes (0, 0 when it isn't ready). Touches the disk, which can take
/// tens of seconds on an offline network drive: never call it on the window thread.
fn space(root: &str) -> (u64, u64) {
    #[cfg(test)]
    {
        let slow = SLOW_ROOT.lock().unwrap().clone();
        if let Some((r, wait)) = slow {
            if root.eq_ignore_ascii_case(&r) {
                std::thread::sleep(wait);
                return (0, 0);
            }
        }
    }
    let w = folder::wide_path(root);
    let (mut free, mut total) = (0u64, 0u64);
    // SAFETY: `w` is NUL-terminated and outlives the call; valid out-pointers.
    let _ = unsafe { GetDiskFreeSpaceExW(PCWSTR(w.as_ptr()), Some(&mut free), Some(&mut total), None) };
    (total, free)
}

/// For tests: a drive root where another volume shows up each time its serial is asked (a USB
/// stick swapped while it is scanned).
#[cfg(test)]
static SWAPPED_ROOT: std::sync::Mutex<Option<(String, u32)>> = std::sync::Mutex::new(None);

/// The serial number of the volume at `root` (0 when it can't be read). Touches the disk.
fn serial_of(root: &str) -> u32 {
    #[cfg(test)]
    {
        let mut swapped = SWAPPED_ROOT.lock().unwrap();
        if let Some((_, n)) = swapped.as_mut().filter(|(r, _)| root.eq_ignore_ascii_case(r)) {
            *n += 1;
            return *n;
        }
    }
    let w = folder::wide(root);
    let mut serial = 0u32;
    // SAFETY: `w` is NUL-terminated and outlives the call; a valid out-pointer, no buffers.
    let _ = unsafe { GetVolumeInformationW(PCWSTR(w.as_ptr()), None, Some(&mut serial), None, None, None) };
    serial
}

/// The bytes in the Recycle Bin of the drive at `root`.
fn bin_bytes(root: &str) -> u64 {
    let w: Vec<u16> = root.encode_utf16().chain([0]).collect();
    let mut info = SHQUERYRBINFO { cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
    // SAFETY: a NUL-terminated root path and a struct with its size set, both alive for the call.
    unsafe { SHQueryRecycleBinW(PCWSTR(w.as_ptr()), &mut info) }.ok().map(|_| info.i64Size.max(0) as u64).unwrap_or(0)
}

/// The bytes a file takes on the disk, from its attributes and size as listed: none for a file
/// that is only in the cloud (OneDrive "Free up space") or offline, what it's packed into for a
/// compressed or sparse file (`packed`, asked only then: it touches the disk), else its size.
fn on_disk(attributes: u32, size: u64, packed: impl FnOnce() -> Option<u64>) -> u64 {
    if attributes & (ATTR_OFFLINE | ATTR_RECALL_ON_OPEN | ATTR_RECALL_ON_DATA_ACCESS) != 0 {
        return 0;
    }
    if attributes & (ATTR_SPARSE | ATTR_COMPRESSED) != 0 {
        return packed().map_or(size, |p| p.min(size));
    }
    size
}

/// The bytes a compressed or sparse file really takes (None when it can't be asked).
fn packed_size(path: &str) -> Option<u64> {
    let w = folder::wide_path(path);
    let mut high = 0u32;
    // SAFETY: `w` is NUL-terminated and outlives the call; a valid out-pointer.
    let low = unsafe { GetCompressedFileSizeW(PCWSTR(w.as_ptr()), Some(&mut high)) };
    // (INVALID_FILE_SIZE with an error set; a real size of exactly that is rare enough to miss.)
    (low != u32::MAX).then(|| ((high as u64) << 32) | low as u64)
}

/// Finds files that have more than one name on the drive (hard links), so their space counts once.
/// Two names of one file say the same size and date: only then does it matter which file each is,
/// and only files whose folder's listing didn't say so are opened to ask.
#[derive(Default)]
struct Links {
    /// The first file seen of each size and date; None once its id is in `ids`.
    seen: HashMap<(u64, u64), Option<First>>,
    ids: std::collections::HashSet<u128>,
}

/// Which file it is: by its id, or, where the listing gave none, its path (to ask if need be).
enum First {
    Id(u64),
    Path(Box<str>),
}

impl Links {
    /// Whether the file at `path` was counted before, under another name. `id`: which file it is,
    /// 0 when the listing didn't say.
    fn counted(&mut self, size: u64, date: u64, id: u64, path: impl FnOnce() -> String) -> bool {
        use std::collections::hash_map::Entry;
        match self.seen.entry((size, date)) {
            Entry::Vacant(e) => {
                e.insert(Some(if id != 0 { First::Id(id) } else { First::Path(path().into()) }));
                false
            }
            Entry::Occupied(mut e) => {
                let first = match e.get_mut().take() {
                    Some(First::Id(id)) => Some(u128::from(id)),
                    Some(First::Path(p)) => id_of(&p),
                    None => None,
                };
                self.ids.extend(first);
                let id = if id != 0 { Some(u128::from(id)) } else { id_of(&path()) };
                id.is_some_and(|id| !self.ids.insert(id))
            }
        }
    }
}

/// Which file `path` is, asked without opening it for reading.
/// (Its drive isn't said: a look stays on one.)
fn id_of(path: &str) -> Option<u128> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
    let w = folder::wide_path(path);
    let path = std::ffi::OsString::from_wide(w.strip_suffix(&[0]).unwrap_or(&w));
    let f = std::fs::OpenOptions::new().access_mode(0).share_mode(7).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0).open(path).ok()?;
    crate::search::dupes::file_id(&f).map(|(_, id)| id)
}

/// One item of a folder, as its listing gives it.
struct Item<'a> {
    attributes: u32,
    size: u64,
    /// When it last changed: a FILETIME.
    date: u64,
    /// A junction, symbolic link or mount point (search.rs `is_link`).
    link: bool,
    name: &'a [u16],
    /// Which file on the drive it is (0: not known).
    id: u64,
}

/// Lists one folder, calling `each` for every item. With a `buffer`, in a way that says which file
/// each item is; otherwise, or where that doesn't work, as search.rs `list` does. False when
/// cancelled. A folder that can't be read is simply skipped.
fn list(dir: &str, buffer: Option<&mut Vec<u64>>, cancel: &AtomicBool, each: &mut dyn FnMut(&Item)) -> bool {
    if let Some(done) = buffer.and_then(|b| list_with_ids(dir, b, cancel, each)) {
        return done;
    }
    search::list(dir, cancel, &mut |data: &WIN32_FIND_DATAW| {
        let len = data.cFileName.iter().position(|&c| c == 0).unwrap_or(data.cFileName.len());
        each(&Item {
            attributes: data.dwFileAttributes,
            size: ((data.nFileSizeHigh as u64) << 32) | data.nFileSizeLow as u64,
            date: ((data.ftLastWriteTime.dwHighDateTime as u64) << 32) | data.ftLastWriteTime.dwLowDateTime as u64,
            link: search::is_link(data),
            name: &data.cFileName[..len],
            id: 0,
        });
        true
    })
}

/// `list` for a folder on an NTFS drive, by the same question Windows' own FindNextFile asks the drive,
/// with each file's id in the answer. None when the folder can't be listed this way (nothing was
/// given to `each` then).
fn list_with_ids(dir: &str, buffer: &mut Vec<u64>, cancel: &AtomicBool, each: &mut dyn FnMut(&Item)) -> Option<bool> {
    const NAME_AT: usize = std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
    struct Close(HANDLE);
    impl Drop for Close {
        fn drop(&mut self) {
            // SAFETY: the handle opened below, closed once.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
    if dir.as_bytes().get(1..3) != Some(b":\\") || dir.contains('/') {
        return None;
    }
    // (With "\\?\" every name is taken as it is: long ones, "aux", "notes.".)
    let bare = if dir.len() > 3 { dir.trim_end_matches('\\') } else { dir };
    let w = folder::wide(&format!("\\\\?\\{bare}"));
    // SAFETY: `w` is NUL-terminated and outlives the call; the handle is closed by `Close`.
    let handle = unsafe {
        CreateFileW(PCWSTR(w.as_ptr()), FILE_LIST_DIRECTORY.0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, None, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, None)
    };
    let handle = Close(handle.ok()?);
    buffer.resize(LISTING / 8, 0);
    let mut ask = FileIdBothDirectoryRestartInfo;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Some(false);
        }
        // SAFETY: a live folder handle, and a buffer of the size given (of u64s, as the answer has
        // to start at a multiple of 8).
        if let Err(e) = unsafe { GetFileInformationByHandleEx(handle.0, ask, buffer.as_mut_ptr().cast(), LISTING as u32) } {
            // (The first question answered with an error: not a way to list this folder.)
            let first = ask == FileIdBothDirectoryRestartInfo && e.code() != ERROR_NO_MORE_FILES.to_hresult();
            return (!first).then_some(true);
        }
        ask = FileIdBothDirectoryInfo;
        let start: *const u8 = buffer.as_ptr().cast();
        let mut at = 0;
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Some(false);
            }
            if at + std::mem::size_of::<FILE_ID_BOTH_DIR_INFO>() > LISTING {
                break; // (Windows never answers so)
            }
            // SAFETY: the whole item, without its name, is inside the buffer (looked at just above),
            // and any bytes make a valid one, as it only holds numbers.
            let item: FILE_ID_BOTH_DIR_INFO = unsafe { std::ptr::read_unaligned(start.add(at).cast()) };
            let bytes = (item.FileNameLength as usize).min(LISTING - at - NAME_AT);
            // SAFETY: the name follows the item's numbers, inside the buffer (`bytes` sees to that),
            // which nothing writes to while the slice is in use. Items start at multiples of 8, so
            // the name is aligned.
            let name = unsafe { std::slice::from_raw_parts(start.add(at + NAME_AT).cast::<u16>(), bytes / 2) };
            let attributes = item.FileAttributes;
            each(&Item {
                attributes,
                size: item.EndOfFile as u64,
                date: item.LastWriteTime as u64,
                // (For a reparse point this field has its tag, where FindNextFile takes it from too.)
                link: search::is_link(&WIN32_FIND_DATAW { dwFileAttributes: attributes, dwReserved0: item.EaSize, ..Default::default() }),
                name,
                id: item.FileId as u64,
            });
            if item.NextEntryOffset == 0 {
                break;
            }
            at += item.NextEntryOffset as usize;
        }
    }
}

/// A file big enough that it is looked into whether it was counted already under another name
/// (`Links`): only once every folder has been listed, as the threads come upon the names in any order.
struct Big {
    name: Box<str>,
    /// What it takes on the disk.
    bytes: u64,
    /// Its size as listed.
    size: u64,
    date: u64,
    id: u64,
    kind: Kind,
}

/// What a folder that has been gone through holds, but for the `Big` files in it.
#[derive(Default)]
struct Part {
    name: Box<str>,
    /// Its place among the folders in the one it is in, as they were listed.
    place: usize,
    size: u64,
    date: u64,
    /// Bytes per kind, in `Kind::ALL`'s order.
    kinds: [u64; 9],
    big: Vec<Big>,
    /// The folders in it that may be big enough to keep, or have `Big` files in them. (Not counted
    /// in the numbers above; all the other ones are.)
    kids: Vec<Part>,
}

/// A folder being gone through.
struct Open {
    parent: Option<Arc<Open>>,
    path: String,
    zone: Zone,
    depth: usize,
    /// How many of its folders aren't done yet.
    left: AtomicUsize,
    part: Mutex<Part>,
}

/// A folder still to go through.
struct Next {
    parent: Option<Arc<Open>>,
    name: Box<str>,
    place: usize,
}

#[derive(Default)]
struct Waiting {
    /// The last one goes first, so only the folders beside the ones on the way down wait.
    folders: Vec<Next>,
    /// Threads going through a folder: while any is, more may come.
    busy: usize,
}

/// One drive's scan, as its threads share it.
struct Scan<'a> {
    root: &'a str,
    /// The size from which folders and files are kept by name.
    keep: u64,
    /// List the folders with the files' ids (`list_with_ids`).
    ids: bool,
    cancel: &'a AtomicBool,
    counted: &'a AtomicU64,
    waiting: Mutex<Waiting>,
    /// Rung when there are more folders, and when all is done.
    ring: Condvar,
    hidden: Mutex<Hidden>,
    /// The drive itself, once everything in it is done.
    whole: Mutex<Option<Part>>,
}

/// Goes through everything below `root` with `threads` threads (this one among them, which calls
/// `tick` now and then): the tree with what is at least `keep` bytes (`LINKS_AT_LEAST` or more, as
/// smaller files aren't looked at one by one at the end), the bytes per kind, and the
/// files at the top that no folder shows. The same whatever the number of threads. None when
/// cancelled; no thread has anything on the drive open any more when it returns.
#[allow(clippy::too_many_arguments)]
fn scan(root: &str, keep: u64, threads: usize, ids: bool, cancel: &AtomicBool, counted: &AtomicU64, tick: &mut dyn FnMut()) -> Option<(Node, [u64; 9], Hidden)> {
    let first = Next { parent: None, name: root.trim_end_matches('\\').into(), place: 0 };
    let scan = Scan {
        root,
        keep,
        ids,
        cancel,
        counted,
        waiting: Mutex::new(Waiting { folders: vec![first], busy: 0 }),
        ring: Condvar::new(),
        hidden: Mutex::default(),
        whole: Mutex::default(),
    };
    std::thread::scope(|s| {
        for _ in 1..threads {
            // (One that can't be had: the others do its part.)
            let _ = std::thread::Builder::new().name("disk space".into()).spawn_scoped(s, || {
                shell::quiet_thread();
                scan.work(&mut || {});
            });
        }
        scan.work(tick);
    });
    let whole = scan.whole.into_inner().unwrap_or_else(|e| e.into_inner());
    let (tree, kinds) = settle(whole?, root, keep, cancel, tick)?;
    Some((tree, kinds, scan.hidden.into_inner().unwrap_or_else(|e| e.into_inner())))
}

impl Scan<'_> {
    /// One thread's part: goes through folders until there are none left, or it is cancelled.
    fn work(&self, tick: &mut dyn FnMut()) {
        let mut buffer = self.ids.then(Vec::new);
        while let Some(next) = self.take(tick) {
            let Some(more) = self.go_through(next, buffer.as_mut()) else { return };
            tick();
            let mut w = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
            w.busy -= 1;
            let ring = more.len() > 1 || (w.busy == 0 && w.folders.is_empty() && more.is_empty());
            w.folders.extend(more);
            drop(w);
            // (One more folder is for this thread itself.)
            if ring {
                self.ring.notify_all();
            }
        }
    }

    /// The next folder to go through, waiting for one while other threads may still find some. None
    /// when everything is done, or it was cancelled.
    fn take(&self, tick: &mut dyn FnMut()) -> Option<Next> {
        let mut w = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if self.cancel.load(Ordering::SeqCst) {
                return None;
            }
            if let Some(next) = w.folders.pop() {
                w.busy += 1;
                return Some(next);
            }
            if w.busy == 0 {
                return None;
            }
            // (The time limit is so that a thread with nothing to do notices cancelling, and still
            // says how far it got.)
            drop(self.ring.wait_timeout(w, Duration::from_millis(30)));
            tick();
            w = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Lists one folder and adds up its files. Gives the folders in it, to go through next; None
    /// when cancelled.
    fn go_through(&self, next: Next, buffer: Option<&mut Vec<u64>>) -> Option<Vec<Next>> {
        let (path, zone, depth) = match &next.parent {
            Some(p) => (folder::join(&p.path, &next.name), p.zone.inside(&next.name, p.depth + 1), p.depth + 1),
            None => (self.root.to_string(), Zone::Any, 0),
        };
        let mut part = Part { name: next.name, place: next.place, ..Part::default() };
        let mut folders: Vec<Box<str>> = Vec::new();
        let listed = list(&path, buffer, self.cancel, &mut |item: &Item| {
            let name = String::from_utf16_lossy(item.name);
            if item.attributes & ATTR_DIRECTORY != 0 {
                // The Recycle Bin is counted as a whole (other people's parts can't be read).
                if !item.link && name != "." && name != ".." && !(depth == 0 && name.eq_ignore_ascii_case("$Recycle.Bin")) {
                    folders.push(name.into());
                }
                return;
            }
            let bytes = on_disk(item.attributes, item.size, || packed_size(&folder::join(&path, &name)));
            if depth == 0 {
                let lower = name.to_lowercase();
                if lower == "hiberfil.sys" {
                    self.hidden.lock().unwrap_or_else(|e| e.into_inner()).hibernation += bytes;
                    return;
                }
                if lower == "pagefile.sys" || lower == "swapfile.sys" {
                    self.hidden.lock().unwrap_or_else(|e| e.into_inner()).page_file += bytes;
                    return;
                }
            }
            let kind = match zone {
                Zone::Windows => Kind::Windows,
                Zone::Games => Kind::Games,
                Zone::Any => Kind::of_extension(&folder::extension(&name)),
            };
            self.counted.fetch_add(bytes, Ordering::Relaxed);
            if bytes >= LINKS_AT_LEAST {
                part.big.push(Big { name: name.into(), bytes, size: item.size, date: item.date, id: item.id, kind });
                return;
            }
            part.kinds[kind.index()] += bytes;
            part.size += bytes;
            part.date = part.date.max(item.date);
        });
        if !listed {
            return None;
        }
        part.big.shrink_to_fit();
        let open = Arc::new(Open { parent: next.parent, path, zone, depth, left: AtomicUsize::new(folders.len()), part: Mutex::new(part) });
        if folders.is_empty() {
            self.done(open);
            return Some(Vec::new());
        }
        Some(folders.into_iter().enumerate().map(|(place, name)| Next { parent: Some(open.clone()), name, place }).collect())
    }

    /// Everything in `open` is gone through: it goes into the folder it is in, which may be done with
    /// that too, and so on.
    fn done(&self, mut open: Arc<Open>) {
        loop {
            let part = std::mem::take(&mut *open.part.lock().unwrap_or_else(|e| e.into_inner()));
            let Some(parent) = open.parent.clone() else {
                *self.whole.lock().unwrap_or_else(|e| e.into_inner()) = Some(part);
                return;
            };
            {
                let mut p = parent.part.lock().unwrap_or_else(|e| e.into_inner());
                if part.size >= self.keep || !part.big.is_empty() || !part.kids.is_empty() {
                    p.kids.push(part);
                } else {
                    p.size += part.size;
                    p.date = p.date.max(part.date);
                    for (sum, k) in p.kinds.iter_mut().zip(part.kinds) {
                        *sum += k;
                    }
                }
            }
            if parent.left.fetch_sub(1, Ordering::SeqCst) > 1 {
                return;
            }
            open = parent;
        }
    }
}

/// A folder of the finished scan on the way down, while the big files in it are added.
struct Frame {
    path: String,
    node: Node,
    kinds: [u64; 9],
    /// Its folders still to go through.
    kids: Vec<Part>,
}

/// Adds the `Big` files to the folders they are in, each file once, and makes the tree of what is at
/// least `keep` bytes. The folders are gone through one after another, in the order they would be by a
/// single thread that lists and adds up at the same time: which name of a file counts doesn't
/// depend on the threads. None when cancelled.
fn settle(whole: Part, root: &str, keep: u64, cancel: &AtomicBool, tick: &mut dyn FnMut()) -> Option<(Node, [u64; 9])> {
    let mut links = Links::default();
    let mut enter = |part: Part, path: String| {
        let mut node = Node { name: part.name.into(), size: part.size, date: part.date, ..Node::default() };
        let (mut kinds, mut kids) = (part.kinds, part.kids);
        for b in part.big {
            if cancel.load(Ordering::SeqCst) {
                break;
            }
            if links.counted(b.size, b.date, b.id, || folder::join(&path, &b.name)) {
                continue;
            }
            kinds[b.kind.index()] += b.bytes;
            node.size += b.bytes;
            node.date = node.date.max(b.date);
            if b.bytes >= keep {
                node.kids.push(Node { name: b.name.into(), size: b.bytes, what: What::File, kind: b.kind, date: b.date, kids: Vec::new() });
            }
        }
        // (Taken from the end: the last one listed goes first.)
        kids.sort_unstable_by_key(|k| k.place);
        Frame { path, node, kinds, kids }
    };
    let mut stack = vec![enter(whole, root.to_string())];
    loop {
        if cancel.load(Ordering::SeqCst) {
            return None;
        }
        let top = stack.last_mut()?;
        if let Some(part) = top.kids.pop() {
            let path = folder::join(&top.path, &part.name);
            stack.push(enter(part, path));
            tick();
            continue;
        }
        // All its folders are added up: it is done.
        let mut done = stack.pop()?;
        done.node.kind = Kind::most(&done.kinds);
        by_size(&mut done.node.kids);
        done.node.kids.shrink_to_fit();
        let Some(parent) = stack.last_mut() else { return Some((done.node, done.kinds)) };
        parent.node.size += done.node.size;
        parent.node.date = parent.node.date.max(done.node.date);
        for (sum, k) in parent.kinds.iter_mut().zip(done.kinds) {
            *sum += k;
        }
        if done.node.size >= keep {
            parent.node.kids.push(done.node);
        }
    }
}

/// Looks at the whole drive `root` ("C:\\"). `counted` goes up as files are added up (for "312 GB
/// counted so far"), and `used_out` is set to the drive's used space as soon as it is known (what
/// "counted" goes up to). None when cancelled.
pub fn look(root: &str, cancel: &AtomicBool, counted: &AtomicU64, used_out: &AtomicU64, tick: &mut dyn FnMut()) -> Option<Look> {
    let root = if root.ends_with('\\') { root.to_string() } else { format!("{root}\\") };
    let (total, free) = space(&root);
    if total == 0 {
        return None; // not there (just ejected) or not ready: nothing to look at or remember
    }
    let used = total.saturating_sub(free);
    used_out.store(used, Ordering::Relaxed);
    // Asked before the scan: a stick pulled out (or swapped for another) meanwhile would otherwise
    // have its part look kept under the volume found there at the end, or under the letter only.
    let serial = serial_of(&root);
    tick();
    let keep = (used / KEEP_PART).max(KEEP_AT_LEAST);
    let recycle_bin = bin_bytes(&root);
    let (threads, ids) = (search::threads_for(&root, 1), fastbin::ntfs_drive_of(&root).is_some());
    let (mut tree, mut kinds, mut hidden) = scan(&root, keep, threads, ids, cancel, counted, tick)?;
    hidden.recycle_bin = recycle_bin;
    hidden.other = used.saturating_sub(tree.size + hidden.recycle_bin + hidden.hibernation + hidden.page_file);
    if serial_of(&root) != serial {
        return None; // not one volume's look: the drive went (or changed) while it was scanned
    }
    show_hidden(&mut tree, &mut kinds, &hidden);
    Some(Look { root, tree, kinds, total, free, at: now(), serial, taken: Vec::new() })
}

/// Biggest first.
fn by_size(kids: &mut [Node]) {
    kids.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.name.cmp(&b.name)));
}

/// Puts the space no folder shows among the drive's own items (each one that is big enough to
/// see), so everything on the drive adds up to what's used.
fn show_hidden(tree: &mut Node, kinds: &mut [u64; 9], hidden: &Hidden) {
    let items = [
        (BIN_NAME, hidden.recycle_bin, What::Bin, Kind::Other),
        ("hiberfil.sys", hidden.hibernation, What::File, Kind::Windows),
        ("pagefile.sys", hidden.page_file, What::File, Kind::Windows),
        (SYSTEM_NAME, hidden.other, What::System, Kind::Windows),
    ];
    for (name, size, what, kind) in items {
        if size >= HIDDEN_AT_LEAST {
            tree.size += size;
            kinds[kind.index()] += size;
            tree.kids.push(Node { name: name.into(), size, what, kind, date: 0, kids: Vec::new() });
        }
    }
    by_size(&mut tree.kids);
}

// ---------------------------------------------------------------- remembering looks

/// Where the looks at drive `root` are remembered: the newer one and the one before it. Named by
/// the letter and the volume's serial number, so each USB stick that gets that letter has its own;
/// `serial` 0 (unknown, or looks remembered by older Glints) by the letter only.
fn files_for(root: &str, serial: u32) -> (PathBuf, PathBuf) {
    let letter: String = root.chars().take_while(|c| c.is_ascii_alphanumeric()).collect::<String>().to_uppercase();
    let letter = if letter.is_empty() { "drive".to_string() } else { letter };
    let name = if serial == 0 { letter } else { format!("{letter} {serial:08X}") };
    let dir = crate::settings::folders().config.join("disk space");
    (dir.join(format!("{name}.txt")), dir.join(format!("{name} before.txt")))
}

/// A remembered look: when, the used space then, and each kept folder's size by its path inside
/// the drive (lower case; "" is the whole drive).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Remembered {
    pub at: u64,
    pub used: u64,
    pub sizes: HashMap<String, u64>,
}

/// A look as the text it's remembered as.
pub fn to_text(look: &Look) -> String {
    let mut out = format!("{FILE_HEAD}\nat {}\nused {}\n", look.at, look.used());
    look.tree.walk("", &mut |rel, node| {
        out.push_str(&format!("{}\t{}\n", node.size, rel));
    });
    out
}

/// A remembered look from its text; None for anything else.
pub fn from_text(text: &str) -> Option<Remembered> {
    let mut lines = text.lines();
    if lines.next()? != FILE_HEAD {
        return None;
    }
    let at = lines.next()?.strip_prefix("at ")?.trim().parse().ok()?;
    let used = lines.next()?.strip_prefix("used ")?.trim().parse().ok()?;
    let mut sizes = HashMap::new();
    for line in lines {
        let Some((size, rel)) = line.split_once('\t') else { continue };
        let Ok(size) = size.parse::<u64>() else { continue };
        sizes.insert(rel.to_lowercase(), size);
    }
    Some(Remembered { at, used, sizes })
}

/// The remembered look to compare a new one with: the newest that is old enough
/// (`REMEMBER_FOR_SECS`), or else the oldest there is. Touches the disk.
pub fn remembered(root: &str, serial: u32, now: u64) -> Option<Remembered> {
    take_letter_files(root, serial);
    let (newer, before) = files_for(root, serial);
    let read = |p: &PathBuf| std::fs::read_to_string(p).ok().and_then(|t| from_text(&t));
    pick_remembered(read(&newer), read(&before), now)
}

fn pick_remembered(newer: Option<Remembered>, before: Option<Remembered>, now: u64) -> Option<Remembered> {
    match (newer, before) {
        (Some(n), _) if now.saturating_sub(n.at) >= REMEMBER_FOR_SECS => Some(n),
        (Some(n), None) => Some(n),
        (Some(_), Some(b)) => Some(b),
        (None, b) => b,
    }
}

/// Remembers `look`. The newer file moves to "before" only when it is old enough, so the one to
/// compare with stays at least a day old. Touches the disk. Errors are ignored: the next look just
/// can't say what grew.
pub fn remember(look: &Look) {
    take_letter_files(&look.root, look.serial);
    let (newer, before) = files_for(&look.root, look.serial);
    if let Some(dir) = newer.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let old_enough = std::fs::read_to_string(&newer).ok().and_then(|t| from_text(&t)).is_some_and(|r| look.at.saturating_sub(r.at) >= REMEMBER_FOR_SECS);
    if old_enough {
        let _ = std::fs::rename(&newer, &before);
    }
    let tmp = newer.with_extension("tmp");
    if std::fs::write(&tmp, to_text(look)).is_ok() {
        let _ = std::fs::rename(&tmp, &newer);
    }
}

/// Looks remembered by the letter only (by older Glints) go to the first volume looked at with
/// that letter since, as they were taken to be before. Touches the disk.
fn take_letter_files(root: &str, serial: u32) {
    if serial == 0 {
        return;
    }
    let (old_newer, old_before) = files_for(root, 0);
    let (newer, before) = files_for(root, serial);
    if old_newer.exists() && !newer.exists() {
        let _ = std::fs::rename(&old_newer, &newer);
        let _ = std::fs::rename(&old_before, &before);
    }
}

/// A folder that grew (`change` > 0) or shrank since the remembered look.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// Its path inside the drive ("Users\\me\\Videos").
    pub rel: String,
    pub change: i64,
}

/// The folders that grew or shrank most since `then`, biggest change first. A folder is named
/// only when the change isn't mostly one of its folders' (then that folder is named instead), so
/// "Users", "Users\\me" and "Users\\me\\Videos" don't all show the same 160 GB.
pub fn grew(look: &Look, then: &Remembered) -> Vec<Change> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    fn visit(node: &Node, rel: &str, then: &Remembered, seen: &mut std::collections::HashSet<String>, out: &mut Vec<Change>) {
        let key = rel.to_lowercase();
        seen.insert(key.clone());
        let change = node.size as i64 - then.sizes.get(&key).copied().unwrap_or(0) as i64;
        let kid_rel = |k: &Node| if rel.is_empty() { k.name.clone() } else { format!("{rel}\\{}", k.name) };
        // Does one folder inside carry most of this change?
        let carried = node.folders().any(|k| {
            let kc = k.size as i64 - then.sizes.get(&kid_rel(k).to_lowercase()).copied().unwrap_or(0) as i64;
            kc.signum() == change.signum() && kc.unsigned_abs() * 10 >= change.unsigned_abs() * 7
        });
        if !rel.is_empty() && change.unsigned_abs() >= GREW_AT_LEAST && !carried {
            out.push(Change { rel: rel.to_string(), change });
        }
        for k in node.folders() {
            visit(k, &kid_rel(k), then, seen, out);
        }
    }
    visit(&look.tree, "", then, &mut seen, &mut out);
    // Folders that were big then and aren't kept now: gone or shrunk (only the top one of each).
    let mut gone: Vec<(&String, &u64)> = then.sizes.iter().filter(|(k, &v)| !k.is_empty() && !seen.contains(*k) && v >= GREW_AT_LEAST).collect();
    gone.sort_by(|a, b| a.0.cmp(b.0));
    let mut tops: Vec<&String> = Vec::new();
    for (k, &v) in gone {
        if tops.iter().any(|t| k.starts_with(&format!("{t}\\"))) {
            continue;
        }
        tops.push(k);
        // Its real name isn't known any more (only the lower case): the path as remembered.
        out.push(Change { rel: k.clone(), change: -(v as i64) });
    }
    out.sort_by(|a, b| b.change.unsigned_abs().cmp(&a.change.unsigned_abs()).then_with(|| a.rel.cmp(&b.rel)));
    out.truncate(GREW_MAX);
    out
}

/// The start of Disk space's path in a tab: "::DiskSpace (C:)". It has no backslash, so Up goes to
/// This PC, and it can't be mistaken for a real folder.
const LOCATION_START: &str = "::DiskSpace (";

/// Disk space's path in a tab for `drive` ("C:\\" or "c:").
pub fn location(drive: &str) -> String {
    let letter = drive.chars().next().unwrap_or('C').to_ascii_uppercase();
    format!("{LOCATION_START}{letter}:)")
}

/// Whether a tab's path is Disk space.
pub fn is_disk(path: &str) -> bool {
    path.len() > LOCATION_START.len() && path.get(..LOCATION_START.len()).is_some_and(|s| s.eq_ignore_ascii_case(LOCATION_START)) && path.ends_with(":)")
}

/// The drive ("C:\\") of Disk space's path.
pub fn drive_of_location(path: &str) -> Option<String> {
    if !is_disk(path) {
        return None;
    }
    drive_of(&path[LOCATION_START.len()..])
}

/// What it's called on screen.
pub const NAME: &str = "Disk space";

/// "C:\\" from any path on that drive ("c:\\users" gives "C:\\"); None for paths that aren't on a
/// lettered drive.
pub fn drive_of(path: &str) -> Option<String> {
    let b = path.as_bytes();
    (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':').then(|| format!("{}:\\", (b[0] as char).to_ascii_uppercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, size: u64, kids: Vec<Node>) -> Node {
        Node { name: name.into(), size, kids, ..Node::default() }
    }

    const GB: u64 = 1024 * 1024 * 1024;

    fn sample() -> Look {
        let tree = node("C:", 500 * GB, vec![
            node("Users", 300 * GB, vec![node("me", 290 * GB, vec![node("Videos", 200 * GB, vec![]), node("Downloads", 60 * GB, vec![])])]),
            node("Games", 150 * GB, vec![]),
        ]);
        Look { root: "C:\\".into(), tree, total: 1000 * GB, free: 400 * GB, at: 1_000_000, ..Look::default() }
    }

    #[test]
    fn a_look_reads_back_from_its_text() {
        let look = sample();
        let back = from_text(&to_text(&look)).unwrap();
        assert_eq!(back.at, 1_000_000);
        assert_eq!(back.used, 600 * GB);
        assert_eq!(back.sizes.get(""), Some(&(500 * GB)));
        assert_eq!(back.sizes.get("users\\me\\videos"), Some(&(200 * GB)));
        assert!(from_text("something else\nat 1\nused 2\n").is_none());
    }

    #[test]
    fn what_grew_names_the_folder_that_really_grew() {
        let look = sample();
        let mut then = from_text(&to_text(&look)).unwrap();
        // Videos grew by 160 GB (so did me, Users and the drive, through it); Games shrank by 20 GB.
        for (k, d) in [("", 140i64), ("users", 160), ("users\\me", 160), ("users\\me\\videos", 160), ("games", -20)] {
            let v = then.sizes.get_mut(k).unwrap();
            *v = (*v as i64 - d * GB as i64) as u64;
        }
        // A folder that was 30 GB then and is gone now.
        then.sizes.insert("old stuff".into(), 30 * GB);
        then.sizes.insert("old stuff\\inside".into(), 29 * GB);
        let changes = grew(&look, &then);
        assert_eq!(changes, vec![
            Change { rel: "Users\\me\\Videos".into(), change: 160 * GB as i64 },
            Change { rel: "old stuff".into(), change: -30 * GB as i64 },
            Change { rel: "Games".into(), change: -20 * GB as i64 },
        ]);
    }

    /// Files count what they take on the disk: cloud-only files nothing, compressed and sparse
    /// files what they're packed into.
    #[test]
    fn files_count_the_space_they_take_on_disk() {
        let asked = std::cell::Cell::new(false);
        let packed = |v| {
            asked.set(true);
            v
        };
        assert_eq!(on_disk(0x20, 8_000, || packed(Some(1))), 8_000);
        assert!(!asked.get(), "a plain file isn't asked about");
        assert_eq!(on_disk(0x20 | ATTR_RECALL_ON_DATA_ACCESS, 20_000_000, || packed(Some(1))), 0, "OneDrive online-only");
        assert_eq!(on_disk(ATTR_OFFLINE, 5_000, || packed(Some(1))), 0);
        assert_eq!(on_disk(ATTR_COMPRESSED, 8_000_000, || packed(Some(4096))), 4096);
        assert_eq!(on_disk(ATTR_SPARSE, 8_000_000, || packed(Some(0))), 0);
        assert_eq!(on_disk(ATTR_COMPRESSED, 100, || packed(None)), 100, "can't be asked: its size");
    }

    /// A stick pulled out or swapped while it is scanned gives no look (it would be kept under the
    /// wrong volume, or the letter only, and compared with the next stick on that letter).
    #[test]
    fn a_volume_swapped_during_the_scan_gives_no_look() {
        let dir = std::env::temp_dir().join(format!("glint-swapped-scan-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("inside")).unwrap();
        std::fs::write(dir.join("inside").join("a.txt"), b"some bytes").unwrap();
        let root = format!("{}\\", dir.to_string_lossy());
        let (cancel, counted, used) = (AtomicBool::new(false), AtomicU64::new(0), AtomicU64::new(0));
        assert!(look(&root, &cancel, &counted, &used, &mut || {}).is_some(), "the same volume all along");
        *SWAPPED_ROOT.lock().unwrap() = Some((root.clone(), 7));
        let swapped = look(&root, &cancel, &counted, &used, &mut || {});
        *SWAPPED_ROOT.lock().unwrap() = None;
        assert!(swapped.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A drive that isn't there (a stick just ejected, with its Disk space page still open) gives
    /// no look: an empty one would be remembered and compared with the next stick on that letter.
    #[test]
    fn a_drive_that_isnt_there_gives_no_look() {
        let gone = std::env::temp_dir().join(format!("glint-gone-drive-{}", std::process::id()));
        let root = format!("{}\\", gone.to_string_lossy());
        let (cancel, counted, used) = (AtomicBool::new(false), AtomicU64::new(0), AtomicU64::new(0));
        assert!(look(&root, &cancel, &counted, &used, &mut || {}).is_none());
    }

    /// Two USB sticks that get the same letter remember their looks apart.
    #[test]
    fn each_volume_on_a_letter_remembers_its_own_looks() {
        let (a, a_before) = files_for("E:\\", 0x1A2B_3C4D);
        let (b, _) = files_for("E:\\", 0x0000_0042);
        assert_ne!(a, b);
        assert_eq!(a.file_name().unwrap(), "E 1A2B3C4D.txt");
        assert_eq!(a_before.file_name().unwrap(), "E 1A2B3C4D before.txt");
        assert_eq!(files_for("e:\\", 0).0.file_name().unwrap(), "E.txt", "unknown: by the letter, as before");
    }

    fn file(name: &str, size: u64, kind: Kind) -> Node {
        Node { name: name.into(), size, what: What::File, kind, date: 5, kids: Vec::new() }
    }

    /// A scan keeps the big files by name with their kind and date, folds the small ones into their
    /// folder, and says of each folder what most of it is and when anything in it last changed.
    #[test]
    fn a_scan_keeps_big_files_with_their_kind_and_date() {
        let dir = std::env::temp_dir().join(format!("glint-big-files-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Clips").join("Empty")).unwrap();
        let big = KEEP_AT_LEAST as usize + 10;
        std::fs::write(dir.join("Clips").join("film.mkv"), vec![1u8; big]).unwrap();
        std::fs::write(dir.join("Clips").join("note.txt"), b"small").unwrap();
        std::fs::write(dir.join("little.txt"), b"small too").unwrap();
        let root = format!("{}\\", dir.to_string_lossy());
        // (Kept: at least a ten-thousandth of what the test PC's drive holds, too.)
        let (_, used) = { let (t, f) = space(&root); (t, t - f) };
        let look = look(&root, &AtomicBool::new(false), &AtomicU64::new(0), &AtomicU64::new(0), &mut || {}).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        if used / KEEP_PART > big as u64 {
            return;
        }
        let clips = look.tree.find("clips").expect("the folder with the big file");
        assert_eq!((clips.size, clips.what, clips.kind), (big as u64 + 5, What::Folder, Kind::Videos));
        assert_eq!(clips.rest(), 5, "the note is in the folder's total only");
        assert_eq!(clips.kids.len(), 1);
        let film = look.tree.find("Clips\\film.mkv").unwrap();
        assert_eq!((film.size, film.what, film.kind), (big as u64, What::File, Kind::Videos));
        assert!(film.date > 0 && clips.date >= film.date && look.tree.date >= clips.date);
        assert_eq!(look.kinds[Kind::Documents.index()], 5 + 9);
        // Everything on the drive adds up to its items and what is too small to list.
        assert_eq!(look.kinds.iter().sum::<u64>(), look.tree.size);
    }

    /// A file with two names takes its space once; two files of the same size and date both count.
    #[test]
    fn a_file_with_two_names_counts_once() {
        let dir = std::env::temp_dir().join(format!("glint-two-names-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Clips")).unwrap();
        let big = LINKS_AT_LEAST as usize;
        let (first, copy) = (dir.join("film.mkv"), dir.join("copy.mkv"));
        for f in [&first, &copy] {
            std::fs::write(f, vec![1u8; big]).unwrap();
        }
        let date = std::fs::metadata(&first).unwrap().modified().unwrap();
        std::fs::OpenOptions::new().write(true).open(&copy).unwrap().set_modified(date).unwrap();
        for name in ["film again.mkv", "film too.mkv"] {
            std::fs::hard_link(&first, dir.join("Clips").join(name)).unwrap();
        }
        let look = look(&format!("{}\\", dir.to_string_lossy()), &AtomicBool::new(false), &AtomicU64::new(0), &AtomicU64::new(0), &mut || {}).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(look.kinds[Kind::Videos.index()], 2 * big as u64);
    }

    /// Files don't come into what is remembered or into Changes: those are about folders.
    #[test]
    fn files_stay_out_of_changes() {
        let mut look = sample();
        look.tree.kids[1].kids.push(file("save.bin", 140 * GB, Kind::Games));
        assert!(!to_text(&look).contains("save.bin"));
        let mut then = from_text(&to_text(&sample())).unwrap();
        then.sizes.insert("games".into(), 10 * GB);
        assert_eq!(grew(&look, &then), vec![Change { rel: "Games".into(), change: 140 * GB as i64 }]);
    }

    #[test]
    fn the_space_no_folder_shows_is_among_the_drives_items() {
        let mut look = sample();
        let hidden = Hidden { recycle_bin: 20 * GB, hibernation: 6 * GB, page_file: 100, other: 9 * GB };
        show_hidden(&mut look.tree, &mut look.kinds, &hidden);
        let names: Vec<&str> = look.tree.kids.iter().map(|k| k.name.as_str()).collect();
        assert_eq!(names, ["Users", "Games", BIN_NAME, SYSTEM_NAME, "hiberfil.sys"], "biggest first, next to nothing left out");
        assert_eq!(look.tree.size, 535 * GB);
        assert_eq!(look.tree.rest(), 50 * GB);
    }

    /// What is deleted in Glint goes from the picture at once, and comes back with Ctrl+Z.
    #[test]
    fn deleting_and_undoing_keep_the_look_right() {
        let mut look = sample();
        look.kinds[Kind::Other.index()] = 500 * GB;
        let was = look.clone();
        assert!(!look.take_out("D:\\Users\\me\\Videos", true), "another drive");
        assert!(!look.take_out("C:\\Users\\me\\tiny.txt", true), "not an item here");
        assert!(!look.take_out("C:\\", true));
        assert!(look.take_out("c:\\users\\ME\\videos", true));
        assert!(look.tree.find("Users\\me\\Videos").is_none());
        assert_eq!(look.tree.find("Users").map(|n| n.size), Some(100 * GB));
        assert_eq!(look.tree.kids.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(), [BIN_NAME, "Games", "Users"]);
        assert_eq!((look.tree.size, look.free), (500 * GB, 400 * GB), "it still takes its space in the bin");
        assert!(look.put_back("C:\\Users\\me\\Videos"));
        assert!(!look.put_back("C:\\Users\\me\\Videos"), "once");
        assert_eq!((&look.tree, look.kinds), (&was.tree, was.kinds));
        // For good: the space is free.
        assert!(look.take_out("C:\\Games", false));
        assert_eq!((look.tree.size, look.free), (350 * GB, 550 * GB));
        assert_eq!(look.kinds[Kind::Other.index()], 350 * GB);
    }

    #[test]
    fn the_rest_is_what_no_kept_folder_holds() {
        let look = sample();
        assert_eq!(look.tree.rest(), 50 * GB);
        assert_eq!(look.tree.find("users\\ME").map(|n| n.size), Some(290 * GB));
        assert!(look.tree.find("nope").is_none());
        assert_eq!(look.tree.find("").map(|n| n.name.as_str()), Some("C:"));
    }

    #[test]
    fn the_older_look_is_compared_with_until_the_newer_one_is_a_day_old() {
        let r = |at| Some(Remembered { at, ..Remembered::default() });
        let day = REMEMBER_FOR_SECS;
        assert_eq!(pick_remembered(r(100), r(10), 100 + 60).map(|x| x.at), Some(10));
        assert_eq!(pick_remembered(r(100), r(10), 100 + day).map(|x| x.at), Some(100));
        assert_eq!(pick_remembered(r(100), None, 160).map(|x| x.at), Some(100));
        assert_eq!(pick_remembered(None, None, 160), None);
    }

    #[test]
    fn a_files_folder_decides_its_kind_before_its_ending() {
        for name in ["steamapps", "Epic Games", "XboxGames", "Riot Games", "GOG Galaxy", "EA Games", "Ubisoft Game Launcher", "Battle.net"] {
            assert_eq!(Zone::Any.inside(name, 3), Zone::Games, "{name}");
        }
        // Steam's own folder, and a folder of games someone made, aren't game folders: what's in
        // them counts by its extension (a DLL there is Apps).
        assert_eq!(Zone::Any.inside("Program Files (x86)", 1).inside("Steam", 2), Zone::Any);
        assert_eq!(Zone::Any.inside("Games", 1).inside("My game", 2), Zone::Any);
        assert_eq!(Kind::of_extension("dll"), Kind::Apps);
        assert_eq!(Zone::Games.inside("bin", 5), Zone::Games, "everything inside");
        // The Windows folder is the one at the top of the drive, and everything in it is Windows.
        assert_eq!(Zone::Any.inside("Windows", 1), Zone::Windows);
        assert_eq!(Zone::Any.inside("Windows", 2), Zone::Any);
        assert_eq!(Zone::Windows.inside("steamapps", 4), Zone::Windows, "the folder met first wins");
        // Anything else falls to Other.
        assert_eq!(Kind::of_extension(""), Kind::Other);
        assert_eq!(Kind::of_extension("xyz"), Kind::Other);
    }

    #[test]
    fn kinds_and_zones() {
        assert_eq!(Kind::of_extension("mkv"), Kind::Videos);
        assert_eq!(Kind::of_extension("iso"), Kind::Archives);
        assert_eq!(Kind::of_extension("whatever"), Kind::Other);
        assert_eq!(Zone::Any.inside("Windows", 1), Zone::Windows);
        assert_eq!(Zone::Any.inside("Windows", 3), Zone::Any);
        assert_eq!(Zone::Any.inside("steamapps", 4), Zone::Games);
        assert_eq!(Zone::Games.inside("bin", 5), Zone::Games);
        assert_eq!(drive_of("c:\\users"), Some("C:\\".into()));
        assert_eq!(drive_of("\\\\server\\share"), None);
    }

    /// A made-up drive under the temporary folder, removed afterwards.
    struct Drive(PathBuf);

    impl Drive {
        fn new(name: &str) -> Drive {
            let dir = std::env::temp_dir().join(format!("glint-scan-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Drive(dir)
        }
        fn root(&self) -> String {
            format!("{}\\", self.0.to_string_lossy())
        }
        /// A file of `bytes` (nothing in it but zeros), changed at a time of its own (`day`).
        fn file(&self, name: &str, bytes: u64, day: u64) {
            let p = self.0.join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            let f = std::fs::File::create(&p).unwrap();
            f.set_len(bytes).unwrap();
            f.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_600_000_000 + day * 86_400)).unwrap();
        }
        fn link(&self, from: &str, to: &str) {
            let to = self.0.join(to);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::hard_link(self.0.join(from), to).unwrap();
        }
    }

    impl Drop for Drive {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// What `scan` should give, worked out the plainest way: one folder after another, the files in
    /// it first, then its folders from the last one listed, and every big file asked which one it is.
    fn plainly(path: &str, name: &str, zone: Zone, depth: usize, keep: u64, seen: &mut std::collections::HashSet<u128>, hidden: &mut Hidden) -> (Node, [u64; 9]) {
        let mut items = Vec::new();
        assert!(search::list(path, &AtomicBool::new(false), &mut |d: &WIN32_FIND_DATAW| {
            items.push(*d);
            true
        }));
        let mut node = Node { name: name.into(), ..Node::default() };
        let mut kinds = [0u64; 9];
        let mut folders = Vec::new();
        for d in items {
            let len = d.cFileName.iter().position(|&c| c == 0).unwrap();
            let name = String::from_utf16_lossy(&d.cFileName[..len]);
            if d.dwFileAttributes & ATTR_DIRECTORY != 0 {
                if !search::is_link(&d) && name != "." && name != ".." && (depth > 0 || name != "$Recycle.Bin") {
                    folders.push(name);
                }
                continue;
            }
            let bytes = ((d.nFileSizeHigh as u64) << 32) | d.nFileSizeLow as u64;
            match name.as_str() {
                "hiberfil.sys" if depth == 0 => hidden.hibernation += bytes,
                "pagefile.sys" | "swapfile.sys" if depth == 0 => hidden.page_file += bytes,
                _ if bytes >= LINKS_AT_LEAST && !seen.insert(id_of(&folder::join(path, &name)).expect("an id")) => {}
                _ => {
                    let kind = match zone {
                        Zone::Windows => Kind::Windows,
                        Zone::Games => Kind::Games,
                        Zone::Any => Kind::of_extension(&folder::extension(&name)),
                    };
                    let date = ((d.ftLastWriteTime.dwHighDateTime as u64) << 32) | d.ftLastWriteTime.dwLowDateTime as u64;
                    kinds[kind.index()] += bytes;
                    node.size += bytes;
                    node.date = node.date.max(date);
                    if bytes >= keep {
                        node.kids.push(Node { name, size: bytes, what: What::File, kind, date, kids: Vec::new() });
                    }
                }
            }
        }
        for name in folders.iter().rev() {
            let (kid, more) = plainly(&folder::join(path, name), name, zone.inside(name, depth + 1), depth + 1, keep, seen, hidden);
            node.size += kid.size;
            node.date = node.date.max(kid.date);
            (0..9).for_each(|i| kinds[i] += more[i]);
            if kid.size >= keep {
                node.kids.push(kid);
            }
        }
        node.kind = Kind::most(&kinds);
        by_size(&mut node.kids);
        (node, kinds)
    }

    /// The first item in which two trees differ, without what is in it.
    fn differs(a: &Node, b: &Node, path: &str) -> Option<String> {
        let own = |n: &Node| (n.name.clone(), n.size, n.what, n.kind, n.date, n.kids.len());
        let path = format!("{path}\\{}", b.name);
        let names = |n: &Node| n.kids.iter().map(|k| k.name.clone()).collect::<Vec<_>>();
        if own(a) != own(b) || names(a) != names(b) {
            return Some(format!("{path}: {:?} with {:?}, not {:?} with {:?}", own(a), names(a), own(b), names(b)));
        }
        a.kids.iter().zip(&b.kids).find_map(|(a, b)| differs(a, b, &path))
    }

    /// Any number of threads, with and without file ids in the listings, gives exactly what going
    /// through the folders one by one does: the tree, the dates and kinds, and which name of a file
    /// with several counts.
    #[test]
    fn any_number_of_threads_gives_the_same_look() {
        const MB: u64 = 1024 * 1024;
        let d = Drive::new("threads");
        // Many small folders in a few bigger ones, some of them big enough to keep only together.
        for i in 0..240u64 {
            d.file(&format!("Users/{}/{}/note {i}.txt", i % 7, i % 31), 40_000 + i, i);
        }
        for i in 0..12u64 {
            d.file(&format!("Clips/{}/film {i}.mkv", i % 5), MB + i * 300_000, i);
            d.file(&format!("Program Files/steamapps/game {}/{i}.dll", i % 3), 900_000 + i * 50_000, 50 + i);
            d.file(&format!("Windows/WinSxS/part {i}/thing {i}.dll"), MB + (i % 4) * 700_000, 100 + i % 4);
        }
        // Files with several names, in folders far apart; each only counts where it is met first, and
        // whether its folder is big enough to be kept depends on it.
        for i in 0..12u64 {
            d.link(&format!("Windows/WinSxS/part {i}/thing {i}.dll"), &format!("Windows/System32/thing {i}.dll"));
        }
        d.file("Archive/a/once.iso", 4 * MB, 7);
        d.link("Archive/a/once.iso", "Zebra/deep/er/once again.iso");
        d.link("Archive/a/once.iso", "Middle/and again.mkv");
        d.link("Archive/a/once.iso", "at the top.zip");
        // Two files of the same size and date are two files.
        d.file("Twins/a/one.bin", 2 * MB, 9);
        d.file("Twins/b/two.bin", 2 * MB, 9);
        // What the top of a drive has.
        d.file("pagefile.sys", 3 * MB, 1);
        d.file("swapfile.sys", MB, 1);
        d.file("hiberfil.sys", 5 * MB, 1);
        d.file("$Recycle.Bin/gone.bin", 6 * MB, 1);
        d.file("Users/pagefile.sys", 2 * MB, 1);
        std::fs::create_dir_all(d.0.join("Empty/er")).unwrap();
        // (Not gone into. Where one can't be made, the rest is still looked at.)
        let _ = std::process::Command::new("cmd").args(["/C", "mklink", "/J", &format!("{}Users\\junction", d.root()), &format!("{}Clips", d.root())]).output();
        let root = d.root();
        let never = AtomicBool::new(false);
        for keep in [MB, 3 * MB, 5 * MB, 1_000 * MB] {
            let mut hidden = Hidden::default();
            let (tree, kinds) = plainly(&root, root.trim_end_matches('\\'), Zone::Any, 0, keep, &mut Default::default(), &mut hidden);
            assert_eq!((hidden.page_file, hidden.hibernation), (4 * MB, 5 * MB));
            assert_eq!(kinds.iter().sum::<u64>(), tree.size);
            for (threads, ids) in [(1, false), (1, true), (2, true), (8, false), (8, true), (8, true), (8, true)] {
                let (counted, mut ticks) = (AtomicU64::new(0), 0);
                let got = scan(&root, keep, threads, ids, &never, &counted, &mut || ticks += 1).unwrap();
                assert_eq!(differs(&got.0, &tree, ""), None, "keep {keep}, {threads} threads, ids {ids}");
                assert!(got.0 == tree);
                assert_eq!((got.1, got.2), (kinds, hidden), "keep {keep}, {threads} threads, ids {ids}");
                assert!(counted.load(Ordering::Relaxed) >= tree.size && ticks > 0, "it says how far it got");
            }
        }
        let _ = std::fs::remove_dir(d.0.join("Users").join("junction"));
    }

    /// Cancelled (the drive is ejected, the tab closed): no look, whatever each thread was at.
    #[test]
    fn a_cancelled_scan_gives_nothing() {
        let d = Drive::new("cancel");
        for i in 0..200u64 {
            d.file(&format!("{}/{}/{i}.txt", i % 9, i % 20), 10, i);
        }
        let counted = AtomicU64::new(0);
        assert!(scan(&d.root(), LINKS_AT_LEAST, 8, true, &AtomicBool::new(true), &counted, &mut || {}).is_none());
        for after in [1, 5, 30] {
            let cancel = AtomicBool::new(false);
            let mut ticks = 0;
            let got = scan(&d.root(), LINKS_AT_LEAST, 4, true, &cancel, &counted, &mut || {
                ticks += 1;
                if ticks == after {
                    cancel.store(true, Ordering::SeqCst);
                }
            });
            assert!(got.is_none() || ticks < after, "cancelled at the {after}. tick");
        }
    }

    /// The listing with file ids says the same as the usual one, for ordinary folders and odd ones,
    /// and its ids are those the files themselves give.
    #[test]
    fn listing_with_ids_says_the_same() {
        let d = Drive::new("ids");
        let root = d.root();
        if fastbin::ntfs_drive_of(&root).is_none() {
            return;
        }
        // Enough names to fill the buffer a few times, a long path, and names Windows trims.
        for i in 0..1_500u64 {
            d.file(&format!("many/a file with quite a long name so that it takes some room {i}.txt"), i, i % 300);
        }
        let long = format!("{root}{}", ["a folder with a longish name"; 12].join("\\"));
        std::fs::create_dir_all(crate::fileops::std_path(&long)).unwrap();
        std::fs::write(crate::fileops::std_path(&format!("{long}\\end.txt")), b"12345").unwrap();
        std::fs::create_dir_all(crate::fileops::std_path(&format!("{root}draft."))).unwrap();
        std::fs::write(crate::fileops::std_path(&format!("{root}draft.\\notes.")), b"123").unwrap();
        std::fs::create_dir_all(d.0.join("nothing")).unwrap();
        let _ = std::process::Command::new("cmd").args(["/C", "mklink", "/J", &format!("{root}junction"), &format!("{root}many")]).output();
        let windows = std::env::var("windir").unwrap_or("C:\\Windows".into());
        let never = AtomicBool::new(false);
        let mut buffer = Vec::new();
        let dirs = [root.clone(), format!("{root}many"), long, format!("{root}draft."), format!("{root}nothing"), windows[..3].to_string(), format!("{windows}\\System32"), format!("{windows}\\System32\\drivers")];
        for dir in &dirs {
            let mut all = |ids: bool| {
                let (mut items, mut which) = (Vec::new(), Vec::new());
                let listed = if ids {
                    list_with_ids(dir, &mut buffer, &never, &mut |i| {
                        items.push((String::from_utf16_lossy(i.name), i.attributes, i.size, i.date, i.link));
                        which.push(i.id);
                    })
                } else {
                    Some(list(dir, None, &never, &mut |i| items.push((String::from_utf16_lossy(i.name), i.attributes, i.size, i.date, i.link))))
                };
                assert_eq!(listed, Some(true), "{dir}");
                (items, which)
            };
            // (Something may change in Windows' own folders between the two: then once more.)
            let (mut usual, mut other) = (all(false).0, all(true));
            for _ in 0..5 {
                if usual != other.0 {
                    (usual, other) = (all(false).0, all(true));
                }
            }
            assert!(usual == other.0, "{dir}: {} items and {}", usual.len(), other.0.len());
            for (item, id) in other.0.iter().zip(&other.1).filter(|(i, _)| i.1 & ATTR_DIRECTORY == 0).take(40) {
                if let Some(asked) = id_of(&folder::join(dir, &item.0)) {
                    assert_eq!(asked, u128::from(*id), "{dir}: {}", item.0);
                }
            }
        }
        // A folder that isn't there, and one of another kind of path: listed the usual way.
        assert_eq!(list_with_ids(&format!("{root}nope"), &mut buffer, &never, &mut |_| panic!("nothing there")), None);
        assert_eq!(list_with_ids("\\\\server\\share", &mut buffer, &never, &mut |_| panic!("not asked")), None);
        assert_eq!(list_with_ids(&root, &mut buffer, &AtomicBool::new(true), &mut |_| panic!("cancelled")), Some(false));
        let _ = std::fs::remove_dir(d.0.join("junction"));
        let _ = std::fs::remove_dir_all(crate::fileops::std_path(root.trim_end_matches('\\')));
    }

    /// How long looking at a whole drive takes. Only when asked for: GLINT_DISK_ROOT is the drive
    /// ("C:\\"), only read. The totals and the number of items should be the same every time (as far
    /// as nothing on the drive changes meanwhile).
    #[test]
    #[ignore]
    fn speed_check() {
        let root = std::env::var("GLINT_DISK_ROOT").expect("GLINT_DISK_ROOT isn't set");
        fn items(n: &Node) -> usize {
            1 + n.kids.iter().map(items).sum::<usize>()
        }
        for round in 1..=3 {
            let start = std::time::Instant::now();
            let (counted, used) = (AtomicU64::new(0), AtomicU64::new(0));
            let look = look(&root, &AtomicBool::new(false), &counted, &used, &mut || {}).expect("a drive that is there");
            eprintln!("round {round}: {:>7.0} ms: {} bytes in {} items", start.elapsed().as_secs_f64() * 1000.0, look.tree.size, items(&look.tree));
            eprintln!("  by kind: {:?}", look.kinds);
            eprintln!("  the first items: {:?}", look.tree.kids.iter().take(6).map(|k| (k.name.as_str(), k.size)).collect::<Vec<_>>());
        }
    }
}
