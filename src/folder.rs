//! Reading folders and drives, sorting, and the small path helpers.
//!
//! [`read`] lists one folder with FindFirstFileExW in its fastest mode (basic info only, large
//! fetches). It runs on a background thread (see app.rs) and never panics: a folder that can't be
//! read (no permission, gone, an empty DVD drive) comes back with `error` set and no entries, and
//! the list shows the message instead.
//!
//! The path "" means "This PC": its entries are the drives.

pub mod gitstatus;
pub mod lastseen;
pub mod watch;

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{FILETIME, LPARAM, SYSTEMTIME};
use windows::Win32::Globalization::{
    GetDateFormatEx, GetLocaleInfoEx, GetTimeFormatEx, DATE_SHORTDATE, ENUM_DATE_FORMATS_FLAGS, LOCALE_SDECIMAL, LOCALE_STHOUSAND,
    LCMapStringEx, LCMAP_SORTKEY, LINGUISTIC_IGNORECASE, SORT_DIGITSASNUMBERS, TIME_NOSECONDS,
};
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows::Win32::Storage::FileSystem::{
    FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW, GetDiskFreeSpaceExW,
    GetDriveTypeW, GetFileAttributesW, GetFullPathNameW, GetLogicalDrives, GetVolumeInformationW,
    FIND_FIRST_EX_LARGE_FETCH, INVALID_FILE_ATTRIBUTES, WIN32_FIND_DATAW,
};
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime, TzSpecificLocalTimeToSystemTime};

use crate::icons;
use crate::fileops::recycle;
use crate::settings::{DateFormat, SizeFormat};

const ATTR_DIRECTORY: u32 = 0x10;
const ATTR_HIDDEN: u32 = 0x2;
const ATTR_SYSTEM: u32 = 0x4;

/// What an entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Folder,
    /// A drive on This PC.
    Drive,
}

/// One item in a folder.
#[derive(Clone, Debug)]
pub struct Entry {
    pub name: Arc<str>,
    /// The name in lower case, for sorting, filtering and type-to-jump. The same text as `name`,
    /// not a copy, when that is in lower case already ([`lower_of`]).
    pub lower: Arc<str>,
    pub kind: EntryKind,
    /// Bytes (for drives: total size).
    pub size: u64,
    /// Last change, as a FILETIME (100 ns steps since 1601, UTC); 0 when unknown.
    pub modified: u64,
    /// When it was made, the same way; 0 when unknown (drives).
    pub created: u64,
    pub attributes: u32,
    /// Its extension and what Windows calls its type ([`Entry::ext`], [`Entry::type_name`]).
    pub about: Arc<FileType>,
    /// What few entries have ([`Entry::target`], [`Entry::free`]); None for a folder's own items.
    pub rare: Option<Box<Rare>>,
}

/// The type of a file: shared by the files of one listing that have it.
#[derive(Debug)]
pub struct FileType {
    ext: Box<str>,
    type_name: Arc<str>,
}

impl FileType {
    /// `ext` in lower case without the dot ("" for none and for folders).
    pub fn new(ext: impl Into<Box<str>>, type_name: Arc<str>) -> Arc<FileType> {
        Arc::new(FileType { ext: ext.into(), type_name })
    }
}

/// What only drives, search results and the like have (an entry of a folder is lighter without it).
#[derive(Clone, Debug, Default)]
pub struct Rare {
    target: Option<Box<str>>,
    free: u64,
}

impl Rare {
    /// None when there is nothing to keep.
    pub fn new(target: Option<String>, free: u64) -> Option<Box<Rare>> {
        (target.is_some() || free != 0).then(|| Box::new(Rare { target: target.map(Into::into), free }))
    }
    /// For an item that is really at `target`.
    pub fn at(target: String) -> Option<Box<Rare>> {
        Rare::new(Some(target), 0)
    }
}

/// `name` in lower case, for [`Entry::lower`].
pub fn lower_of(name: &Arc<str>) -> Arc<str> {
    // (ASCII capitals or any letter outside ASCII: worked out. The rest is as it is.)
    if name.bytes().all(|b| b.is_ascii() && !b.is_ascii_uppercase()) {
        return name.clone();
    }
    let lower = name.to_lowercase();
    if lower == **name { name.clone() } else { lower.into() }
}

/// The extensions seen in one listing, each with what Windows calls such a file: every entry shares
/// these texts instead of holding its own.
#[derive(Default)]
pub struct Types {
    /// A folder's: no extension, and "File folder".
    folder: Option<Arc<FileType>>,
    files: HashMap<Box<str>, Arc<FileType>>,
    /// The name being read (kept, so it doesn't take new memory for every item).
    name: String,
}

impl Types {
    /// The extension ("" for a folder) and type name of the item called `lower` (in lower case).
    pub fn of(&mut self, lower: &str, is_dir: bool) -> Arc<FileType> {
        if is_dir {
            return self.folder.get_or_insert_with(|| FileType::new("", icons::type_name("", true))).clone();
        }
        let ext = after_dot(lower);
        if let Some(kind) = self.files.get(ext) {
            return kind.clone();
        }
        let kind = FileType::new(ext, icons::type_name(ext, false));
        self.files.insert(ext.into(), kind.clone());
        kind
    }
}

impl Entry {
    /// The extension in lower case without the dot ("" for none and for folders).
    pub fn ext(&self) -> &str {
        &self.about.ext
    }
    /// What Windows calls this kind of file ("Text Document", "File folder").
    pub fn type_name(&self) -> &Arc<str> {
        &self.about.type_name
    }
    /// Where opening it goes when that isn't folder + name: drives ("C:\"), and search results,
    /// which come from the folder's subfolders (their full path; see search.rs).
    pub fn target(&self) -> Option<&str> {
        self.rare.as_ref()?.target.as_deref()
    }
    pub fn set_target(&mut self, target: String) {
        self.rare.get_or_insert_default().target = Some(target.into());
    }
    /// Drives: free bytes. Duplicates: the number of the set a file is in.
    pub fn free(&self) -> u64 {
        self.rare.as_ref().map_or(0, |r| r.free)
    }
    pub fn set_free(&mut self, free: u64) {
        self.rare.get_or_insert_default().free = free;
    }
    /// Folders and drives: things you go into.
    pub fn is_container(&self) -> bool {
        self.kind != EntryKind::File
    }
    pub fn is_hidden(&self) -> bool {
        self.attributes & ATTR_HIDDEN != 0
    }
    /// Whether it shows, Explorer's way: hidden items only with `show_hidden`, protected
    /// operating-system files only with `show_system` as well.
    pub fn is_visible(&self, show_hidden: bool, show_system: bool) -> bool {
        visible(self.attributes, show_hidden, show_system)
    }
    /// The full path of this entry inside `folder`.
    pub fn path_in(&self, folder: &str) -> String {
        match self.target() {
            Some(t) => t.to_string(),
            None => join(folder, &self.name),
        }
    }
    /// What tells this entry apart from the others in its listing, to find it again in a new read
    /// of the folder: its target (a drive's root, where a Recycle Bin item is kept) or else its
    /// name, in lower case. Names alone aren't enough in the Recycle Bin, which can hold three
    /// "notes.txt" deleted from three folders.
    pub fn key(&self) -> String {
        self.target().map_or_else(|| self.lower.to_string(), str::to_lowercase)
    }
}

/// Whether an item with these attributes shows (the same rule as `Entry::is_visible`, for the
/// subfolder search, which decides before it makes an entry).
pub fn visible(attributes: u32, show_hidden: bool, show_system: bool) -> bool {
    let hidden = attributes & ATTR_HIDDEN != 0;
    // Protected operating-system files are hidden and system, like desktop.ini or pagefile.sys.
    let protected = attributes & (ATTR_HIDDEN | ATTR_SYSTEM) == ATTR_HIDDEN | ATTR_SYSTEM;
    !hidden || (show_hidden && (show_system || !protected))
}

/// Free space on the drive a folder is on.
#[derive(Clone, Debug, Default)]
pub struct Space {
    /// "C:" (or the share for network paths).
    pub drive: String,
    pub free: u64,
}

/// A folder as read from disk.
#[derive(Clone, Debug, Default)]
pub struct Folder {
    pub path: String,
    pub entries: Vec<Entry>,
    /// Why it couldn't be read, in plain words.
    pub error: Option<String>,
    pub space: Option<Space>,
    /// How long reading took (file system only), in milliseconds.
    pub read_ms: f64,
    /// The Recycle Bin only: where each entry came from and where it is kept (recycle.rs).
    pub bin: Option<Arc<recycle::Listing>>,
    /// Home only: where its parts start (recent.rs).
    pub home: Option<Box<crate::home::recent::Parts>>,
    /// Inside an archive that needs a password first (archive.rs): which one, to ask for it.
    pub ask: Option<crate::archive::Ask>,
    /// Inside an archive: keeps its list in memory while a folder of it is shown (archive.rs).
    pub visit: Option<Arc<crate::archive::Visit>>,
    /// A network folder's last seen files (lastseen.rs), not what's there now: when they were seen,
    /// as a FILETIME. Read only.
    pub last_seen: Option<u64>,
    /// `entries` in sorted order, worked out once and kept: by the reading thread for a big folder
    /// (so the window doesn't wait for it), and for the search bar, which then only leaves items
    /// out. Whoever changes `entries` has it dropped by `Tab::rebuild_view`.
    pub order: Option<Order>,
    /// What sorting needs to know about the names of `entries`, worked out with the first sort (by
    /// the reading thread for a big folder) and kept for the next. Dropped with `order`, unless only
    /// the sort or the sizes changed (`Tab::sort_again`).
    pub names: Option<Names>,
    /// The folder is still being read: these are its first items.
    pub early: bool,
}

/// How a list is sorted by a column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sorting {
    pub key: SortKey,
    pub descending: bool,
    pub folders_first: bool,
}

/// All of a folder's entries in the order of one [`Sorting`].
#[derive(Clone, Debug)]
pub struct Order {
    pub by: Sorting,
    pub rows: Vec<u32>,
}

impl Order {
    #[cfg(test)]
    pub fn new(entries: &[Entry], by: Sorting) -> Option<Order> {
        Order::with(&Names::of(entries).order(entries), by)
    }

    /// None for a sort that needs more than the entries themselves (media.rs reads those values).
    fn with(names: &NameOrder, by: Sorting) -> Option<Order> {
        if matches!(by.key, SortKey::Dimensions | SortKey::Length) {
            return None;
        }
        let mut rows: Vec<u32> = (0..names.entries.len() as u32).collect();
        sort_view(names, &mut rows, by);
        Some(Order { by, rows })
    }
}

/// From this many items on, the thread that reads a folder sorts it too.
pub const SORT_WHILE_READING: usize = 2_000;

/// [`read`], sorted for the list that will show it. A folder on disk that takes long gives what it
/// has so far to `early`, a few times on the way.
pub fn read_sorted(path: &str, by: Option<Sorting>, early: Option<&mut dyn FnMut(Folder)>) -> Folder {
    let mut sorted = early.map(|show| move |f: Folder| show(sort_ahead(f, by)));
    let folder = read_with(path, sorted.as_mut().map(|show| show as &mut dyn FnMut(Folder)));
    sort_ahead(folder, by)
}

/// `folder` with its names' order worked out, and its own by `by`, if it has many items.
fn sort_ahead(mut folder: Folder, by: Option<Sorting>) -> Folder {
    if folder.entries.len() >= SORT_WHILE_READING {
        let names = Names::of(&folder.entries);
        folder.order = by.and_then(|by| Order::with(&names.order(&folder.entries), by));
        folder.names = Some(names);
    }
    folder
}

/// A drive for This PC and the sidebar.
#[derive(Clone, Debug)]
pub struct Drive {
    /// "C:\"
    pub root: String,
    /// What Explorer shows: "Local Disk (C:)", "Backup (D:)", "DVD Drive (E:)".
    pub name: String,
    /// "Local Disk", "Removable Disk", "CD Drive", "Network Drive".
    pub kind_name: &'static str,
    pub total: u64,
    pub free: u64,
    /// False for an empty card reader or DVD drive.
    pub ready: bool,
    /// It can be taken out: the sidebar's eject button (eject.rs).
    pub ejectable: bool,
}

/// Which column a list is sorted by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SortKey {
    Name,
    /// Date modified.
    Date,
    Type,
    Size,
    /// Date created.
    Created,
    /// The folder a search result is in (only while search results are shown).
    Folder,
    /// Image dimensions: how many pixels a picture or a video has (media.rs reads it).
    Dimensions,
    /// How long a video or a song plays (media.rs reads it).
    Length,
}

/// "This is a file, not a folder.": what reading a path that is a file says. Going to a file
/// opens it instead (app.rs, `navigate`).
pub const NOT_A_FOLDER: &str = "This is a file, not a folder.";
/// A network folder whose server can't be reached (lastseen.rs shows its last seen files then).
pub const NETWORK_GONE: &str = "The network location can't be reached.";

/// Whether `path` is one of Glint's places that aren't folders: the Recycle Bin, Home, Disk space,
/// Network, a computer on it or a tag's page. Nothing can be made, pasted or dropped there. (What's on
/// a tag's page can be worked on, though: app/files.rs, `files_here`.)
pub fn is_place(path: &str) -> bool {
    recycle::is_bin(path) || crate::home::recent::is_recent(path) || crate::diskpage::diskspace::is_disk(path) || crate::sidebar::extraplaces::is_machines(path) || crate::sidebar::extraplaces::is_tag_page(path)
}

/// Reads one folder. Never panics; problems end up in `Folder::error`.
pub fn read(path: &str) -> Folder {
    read_with(path, None)
}

/// When a read that is still going first shows what it has. (Most folders are done long before.)
const EARLY_AFTER: Duration = Duration::from_millis(100);
/// From this many items by then on, the drive is a quick one with a big folder: all of it is
/// probably there in a moment, so it gets a little longer (BIG_EARLY_AFTER).
const EARLY_BIG: usize = 20_000;
const BIG_EARLY_AFTER: Duration = Duration::from_millis(250);
/// The second showing comes no sooner than this, so in a folder read within a second the rows move
/// once at most: when the rest of them comes.
const EARLY_AGAIN: Duration = Duration::from_secs(1);

/// How far into a read what it has so far (`count` items) is shown: `last` is when that was done
/// before, if it was. Each time three times later than the last, so showing them costs little of
/// the read.
fn early_at(last: Option<Duration>, count: usize) -> Duration {
    match last {
        None if count >= EARLY_BIG => BIG_EARLY_AFTER,
        None => EARLY_AFTER,
        Some(at) => (at * 3).max(EARLY_AGAIN),
    }
}

fn read_with(path: &str, mut early: Option<&mut dyn FnMut(Folder)>) -> Folder {
    let start = Instant::now();
    let mut folder = if recycle::is_bin(path) {
        recycle::read()
    } else if crate::home::recent::is_recent(path) {
        crate::home::recent::read()
    } else if crate::diskpage::diskspace::is_disk(path) {
        // Disk space draws its own page (diskpage.rs) from its look (app/disk.rs).
        Folder { path: path.to_string(), ..Default::default() }
    } else if path.is_empty() {
        this_pc()
    } else if let Some(f) = crate::sidebar::extraplaces::read(path) {
        // Network, a computer on it, a tag's page.
        f
    } else if !is_absolute(path) {
        // A bare name typed while on This PC: there's no folder to start from (and the process's
        // current folder has nothing to do with what's on screen).
        let error = format!("\u{201c}{path}\u{201d} isn't a full path. Type one like C:\\Users.");
        Folder { path: path.to_string(), error: Some(error), ..Default::default() }
    } else if let Some((archive, inner)) = crate::archive::split(path) {
        // Inside a .zip or .7z: read from the archive (archive.rs).
        crate::archive::read(&archive, &inner, path)
    } else {
        let mut f = Folder { path: path.to_string(), ..Default::default() };
        let mut last = None;
        let listed = list_dir(path, |so_far| {
            if let Some(show) = early.as_mut().filter(|_| start.elapsed() >= early_at(last, so_far.len())) {
                show(Folder { path: path.to_string(), entries: so_far.to_vec(), ..Default::default() });
                last = Some(start.elapsed());
            }
        });
        match listed {
            Ok(entries) => f.entries = entries,
            Err(msg) => f.error = Some(msg),
        }
        f.space = space_for(path);
        f
    };
    folder.read_ms = start.elapsed().as_secs_f64() * 1000.0;
    folder
}

/// `going` gets the items so far every now and then.
fn list_dir(path: &str, mut going: impl FnMut(&[Entry])) -> Result<Vec<Entry>, String> {
    let pattern = wide_path(&join(path, "*"));
    let mut data = WIN32_FIND_DATAW::default();
    // SAFETY: `pattern` is NUL-terminated and outlives the call; `data` is a valid WIN32_FIND_DATAW.
    let handle = unsafe {
        FindFirstFileExW(
            PCWSTR(pattern.as_ptr()),
            FindExInfoBasic,
            &mut data as *mut _ as *mut _,
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_LARGE_FETCH,
        )
    };
    let handle = match handle {
        Ok(h) => h,
        Err(e) => {
            // A drive root with nothing on it has no "." entry, so "*" finds nothing: that's just empty.
            if e.code().0 as u32 == 0x8007_0002 && is_dir(path) {
                return Ok(Vec::new());
            }
            // A file's path (typed into the path bar): Windows says "not found", "invalid folder
            // name" or "invalid name" depending on the version; whatever it says, it's a file.
            if is_file(path) {
                return Err(NOT_A_FOLDER.to_string());
            }
            return Err(explain(e.code().0 as u32, &e.message()));
        }
    };
    let mut entries = Vec::with_capacity(256);
    let mut types = Types::default();
    let mut failed = None;
    loop {
        if let Some(e) = entry_from(&data, &mut types) {
            entries.push(e);
            if entries.len() % 128 == 0 {
                going(&entries);
            }
        }
        // SAFETY: `handle` is the live search handle from above; `data` is valid.
        if let Err(e) = unsafe { FindNextFileW(handle, &mut data) } {
            // A drive or network share that stopped answering part way (pulled out, the network
            // gone) is an error, not a shorter list. (Other errors end the list as before: some
            // drives end it their own way.)
            let code = e.code().0 as u32;
            if code >> 16 == 0x8007 && matches!(code & 0xFFFF, 21 | 31 | 53 | 59 | 64 | 121 | 1117 | 1167 | 1231 | 1236) {
                failed = Some(explain(code, &e.message()));
            }
            break;
        }
    }
    // SAFETY: closes the handle we opened; it is not used afterwards.
    unsafe {
        let _ = FindClose(handle);
    }
    match failed {
        Some(msg) => Err(msg),
        None => {
            // (The room it grew by is up to as much again as the items take.)
            entries.shrink_to_fit();
            Ok(entries)
        }
    }
}

/// One item from a FindFirstFile / FindNextFile result (None for "." and ".."). `types` caches the
/// type names by extension for one read. The subfolder search uses it too (search.rs).
pub fn entry_from(data: &WIN32_FIND_DATAW, types: &mut Types) -> Option<Entry> {
    let len = data.cFileName.iter().position(|&c| c == 0).unwrap_or(data.cFileName.len());
    let text = &mut types.name;
    text.clear();
    text.extend(char::decode_utf16(data.cFileName[..len].iter().copied()).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)));
    if text == "." || text == ".." {
        return None;
    }
    let name: Arc<str> = Arc::from(text.as_str());
    let lower = lower_of(&name);
    let attrs = data.dwFileAttributes;
    // Hidden files and protected operating-system files are listed too; the tab decides whether
    // to show them (app.rs, `Tab::rebuild_view`), so switching them on needs no new read.
    let is_dir = attrs & ATTR_DIRECTORY != 0;
    let about = types.of(&lower, is_dir);
    Some(Entry {
        lower,
        name,
        kind: if is_dir { EntryKind::Folder } else { EntryKind::File },
        size: if is_dir { 0 } else { ((data.nFileSizeHigh as u64) << 32) | data.nFileSizeLow as u64 },
        modified: ((data.ftLastWriteTime.dwHighDateTime as u64) << 32) | data.ftLastWriteTime.dwLowDateTime as u64,
        created: ((data.ftCreationTime.dwHighDateTime as u64) << 32) | data.ftCreationTime.dwLowDateTime as u64,
        attributes: attrs,
        about,
        rare: None,
    })
}

/// "This PC": the drives as entries.
fn this_pc() -> Folder {
    drives_folder(read_drives())
}

/// "This PC" made from a drive list that was already read (when drives come and go, app.rs
/// updates an open This PC with the new list instead of reading the drives a second time).
pub fn drives_folder(drives: Vec<Drive>) -> Folder {
    let entries = drives
        .into_iter()
        .map(|d| Entry {
            lower: d.name.to_lowercase().into(),
            name: d.name.into(),
            kind: EntryKind::Drive,
            size: d.total,
            modified: 0,
            created: 0,
            attributes: ATTR_DIRECTORY,
            about: FileType::new("", Arc::from(d.kind_name)),
            rare: Rare::new(Some(d.root), d.free),
        })
        .collect();
    Folder { path: String::new(), entries, ..Default::default() }
}

/// How long the drive list waits for a slow drive (a sleeping network share, a DVD drive spinning
/// up) before showing it without its label and sizes.
const DRIVE_WAIT: Duration = Duration::from_millis(1500);

/// All drives with their names and space. Asking a drive for its label and size can be slow (network
/// drives, sleeping discs), so every drive is asked at the same time on its own little thread, and a
/// drive that hasn't answered within DRIVE_WAIT is listed without them. Call this from a background
/// thread (app.rs does).
pub fn read_drives() -> Vec<Drive> {
    // SAFETY: no arguments; returns a bit mask.
    let mask = unsafe { GetLogicalDrives() };
    let mut drives: Vec<Drive> = (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| {
            let letter = (b'A' + i) as char;
            let root = format!("{letter}:\\");
            let root_w = wide(&root);
            // SAFETY: `root_w` is NUL-terminated and outlives the call. This one is always quick.
            let kind_name = match unsafe { GetDriveTypeW(PCWSTR(root_w.as_ptr())) } {
                2 => "Removable Disk",
                4 => "Network Drive",
                5 => "CD Drive",
                6 => "RAM Disk",
                _ => "Local Disk",
            };
            Drive { name: format!("{kind_name} ({letter}:)"), root, kind_name, total: 0, free: 0, ready: false, ejectable: false }
        })
        .collect();

    let (tx, rx) = channel();
    let mut answered = vec![false; drives.len()];
    for (i, d) in drives.iter().enumerate() {
        // A drive still being asked from before (a network drive that's away) isn't asked again:
        // this read waits for that answer instead.
        let _ = ask_drive(i, &d.root, &tx);
    }
    drop(tx);
    let deadline = Instant::now() + DRIVE_WAIT;
    // Ends when every drive has answered (all senders gone) or the time is up.
    while let Ok((i, info)) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        answered[i] = true;
        let (Some(d), Some((label, total, free))) = (drives.get_mut(i), info) else { continue };
        if !label.is_empty() {
            d.name = format!("{label} ({})", &d.root[..2]);
        }
        (d.total, d.free, d.ready) = (total, free, true);
    }
    for d in &mut drives {
        d.ejectable = crate::sidebar::eject::can_eject(&d.root, d.kind_name, d.ready);
    }
    // A drive that didn't answer in time keeps the name it had when it last did.
    let known = drives_known();
    for (d, _) in drives.iter_mut().zip(&answered).filter(|(_, a)| !**a) {
        if let Some((label, ..)) = known.get(&d.root).filter(|(l, ..)| !l.is_empty()) {
            d.name = format!("{label} ({})", &d.root[..2]);
        }
    }
    drives
}

/// The drives being asked for their details right now (their threads may be stuck on a network
/// drive that's away), each with when it was asked and the reads waiting for its answer, and each
/// drive's last answer.
type DriveAnswer = (usize, Option<(String, u64, u64)>);
type DriveWaiters = (Instant, Vec<(usize, Sender<DriveAnswer>)>);
static DRIVES_ASKED: Mutex<Option<HashMap<String, DriveWaiters>>> = Mutex::new(None);
static DRIVES_KNOWN: Mutex<Option<HashMap<String, (String, u64, u64)>>> = Mutex::new(None);

fn drives_known() -> HashMap<String, (String, u64, u64)> {
    DRIVES_KNOWN.lock().map(|m| m.clone().unwrap_or_default()).unwrap_or_default()
}

/// Asks drive `root` for its details on a thread of its own, which sends them as (i, details).
/// False when it's still being asked from before (or no thread can be had): it isn't asked twice,
/// but this read gets the answer too when it comes - unless it was asked longer ago than a read
/// waits (it hangs: a network drive that's away), so this read isn't held up by it as well.
fn ask_drive(i: usize, root: &str, tx: &Sender<DriveAnswer>) -> bool {
    {
        let Ok(mut asked) = DRIVES_ASKED.lock() else { return false };
        let asked = asked.get_or_insert_with(Default::default);
        if let Some((since, waiting)) = asked.get_mut(root) {
            if since.elapsed() < DRIVE_WAIT {
                waiting.push((i, tx.clone()));
            }
            return false;
        }
        asked.insert(root.to_string(), (Instant::now(), vec![(i, tx.clone())]));
    }
    let r = root.to_string();
    let started = std::thread::Builder::new().name("drive info".into()).spawn(move || {
        let info = volume_info(&r);
        if let (Ok(mut known), Some(info)) = (DRIVES_KNOWN.lock(), &info) {
            known.get_or_insert_with(Default::default).insert(r.clone(), info.clone());
        }
        let waiting = DRIVES_ASKED.lock().ok().and_then(|mut a| a.get_or_insert_with(Default::default).remove(&r)).map(|(_, w)| w).unwrap_or_default();
        for (i, tx) in waiting {
            let _ = tx.send((i, info.clone()));
        }
    });
    if started.is_err() {
        if let Ok(mut asked) = DRIVES_ASKED.lock() {
            asked.get_or_insert_with(Default::default).remove(root);
        }
        return false;
    }
    true
}

/// For tests: drive roots that take this long to answer.
#[cfg(test)]
static SLOW_DRIVE: Mutex<Vec<(String, std::time::Duration)>> = Mutex::new(Vec::new());

/// A drive's label, total and free bytes - or None when it isn't ready (an empty DVD drive).
fn volume_info(root: &str) -> Option<(String, u64, u64)> {
    #[cfg(test)]
    {
        let slow = SLOW_DRIVE.lock().unwrap().iter().find(|(r, _)| r == root).cloned();
        if let Some((r, wait)) = slow {
            std::thread::sleep(wait);
            return Some((format!("label of {r}"), 1, 1));
        }
    }
    let root_w = wide(root);
    let mut label = [0u16; 261];
    // SAFETY: `root_w` outlives the call; `label` is a writable buffer of the given length.
    unsafe { GetVolumeInformationW(PCWSTR(root_w.as_ptr()), Some(&mut label), None, None, None, None) }.ok()?;
    let len = label.iter().position(|&c| c == 0).unwrap_or(0);
    let (mut free, mut total) = (0u64, 0u64);
    // SAFETY: valid out-pointers for the two numbers we ask for.
    let _ = unsafe { GetDiskFreeSpaceExW(PCWSTR(root_w.as_ptr()), Some(&mut free), Some(&mut total), None) };
    Some((String::from_utf16_lossy(&label[..len]), total, free))
}

fn space_for(path: &str) -> Option<Space> {
    let w = wide_path(path);
    let mut free = 0u64;
    // SAFETY: `w` is NUL-terminated and outlives the call; valid out-pointer.
    unsafe { GetDiskFreeSpaceExW(PCWSTR(w.as_ptr()), Some(&mut free), None, None) }.ok()?;
    let drive = if path.as_bytes().get(1) == Some(&b':') { path[..2].to_uppercase() } else { root_of(path) };
    Some(Space { drive, free })
}

/// The root of a UNC path ("\\server\share"), or the path itself.
fn root_of(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("\\\\") {
        let parts: Vec<&str> = rest.splitn(3, '\\').collect();
        if parts.len() >= 2 {
            return format!("\\\\{}\\{}", parts[0], parts[1]);
        }
    }
    path.to_string()
}

fn is_dir(path: &str) -> bool {
    let w = wide_path(path);
    // SAFETY: `w` is NUL-terminated and outlives the call.
    let attrs = unsafe { GetFileAttributesW(PCWSTR(w.as_ptr())) };
    attrs != INVALID_FILE_ATTRIBUTES && attrs & ATTR_DIRECTORY != 0
}

pub(crate) fn is_file(path: &str) -> bool {
    let w = wide_path(path);
    // SAFETY: `w` is NUL-terminated and outlives the call.
    let attrs = unsafe { GetFileAttributesW(PCWSTR(w.as_ptr())) };
    attrs != INVALID_FILE_ATTRIBUTES && attrs & ATTR_DIRECTORY == 0
}

/// Turns a Windows error into a sentence a person understands.
pub(crate) fn explain(code: u32, system: &str) -> String {
    match code & 0xFFFF {
        5 => "You don't have permission to open this folder.".into(),
        2 | 3 => "This folder doesn't exist.".into(),
        21 => "The drive isn't ready. Is there a disc or card in it?".into(),
        // (Path not found on the network, no network, name gone, network unreachable, semaphore
        // timeout, network not there...)
        51 | 53 | 59 | 64 | 67 | 121 | 1222 | 1231 | 1232 => NETWORK_GONE.into(),
        206 => "The path is too long.".into(),
        267 => NOT_A_FOLDER.into(),
        1392 => "The disk is damaged or unreadable.".into(),
        _ => {
            let s = system.trim();
            if s.is_empty() {
                format!("Failed to open this folder (error {}).", code & 0xFFFF)
            } else {
                format!("Failed to open this folder: {s}")
            }
        }
    }
}

// ---------------------------------------------------------------- sorting

/// A name in lower case, made ready to compare the way Explorer does: "file2" before "file10", and
/// letters by the user's language rather than by their code ("\u{e4} umlaut" among the a's, before
/// "item"). By Windows' sort key for the name (CompareStringEx's order), or, where Windows can't give
/// keys that order names like that, accented Latin letters counted as their base letter. Names that
/// still tie go by their text, so the order is always the same.
///
/// For short lists (`sort_by_cached_key`); a folder's entries have theirs all together ([`Names`]).
#[derive(PartialEq, Eq)]
pub struct NaturalKey {
    key: Vec<u8>,
    name: String,
}

pub fn natural_key(lower: &str) -> NaturalKey {
    let mut key = Vec::new();
    KeyMaker::new(windows_keys()).add(lower, &mut key);
    NaturalKey { key, name: lower.to_string() }
}

impl Ord for NaturalKey {
    fn cmp(&self, other: &NaturalKey) -> Ordering {
        key_cmp(&self.key, &other.key, windows_keys()).then_with(|| natural_cmp_bytes(self.name.as_bytes(), other.name.as_bytes(), false))
    }
}

impl PartialOrd for NaturalKey {
    fn partial_cmp(&self, other: &NaturalKey) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Two lower-case names compared by their [`natural_key`]s.
#[cfg(test)]
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    natural_key(a).cmp(&natural_key(b))
}

/// A list this long is sorted by several threads at once; a shorter one takes a few milliseconds
/// anyway.
const SPREAD_FROM: usize = 5_000;
/// At most this many threads for one sort.
const SPREAD_OVER: usize = 8;

fn sort_threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get()).min(SPREAD_OVER)
}

/// Sorts a list of entry indices, a long one with several threads: each sorts a part, and the
/// sort at the end only has to join them. `cmp` must tell any two items apart the same way each time.
fn sort_spread(view: &mut [u32], cmp: impl Fn(u32, u32) -> Ordering + Sync) {
    // (In order already, as many folders come from the disk. Found out at the first item that isn't.)
    if view.is_sorted_by(|&x, &y| cmp(x, y).is_le()) {
        return;
    }
    let threads = sort_threads();
    if view.len() < SPREAD_FROM || threads < 2 {
        view.sort_unstable_by(|&x, &y| cmp(x, y));
        return;
    }
    let part = view.len().div_ceil(threads);
    let cmp = &cmp;
    std::thread::scope(|s| {
        for rows in view.chunks_mut(part) {
            // (No thread to be had: that part is sorted below with the rest.)
            let _ = std::thread::Builder::new().spawn_scoped(s, move || rows.sort_unstable_by(|&x, &y| cmp(x, y)));
        }
    });
    // (The standard stable sort finds parts already in order and merges them.)
    view.sort_by(|&x, &y| cmp(x, y));
}

fn key_cmp(ka: &[u8], kb: &[u8], windows: bool) -> Ordering {
    if windows { ka.cmp(kb) } else { natural_cmp_bytes(ka, kb, false) }
}

/// The sort keys of a listing's names, one after the other in a few big buffers (one per thread
/// that worked them out): most lists' keys take more memory than the names, so they are there only
/// while they are needed.
#[derive(Clone, Debug, Default)]
struct SortKeys {
    parts: Vec<Vec<u8>>,
    /// Where each entry's key is, by entry index (an empty key for one that has none).
    spots: Vec<Spot>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Spot {
    part: u32,
    start: u32,
    end: u32,
}

impl SortKeys {
    fn of(&self, entry: u32) -> &[u8] {
        let at = self.spots[entry as usize];
        self.parts.get(at.part as usize).map_or(&[], |p| &p[at.start as usize..at.end as usize])
    }

    /// Works out the keys of `rows` (entry indexes): a long list with several threads.
    fn add(&mut self, entries: &[Entry], rows: &[u32]) {
        self.spots.resize(entries.len(), Spot::default());
        if rows.is_empty() {
            return;
        }
        let windows = windows_keys();
        let threads = if rows.len() < SPREAD_FROM { 1 } else { sort_threads() };
        let part = rows.len().div_ceil(threads);
        let made: Vec<(Vec<u8>, Vec<u32>)> = if threads == 1 {
            vec![flat_keys(entries, rows, windows)]
        } else {
            std::thread::scope(|s| {
                let running: Vec<_> = rows
                    .chunks(part)
                    .map(|rows| (rows, std::thread::Builder::new().spawn_scoped(s, move || flat_keys(entries, rows, windows)).ok()))
                    .collect();
                // (No thread to be had: that part is worked out here.)
                running.into_iter().map(|(rows, thread)| thread.and_then(|t| t.join().ok()).unwrap_or_else(|| flat_keys(entries, rows, windows))).collect()
            })
        };
        for (rows, (bytes, ends)) in rows.chunks(part).zip(made) {
            let mut start = 0;
            for (&i, end) in rows.iter().zip(ends) {
                self.spots[i as usize] = Spot { part: self.parts.len() as u32, start, end };
                start = end;
            }
            self.parts.push(bytes);
        }
    }
}

/// The sort keys of `rows` in one buffer, and where each ends in it.
fn flat_keys(entries: &[Entry], rows: &[u32], windows: bool) -> (Vec<u8>, Vec<u32>) {
    let letters: usize = rows.iter().map(|&i| entries[i as usize].lower.len()).sum();
    // (About what they take: two bytes a letter, and a few around them.)
    let mut bytes = Vec::with_capacity(letters * 2 + rows.len() * 8);
    let mut ends = Vec::with_capacity(rows.len());
    let mut maker = KeyMaker::new(windows);
    for &i in rows {
        maker.add(&entries[i as usize].lower, &mut bytes);
        ends.push(bytes.len() as u32);
    }
    (bytes, ends)
}

/// The place of each of a listing's entries when they go A to Z ([`name_order`]): all that a sort by
/// any column needs to know about the names. Kept with the listing it is of ([`Folder::names`]), so
/// a click on a column compares numbers instead of names.
#[derive(Clone, Debug, Default)]
pub struct Names {
    /// By entry index; no two the same.
    places: Vec<u32>,
    /// The keys they were worked out from, kept only while a search still finds more ([`Names::grow`]).
    keys: Option<SortKeys>,
}

impl Names {
    /// For all of `entries`.
    pub fn of(entries: &[Entry]) -> Names {
        let mut names = Names::default();
        names.grow(entries, false);
        names
    }

    /// Items were added at the end of `entries`, and those before are the same as when this was
    /// worked out. `more`: there may be more to come, so what makes that quick is kept.
    pub fn grow(&mut self, entries: &[Entry], more: bool) {
        let mut keys = self.keys.take().filter(|_| self.places.len() <= entries.len());
        let before = if keys.is_some() { self.places.len() } else { 0 };
        let mut added: Vec<u32> = (before as u32..entries.len() as u32).collect();
        let all = keys.get_or_insert_with(SortKeys::default);
        all.add(entries, &added);
        let all = &*all;
        let cmp = |x: u32, y: u32| by_name(entries, all, x, y);
        sort_spread(&mut added, cmp);
        let rows = if before == 0 {
            added
        } else {
            let mut rows = vec![0; before];
            for (i, &place) in self.places.iter().enumerate() {
                rows[place as usize] = i as u32;
            }
            rows.append(&mut added);
            // (Two parts that are in order: they are only joined.)
            rows.sort_by(|&x, &y| cmp(x, y));
            rows
        };
        self.places = places_of(entries.len(), &rows);
        self.keys = keys.filter(|_| more);
    }

    /// Whether it is of `entries` as they are now, as far as their number says. (Whoever changes
    /// them drops it: `Tab::rebuild_view`.)
    fn fits(&self, entries: &[Entry]) -> bool {
        self.places.len() == entries.len()
    }

    fn order<'a>(&'a self, entries: &'a [Entry]) -> NameOrder<'a> {
        NameOrder { entries, places: (&self.places[..]).into() }
    }
}

/// Entry index -> place in `rows` (u32::MAX for an entry that isn't in it).
fn places_of(entries: usize, rows: &[u32]) -> Vec<u32> {
    let mut places = vec![u32::MAX; entries];
    for (place, &i) in rows.iter().enumerate() {
        places[i as usize] = place as u32;
    }
    places
}

/// A to Z the way people count, then capitals, then (search results with the same name) by folder,
/// then as they came.
fn by_name(entries: &[Entry], keys: &SortKeys, x: u32, y: u32) -> Ordering {
    let (a, b) = (&entries[x as usize], &entries[y as usize]);
    key_cmp(keys.of(x), keys.of(y), windows_keys())
        .then_with(|| natural_cmp_bytes(a.lower.as_bytes(), b.lower.as_bytes(), false))
        .then_with(|| a.name.cmp(&b.name))
        .then_with(|| natural_cmp_ignore_case(result_folder(a), result_folder(b)))
        .then_with(|| x.cmp(&y))
}

/// The names of a listing's entries for one sort ([`names_for`]).
pub struct NameOrder<'a> {
    pub entries: &'a [Entry],
    places: std::borrow::Cow<'a, [u32]>,
}

impl NameOrder<'_> {
    /// The names alone, capitals or not: Equal for the same name in two folders.
    pub fn cmp(&self, x: u32, y: u32) -> Ordering {
        if self.entries[x as usize].lower == self.entries[y as usize].lower {
            return Ordering::Equal;
        }
        self.name_order(x, y)
    }

    /// Which of entries `x` and `y` goes first, A to Z: never Equal for two different ones.
    pub fn name_order(&self, x: u32, y: u32) -> Ordering {
        self.places[x as usize].cmp(&self.places[y as usize])
    }
}

/// What a sort of `view` needs to know about the names of `entries`: from `kept` (worked out, and
/// left there for the next sort, if it isn't there yet) - or, for a few of many entries, of those only.
pub fn names_for<'a>(entries: &'a [Entry], view: &[u32], kept: &'a mut Option<Names>) -> NameOrder<'a> {
    if !kept.as_ref().is_some_and(|n| n.fits(entries)) {
        *kept = None;
        if view.len() < entries.len() / 4 {
            let mut keys = SortKeys::default();
            keys.add(entries, view);
            let mut rows = view.to_vec();
            sort_spread(&mut rows, |x, y| by_name(entries, &keys, x, y));
            return NameOrder { entries, places: places_of(entries.len(), &rows).into() };
        }
    }
    kept.get_or_insert_with(|| Names::of(entries)).order(entries)
}

/// Whether this Windows gives sort keys that order names as Explorer does (Wine may not): asked
/// once, so one way of ordering is used throughout.
fn windows_keys() -> bool {
    static WORK: OnceLock<bool> = OnceLock::new();
    *WORK.get_or_init(|| {
        let ordered = |names: &[&str]| {
            let mut maker = KeyMaker::new(true);
            let keys: Vec<Vec<u8>> = names
                .iter()
                .map(|n| {
                    let mut key = Vec::new();
                    maker.add(n, &mut key);
                    key
                })
                .collect();
            keys.windows(2).all(|w| w[0] < w[1])
        };
        ordered(&["a", "\u{e4}", "b"]) && ordered(&["\u{e4} umlaut", "item"]) && ordered(&["file2", "file10", "filea"])
    })
}

/// Works out names' sort keys, with the same two buffers for all of them.
struct KeyMaker {
    windows: bool,
    name: Vec<u16>,
    key: Vec<u16>,
}

impl KeyMaker {
    fn new(windows: bool) -> KeyMaker {
        // (Room for the key of nearly any name; `add` makes more for one that needs it.)
        KeyMaker { windows, name: Vec::new(), key: vec![0; if windows { 1024 } else { 0 }] }
    }

    /// Puts the sort key of `name` (in lower case) at the end of `out`: Windows' for the user's
    /// language, case ignored and numbers by their value (the order CompareStringEx gives with
    /// LINGUISTIC_IGNORECASE | SORT_DIGITSASNUMBERS), or nothing if Windows says no; or else the
    /// name [`folded`].
    fn add(&mut self, name: &str, out: &mut Vec<u8>) {
        if !self.windows {
            out.extend_from_slice(folded(name).as_bytes());
            return;
        }
        self.name.clear();
        self.name.extend(name.encode_utf16());
        if self.name.is_empty() {
            return;
        }
        let flags = LCMAP_SORTKEY | LINGUISTIC_IGNORECASE.0 | SORT_DIGITSASNUMBERS.0;
        loop {
            // SAFETY: both buffers live through the call. A sort key's length is in bytes, the
            // buffer's too: windows-rs passes its length in u16s, half of what there is.
            let wrote = unsafe { LCMapStringEx(PCWSTR::null(), flags, &self.name, Some(&mut self.key), None, None, LPARAM(0)) };
            if wrote > 0 && wrote as usize <= self.key.len() {
                // SAFETY: Windows wrote that many bytes at the start of `key`, which is twice as long.
                out.extend_from_slice(unsafe { std::slice::from_raw_parts(self.key.as_ptr().cast::<u8>(), wrote as usize) });
                return;
            }
            // SAFETY: as above; without a buffer it only says how long the key is.
            let long = unsafe { LCMapStringEx(PCWSTR::null(), flags, &self.name, None, None, None, LPARAM(0)) };
            if long <= 0 || long as usize <= self.key.len() {
                return;
            }
            self.key.resize(long as usize, 0);
        }
    }
}

/// `name` (lower case) with accented Latin letters as their base letter ("\u{e4}" as "a", "\u{df}"
/// as "ss"), for comparing with natural_cmp_bytes where Windows' sort keys can't be had.
fn folded(name: &str) -> String {
    // U+00C0 to U+00FF, then U+0100 to U+017F, a letter each; '.' leaves the letter as it is.
    const LATIN1: &str = "aaaaaa.ceeeeiiiidnooooo.ouuuuy..aaaaaa.ceeeeiiiidnooooo.ouuuuy.y";
    const EXTENDED_A: &str =
        "aaaaaaccccccccddddeeeeeeeeeegggggggghhhhiiiiiiiiii..jjkkkllllllllllnnnnnnnnnoooooo..rrrrrrssssssssttttttuuuuuuuuuuuuwwyyyzzzzzzs";
    const _: () = assert!(LATIN1.len() == 64 && EXTENDED_A.len() == 128);
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        let two = match c {
            '\u{c6}' | '\u{e6}' => "ae",
            '\u{152}' | '\u{153}' => "oe",
            '\u{132}' | '\u{133}' => "ij",
            '\u{df}' => "ss",
            _ => "",
        };
        let one = match c as u32 {
            n @ 0xC0..=0xFF => LATIN1.as_bytes()[n as usize - 0xC0],
            n @ 0x100..=0x17F => EXTENDED_A.as_bytes()[n as usize - 0x100],
            _ => b'.',
        };
        if !two.is_empty() {
            out.push_str(two);
        } else if one != b'.' {
            out.push(one as char);
        } else {
            out.push(c);
        }
    }
    out
}

/// The same for text that isn't lower case yet (A-Z count as a-z), without making copies: the
/// folders of search results are compared this way many thousand times while sorting.
fn natural_cmp_ignore_case(a: &str, b: &str) -> Ordering {
    natural_cmp_bytes(a.as_bytes(), b.as_bytes(), true)
}

/// `fold`: compare A-Z as a-z.
fn natural_cmp_bytes(a: &[u8], b: &[u8], fold: bool) -> Ordering {
    let byte = |s: &[u8], k: usize| if fold { s[k].to_ascii_lowercase() } else { s[k] };
    let (mut i, mut j) = (0, 0);
    let mut zeros_tiebreak = Ordering::Equal;
    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            // Compare the whole run of digits as a number: skip leading zeros, then the longer run
            // is the bigger number, and equal lengths compare digit by digit.
            let (za, zb) = (i, j);
            while i < a.len() && a[i] == b'0' {
                i += 1;
            }
            while j < b.len() && b[j] == b'0' {
                j += 1;
            }
            let (sa, sb) = (i, j);
            while i < a.len() && a[i].is_ascii_digit() {
                i += 1;
            }
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            let ord = (i - sa).cmp(&(j - sb)).then_with(|| a[sa..i].cmp(&b[sb..j]));
            if ord != Ordering::Equal {
                return ord;
            }
            if zeros_tiebreak == Ordering::Equal {
                // "01" and "1" are the same number; the one with fewer zeros goes first.
                zeros_tiebreak = (sa - za).cmp(&(sb - zb));
            }
        } else {
            let (x, y) = (byte(a, i), byte(b, j));
            if x != y {
                return x.cmp(&y);
            }
            i += 1;
            j += 1;
        }
    }
    (a.len() - i).cmp(&(b.len() - j)).then(zeros_tiebreak)
}

/// Sorts `view` (entry indexes; `names` is of the same entries): folders and drives first (unless
/// `folders_first` is off: the "FoldersFirst" setting), then by the column. Items that tie (all
/// folders when sorting by size, say) stay in A-to-Z order whichever way the column is sorted, like
/// in Explorer; search results with the same name then go by their folder.
pub fn sort_view(names: &NameOrder, view: &mut [u32], by: Sorting) {
    let entries = names.entries;
    let after_folders = |e: &Entry| by.folders_first && !e.is_container();
    if by.key == SortKey::Folder {
        sort_spread(view, |x, y| {
            let (a, b) = (&entries[x as usize], &entries[y as usize]);
            let folders = natural_cmp_ignore_case(result_folder(a), result_folder(b));
            after_folders(a)
                .cmp(&after_folders(b))
                .then(if by.descending { folders.reverse() } else { folders })
                .then_with(|| names.name_order(x, y))
        });
        return;
    }
    // Every other column goes by a number: those are put side by side and sorted, without going
    // back to the entries for each compare.
    let types = if by.key == SortKey::Type { type_places(entries, view) } else { HashMap::new() };
    let mut keyed: Vec<(bool, u64, u32, u32)> = view
        .iter()
        .map(|&i| {
            let e = &entries[i as usize];
            let place = names.places[i as usize];
            let value = match by.key {
                SortKey::Name => u64::from(place),
                SortKey::Date => e.modified,
                SortKey::Created => e.created,
                SortKey::Type => types.get(&Arc::as_ptr(e.type_name()).cast()).copied().unwrap_or(0),
                SortKey::Size => e.size,
                // (Image dimensions and Duration aren't in the entries: `sort_view_by` sorts by them, with
                // what media.rs has read. Without them, A to Z.)
                SortKey::Folder | SortKey::Dimensions | SortKey::Length => return (after_folders(e), 0, place, i),
            };
            (after_folders(e), if by.descending { !value } else { value }, place, i)
        })
        .collect();
    keyed.sort_unstable();
    for (slot, (.., i)) in view.iter_mut().zip(keyed) {
        *slot = i;
    }
}

/// The type names in `view` numbered A to Z, by their Arc's address (the entries of one type share
/// one). Texts that are the same but for capitals have the same number.
fn type_places(entries: &[Entry], view: &[u32]) -> HashMap<*const u8, u64> {
    let mut places: HashMap<*const u8, u64> = HashMap::new();
    let mut kinds: Vec<&Arc<str>> = Vec::new();
    for &i in view {
        let kind = entries[i as usize].type_name();
        places.entry(Arc::as_ptr(kind).cast()).or_insert_with(|| {
            kinds.push(kind);
            0
        });
    }
    kinds.sort_by(|a, b| cmp_ignore_case(a, b));
    let mut place = 0;
    for (n, &kind) in kinds.iter().enumerate() {
        place += u64::from(n > 0 && cmp_ignore_case(kinds[n - 1], kind).is_ne());
        places.insert(Arc::as_ptr(kind).cast(), place);
    }
    places
}

/// Sorts `view` like [`sort_view`], by a value only some entries have (Image dimensions and Duration,
/// which media.rs reads in the background): `values` holds each entry's, by its index. Items without
/// one go last whichever way the column is sorted; ties stay A to Z.
pub fn sort_view_by<K: Ord + Sync>(names: &NameOrder, view: &mut [u32], descending: bool, folders_first: bool, values: &[Option<K>]) {
    let entries = names.entries;
    sort_spread(view, |x, y| {
        let (a, b) = (&entries[x as usize], &entries[y as usize]);
        if folders_first {
            let group = b.is_container().cmp(&a.is_container());
            if group != Ordering::Equal {
                return group;
            }
        }
        match (values.get(x as usize).and_then(Option::as_ref), values.get(y as usize).and_then(Option::as_ref)) {
            (Some(p), Some(q)) => (if descending { q.cmp(p) } else { p.cmp(q) }).then_with(|| names.name_order(x, y)),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => names.name_order(x, y),
        }
    });
}

/// A to Z the way people count, then capitals, then (search results with the same name) by folder.
/// (What [`Names`] goes by; the tests check one against the other.)
#[cfg(test)]
fn name_order(a: &Entry, b: &Entry) -> Ordering {
    natural_cmp(&a.lower, &b.lower).then_with(|| a.name.cmp(&b.name)).then_with(|| natural_cmp_ignore_case(result_folder(a), result_folder(b)))
}

/// The folder a search result is in (its full path without the name); "" for everything else.
pub fn result_folder(e: &Entry) -> &str {
    match e.target() {
        Some(t) if e.kind != EntryKind::Drive => t.rfind('\\').map_or("", |i| &t[..i]),
        _ => "",
    }
}

fn cmp_ignore_case(a: &str, b: &str) -> Ordering {
    a.chars().flat_map(char::to_lowercase).cmp(b.chars().flat_map(char::to_lowercase))
}

// ---------------------------------------------------------------- formatting

/// One of the user's number settings (the thousands or the decimal separator), asked once.
fn locale_text(cell: &'static OnceLock<String>, what: u32, fallback: &str) -> &'static str {
    cell.get_or_init(|| {
        let mut buf = [0u16; 8];
        // SAFETY: `buf` is writable and its length passed; a null locale name means the user's own.
        let len = unsafe { GetLocaleInfoEx(PCWSTR::null(), what, Some(&mut buf)) };
        if len > 1 { String::from_utf16_lossy(&buf[..len as usize - 1]) } else { fallback.to_string() }
    })
}

/// The digits of a whole number with `sep` between the thousands.
fn group_digits(digits: &str, sep: &str) -> String {
    let mut out = String::with_capacity(digits.len() + 4);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push_str(sep);
        }
        out.push(c);
    }
    out
}

/// A count with the user's thousands separator: "10,000" (or "10.000", "10 000"...).
pub fn format_count(n: usize) -> String {
    static SEPARATOR: OnceLock<String> = OnceLock::new();
    group_digits(&n.to_string(), locale_text(&SEPARATOR, LOCALE_STHOUSAND, ","))
}

/// A number with `decimals` places, written the user's way ("1,023.9", or "1.023,9" in Germany),
/// like "1,023.9" with one decimal.
fn format_number(v: f64, decimals: usize) -> String {
    static THOUSANDS: OnceLock<String> = OnceLock::new();
    static DECIMAL: OnceLock<String> = OnceLock::new();
    number_with(v, decimals, locale_text(&THOUSANDS, LOCALE_STHOUSAND, ","), locale_text(&DECIMAL, LOCALE_SDECIMAL, "."))
}

fn number_with(v: f64, decimals: usize, thousands: &str, decimal: &str) -> String {
    let text = format!("{:.*}", decimals, v.max(0.0));
    let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
    let mut out = group_digits(whole, thousands);
    if !fraction.is_empty() {
        out.push_str(decimal);
        out.push_str(fraction);
    }
    out
}

/// A size in the automatic style ("auto"): "512 B", "13 KB" (rounded up, like Explorer), "3.1 MB",
/// "41.7 GB", "1.82 TB". A size that would round to 1,024 of a unit is shown in the next one
/// ("1.0 GB", not "1,024.0 MB").
pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let b = bytes as f64;
    // Rounded the way they're shown, to pick the unit.
    let kb = (b / KB).ceil();
    let mb = (b / (KB * KB) * 10.0).round() / 10.0;
    let gb = (b / (KB * KB * KB) * 10.0).round() / 10.0;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if kb < KB {
        format!("{} KB", format_number(kb, 0))
    } else if mb < KB {
        format!("{} MB", format_number(b / (KB * KB), 1))
    } else if gb < KB {
        format!("{} GB", format_number(b / (KB * KB * KB), 1))
    } else {
        format!("{} TB", format_number(b / (KB * KB * KB * KB), 2))
    }
}

/// A file's size in the chosen style ("SizeFormat"): automatic, or always in KB like File
/// Explorer ("3,172 KB"; anything under 1 KB but empty is "1 KB").
pub fn format_size_as(bytes: u64, style: SizeFormat) -> String {
    match style {
        SizeFormat::Auto => format_size(bytes),
        SizeFormat::Kb => format!("{} KB", format_number((bytes as f64 / 1024.0).ceil(), 0)),
    }
}

/// A FILETIME as the user's short date and time ("08/10/2026 14:32"), in local time.
pub fn format_date(filetime: u64) -> String {
    format_date_as(filetime, DateFormat::Default)
}

/// A FILETIME in the chosen style ("DateFormat"), in local time:
/// - default: Windows' short date and time, "08/10/2026 14:32";
/// - relative: "Just now", "5 min ago", "Today, 3:02 PM", "Yesterday, 3:02 PM", "Monday, 3:02 PM"
///   within the last week, then the short date;
/// - iso: "2026-10-08 14:32".
pub fn format_date_as(filetime: u64, style: DateFormat) -> String {
    if filetime == 0 {
        return String::new();
    }
    let Some(local) = local_time(filetime) else { return String::new() };
    match style {
        DateFormat::Iso => format!("{:04}-{:02}-{:02} {:02}:{:02}", local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute),
        DateFormat::Default => format!("{} {}", windows_date(&local, None), windows_time(&local)),
        DateFormat::Relative => {
            // SAFETY: no arguments; returns the time now.
            let now = unsafe { GetSystemTimeAsFileTime() };
            let now = ((now.dwHighDateTime as u64) << 32) | now.dwLowDateTime as u64;
            let Some(today) = local_time(now) else { return windows_date(&local, None) };
            match relative(filetime, now, day_number(&local), day_number(&today)) {
                Relative::JustNow => "Just now".into(),
                Relative::MinutesAgo(n) => format!("{n} min ago"),
                Relative::Today => format!("Today, {}", windows_time(&local)),
                Relative::Yesterday => format!("Yesterday, {}", windows_time(&local)),
                Relative::Weekday => format!("{}, {}", windows_date(&local, Some("dddd")), windows_time(&local)),
                Relative::Date => windows_date(&local, None),
            }
        }
    }
}

/// What a relative date says, worked out from the times (FILETIMEs) and the local days.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Relative {
    JustNow,
    MinutesAgo(u64),
    Today,
    Yesterday,
    /// Its weekday ("Monday"): within the last week.
    Weekday,
    /// Just the date.
    Date,
}

/// Relative dates: under a minute ago "Just now", under an hour "N min
/// ago", then today / yesterday / the weekday for the last week, then the date. A time in the
/// future goes by its day.
fn relative(time: u64, now: u64, day: i64, today: i64) -> Relative {
    const MINUTE: u64 = 60 * 10_000_000;
    if now >= time {
        let ago = now - time;
        if ago < MINUTE {
            return Relative::JustNow;
        }
        if ago < 60 * MINUTE {
            return Relative::MinutesAgo(ago / MINUTE);
        }
    }
    if day == today {
        Relative::Today
    } else if day == today - 1 {
        Relative::Yesterday
    } else if day > today - 7 && day < today {
        Relative::Weekday
    } else {
        Relative::Date
    }
}

/// A FILETIME (UTC) as the local date and time.
fn local_time(filetime: u64) -> Option<SYSTEMTIME> {
    let ft = FILETIME { dwLowDateTime: filetime as u32, dwHighDateTime: (filetime >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    // SAFETY: valid in/out pointers to plain structs.
    let ok = unsafe { FileTimeToSystemTime(&ft, &mut utc).is_ok() && SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_ok() };
    ok.then_some(local)
}

/// Days since 1 March of year 0 for a date: consecutive days get consecutive numbers.
fn day_number(t: &SYSTEMTIME) -> i64 {
    let (y, m, d) = (t.wYear as i64, t.wMonth as i64, t.wDay as i64);
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe
}

/// The date as Windows writes it for the user: the short date, or `format` ("dddd": the weekday).
fn windows_date(t: &SYSTEMTIME, format: Option<&str>) -> String {
    let mut buf = [0u16; 80];
    let format_w = format.map(wide);
    let (flags, pattern) = match &format_w {
        Some(f) => (ENUM_DATE_FORMATS_FLAGS(0), PCWSTR(f.as_ptr())),
        None => (DATE_SHORTDATE, PCWSTR::null()),
    };
    // SAFETY: `t` is a valid SYSTEMTIME; the buffer is writable and its length passed; `format_w`
    // outlives the call.
    let n = unsafe { GetDateFormatEx(PCWSTR::null(), flags, Some(t), pattern, Some(&mut buf), PCWSTR::null()) };
    String::from_utf16_lossy(&buf[..(n.max(1) as usize - 1).min(buf.len())])
}

/// The time as Windows writes it for the user, without seconds ("3:02 PM", "15:02").
fn windows_time(t: &SYSTEMTIME) -> String {
    let mut buf = [0u16; 64];
    // SAFETY: `t` is a valid SYSTEMTIME; the buffer is writable and its length passed.
    let n = unsafe { GetTimeFormatEx(PCWSTR::null(), TIME_NOSECONDS, Some(t), PCWSTR::null(), Some(&mut buf)) };
    String::from_utf16_lossy(&buf[..(n.max(1) as usize - 1).min(buf.len())])
}

// ---------------------------------------------------------------- the filter

/// What the search bar keeps: with `*` or `?` in it, a wildcard
/// pattern for the whole name ("*.pdf", "report-??.txt"); otherwise every word must be somewhere
/// in the name, in any order ("tax 2024" finds "2024 Tax return.pdf"). Capitals don't matter.
/// `tag:red` keeps only the items with that colour tag, `tag:` alone every tagged item (tags.rs),
/// and the rest goes for the name as before: "tag:red invoice".
/// Words in quotes are looked for inside files (search.rs): `"hello world"` in text files,
/// `"hello world" *.md *.txt` only in those kinds of files. With quotes, each `*` or `?` word is a
/// pattern of its own (any of them will do) and the other words are for the name.
/// A few more words, in any capitals, go with all of that:
/// - `size:>10mb`, `size:<500kb`, `size:1gb..5gb` (b, kb, mb, gb; none is bytes; `size:0` is
///   exactly that): files only, as folders have no size here;
/// - `date:today`, `date:yesterday`, `date:2026`, `date:2026-01`, `date:2026-01-31`, and `>` or `<`
///   before a date for after or before it: by Date modified, in local time;
/// - a word or pattern with a minus in front leaves those names out (`-draft`, `-*.tmp`; a minus
///   alone is an ordinary word);
/// - `regex:` and a regular expression for the name (`regex:^img_\d{4}\.jpe?g$`).
///
/// A `size:`, `date:` or `regex:` word that doesn't make sense (`date:2026-13-40`, a pattern still
/// being typed) keeps nothing, as a word no name has; one with nothing after the colon doesn't
/// count yet. These can't clash with a real name, as Windows allows no `:` in names; a name that
/// starts with a minus is found with `*-draft*` or `regex:^-draft`.
#[derive(Clone, Debug)]
pub struct NameFilter {
    name: NameRule,
    tag: Option<crate::tags::TagFilter>,
    /// The words in quotes, in lower case: each must be inside the file.
    inside: Vec<String>,
    /// The words and patterns with a minus in front, in lower case: names with any of them go.
    without: Vec<NameRule>,
    /// The `regex:` patterns: the name must match each.
    regex: Vec<regex_lite::Regex>,
    /// `size:`: files of at least the first and at most the second number of bytes.
    size: Option<(u64, u64)>,
    /// `date:`: changed at or after the first FILETIME and before the second.
    date: Option<(u64, u64)>,
    /// A `size:`, `date:` or `regex:` word that doesn't make sense: nothing is kept.
    broken: bool,
}

/// The filter's part about the name.
#[derive(Clone, Debug, PartialEq, Eq)]
enum NameRule {
    /// Nothing typed: everything shows.
    All,
    Words(Vec<String>),
    /// A wildcard pattern, in lower case.
    Pattern(Vec<char>),
    /// With words in quotes: names matching any of the patterns (all names when there are none),
    /// with every word in them.
    Kinds { patterns: Vec<Vec<char>>, words: Vec<String> },
}

/// The words in quotes (lower case, not empty) and the rest of the text. A quote left open runs to
/// the end, so `"hello wor` already looks for "hello wor" while it's being typed.
pub fn split_quotes(text: &str) -> (Vec<String>, String) {
    let mut inside = Vec::new();
    let mut rest = String::new();
    let mut parts = text.split('"');
    if let Some(first) = parts.next() {
        rest.push_str(first);
    }
    for (n, part) in parts.enumerate() {
        if n % 2 == 0 {
            let p = part.trim();
            if !p.is_empty() {
                inside.push(p.to_string());
            }
        } else {
            rest.push(' ');
            rest.push_str(part);
        }
    }
    (inside, rest)
}

impl NameFilter {
    pub fn new(text: &str) -> NameFilter {
        NameFilter::with_tags(text, crate::tags::shown)
    }

    /// As `new`, with the tags `tags` gives (asked only for a `tag:` word).
    fn with_tags(text: &str, tags: impl FnOnce() -> Arc<crate::tags::Map>) -> NameFilter {
        // `regex:` words first, as typed: lower case would turn `\D` (not a digit) into `\d`.
        let (patterns, text) = take_regex(text.trim());
        let text = text.trim().to_lowercase();
        let (inside, text) = if text.contains('"') { split_quotes(&text) } else { (Vec::new(), text) };
        let (tag, text) = match crate::tags::TagFilter::take(&text, tags) {
            Some((tag, rest)) => (Some(tag), rest),
            None => (None, text),
        };
        let mut broken = false;
        let mut regex = Vec::new();
        for p in patterns {
            match pattern_regex(&p) {
                Some(r) => regex.push(r),
                None => broken = true,
            }
        }
        // The other new words; without any, the text goes on exactly as it was.
        let (mut size, mut date, mut without) = (None, None, Vec::new());
        let mut rest: Vec<&str> = Vec::new();
        let mut taken = false;
        for w in text.split_whitespace() {
            if let Some(v) = w.strip_prefix("size:") {
                taken = true;
                if !v.is_empty() {
                    match size_range(v) {
                        Some(r) => size = Some(narrow(size, r)),
                        None => broken = true,
                    }
                }
            } else if let Some(v) = w.strip_prefix("date:") {
                taken = true;
                if !v.is_empty() {
                    match date_range(v, today) {
                        Some(r) => date = Some(narrow(date, r)),
                        None => broken = true,
                    }
                }
            } else if let Some(v) = w.strip_prefix('-').filter(|v| !v.is_empty()) {
                taken = true;
                without.push(if v.contains(['*', '?']) { NameRule::Pattern(v.chars().collect()) } else { NameRule::Words(vec![v.to_string()]) });
            } else {
                rest.push(w);
            }
        }
        let text = if taken { rest.join(" ") } else { text.trim().to_string() };
        let name = if !inside.is_empty() {
            let (patterns, words): (Vec<&str>, Vec<&str>) = text.split_whitespace().partition(|w| w.contains(['*', '?']));
            NameRule::Kinds { patterns: patterns.iter().map(|p| p.chars().collect()).collect(), words: words.iter().map(|w| w.to_string()).collect() }
        } else if text.is_empty() {
            NameRule::All
        } else if text.contains(['*', '?']) {
            NameRule::Pattern(text.chars().collect())
        } else {
            NameRule::Words(text.split_whitespace().map(str::to_string).collect())
        };
        NameFilter { name, tag, inside, without, regex, size, date, broken }
    }

    /// The words in quotes, to look for inside files (none: only names count).
    pub fn inside(&self) -> &[String] {
        &self.inside
    }

    /// Whether the kinds of files to look inside were named (`*.pdf`): then they're read whatever
    /// is in them.
    pub fn reads_any(&self) -> bool {
        matches!(&self.name, NameRule::Kinds { patterns, .. } if !patterns.is_empty())
    }

    /// Whether a file (by its name in lower case) is one to look inside: one of the kinds asked for
    /// (`*.md`), or else a text file by its name.
    pub fn reads(&self, lower: &str) -> bool {
        if self.inside.is_empty() {
            return false;
        }
        match &self.name {
            NameRule::Kinds { patterns, .. } if !patterns.is_empty() => true, // (the name already matched one)
            _ => {
                let ext = lower.rsplit_once('.').map_or("", |(_, e)| e);
                crate::preview::peek::is_text_file(ext) || ext == "glint"
            }
        }
    }

    /// Whether an item is kept: by its name in lower case and, for a `tag:` filter, by its tag
    /// (`path` gives its full path, asked only then).
    /// `size:` and `date:` words need the item itself: see `keeps_item`.
    pub fn keeps(&self, lower: &str, path: impl FnOnce() -> String) -> bool {
        !self.broken
            && self.name.matches(lower)
            && !self.without.iter().any(|w| w.matches(lower))
            && self.regex.iter().all(|r| r.is_match(lower))
            && self.tag.as_ref().is_none_or(|t| t.keeps(path))
    }

    /// As `keeps`, and by the item's size and date for `size:` and `date:` words.
    pub fn keeps_item(&self, e: &Entry, path: impl FnOnce() -> String) -> bool {
        self.keeps(&e.lower, path) && self.fits(e)
    }

    /// Whether an item's size and date fit the `size:` and `date:` words (all do without them).
    pub fn fits(&self, e: &Entry) -> bool {
        self.size.is_none_or(|(least, most)| !e.is_container() && least <= e.size && e.size <= most)
            && self.date.is_none_or(|(from, to)| e.modified != 0 && from <= e.modified && e.modified < to)
    }
}

impl NameRule {
    /// Whether the words or the pattern keep a name in lower case.
    fn matches(&self, lower: &str) -> bool {
        match self {
            NameRule::All => true,
            NameRule::Words(words) => words.iter().all(|w| lower.contains(w.as_str())),
            NameRule::Pattern(p) => {
                let name: Vec<char> = lower.chars().collect();
                wildcard(p, &name)
            }
            NameRule::Kinds { patterns, words } => {
                let name: Vec<char> = lower.chars().collect();
                (patterns.is_empty() || patterns.iter().any(|p| wildcard(p, &name))) && words.iter().all(|w| lower.contains(w.as_str()))
            }
        }
    }
}

/// Takes the `regex:` words (in any capitals, not in quotes) out of `text`: their patterns, and the
/// rest. Without any, the text comes back as it was.
fn take_regex(text: &str) -> (Vec<String>, String) {
    let mut patterns = Vec::new();
    let mut rest = String::new();
    let mut from = 0;
    for w in text.split_whitespace() {
        let at = w.as_ptr() as usize - text.as_ptr() as usize;
        let outside_quotes = (rest.matches('"').count() + text[from..at].matches('"').count()) % 2 == 0;
        if outside_quotes && w.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("regex:")) {
            patterns.push(w[6..].to_string());
            rest.push_str(&text[from..at]);
            from = at + w.len();
        }
    }
    if patterns.is_empty() {
        return (patterns, text.to_string());
    }
    rest.push_str(&text[from..]);
    patterns.retain(|p| !p.is_empty());
    (patterns, rest)
}

/// A `regex:` pattern made ready: None when it doesn't make sense. Names are matched in lower case,
/// so the pattern is too, but for the letter after a `\` (`\D` isn't `\d`). The limits keep a
/// typed pattern from taking much memory; regex-lite never takes long to match, whatever the pattern.
fn pattern_regex(pattern: &str) -> Option<regex_lite::Regex> {
    let mut lower = String::with_capacity(pattern.len());
    let mut escaped = false;
    for c in pattern.chars() {
        if escaped {
            lower.push(c);
        } else {
            lower.extend(c.to_lowercase());
        }
        escaped = !escaped && c == '\\';
    }
    regex_lite::RegexBuilder::new(&lower).case_insensitive(true).size_limit(1 << 20).nest_limit(64).build().ok()
}

/// Both ranges at once (`size:>1mb size:<5mb`); the first is None for the first word.
fn narrow(old: Option<(u64, u64)>, new: (u64, u64)) -> (u64, u64) {
    old.map_or(new, |(a, b)| (a.max(new.0), b.min(new.1)))
}

/// A number of bytes as typed after `size:`: `10mb`, `1.5gb`, `500` (bytes). None when it isn't one.
fn parse_bytes(text: &str) -> Option<u64> {
    let digits = text.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(text.len());
    let (number, unit) = text.split_at(digits);
    let times: u64 = match unit {
        "" | "b" => 1,
        "kb" => 1 << 10,
        "mb" => 1 << 20,
        "gb" => 1 << 30,
        _ => return None,
    };
    if number.is_empty() || number.starts_with('.') || number.ends_with('.') || number.matches('.').count() > 1 {
        return None;
    }
    if let Ok(n) = number.parse::<u64>() {
        return n.checked_mul(times);
    }
    let bytes = number.parse::<f64>().ok()? * times as f64;
    (bytes.is_finite() && bytes < u64::MAX as f64).then(|| bytes.round() as u64)
}

/// What `size:` keeps, as the least and most bytes: `>10mb`, `<500kb`, `1gb..5gb` (either way
/// round; a side left out has no limit), or exactly `0`.
fn size_range(text: &str) -> Option<(u64, u64)> {
    if let Some(v) = text.strip_prefix('>') {
        return Some((parse_bytes(v)?.checked_add(1)?, u64::MAX));
    }
    if let Some(v) = text.strip_prefix('<') {
        // Below 0 bytes: nothing (an empty range).
        return Some(parse_bytes(v)?.checked_sub(1).map_or((1, 0), |most| (0, most)));
    }
    if let Some((a, b)) = text.split_once("..") {
        let a = if a.is_empty() { 0 } else { parse_bytes(a)? };
        let b = if b.is_empty() { u64::MAX } else { parse_bytes(b)? };
        return Some((a.min(b), a.max(b)));
    }
    let n = parse_bytes(text)?;
    Some((n, n))
}

/// The days of a date as typed after `date:` (`2026`, `2026-01`, `2026-01-31`, `today`,
/// `yesterday`), as day numbers (`day_number`): the first, and the one after the last. `today`
/// gives today's day number, asked only for those two words.
fn date_days(text: &str, today: impl FnOnce() -> Option<i64>) -> Option<(i64, i64)> {
    match text {
        "today" => return today().map(|d| (d, d + 1)),
        "yesterday" => return today().map(|d| (d - 1, d)),
        _ => {}
    }
    let mut parts = text.split('-');
    let number = |part: Option<&str>, most: usize| part.filter(|p| !p.is_empty() && p.len() <= most && p.bytes().all(|b| b.is_ascii_digit())).and_then(|p| p.parse::<u16>().ok());
    let year = number(parts.next(), 4).filter(|y| (1601..=9999).contains(y))?;
    let day = |month: u16, d: u16| day_number(&SYSTEMTIME { wYear: year, wMonth: month, wDay: d, ..Default::default() });
    let Some(month) = parts.next() else { return Some((day(1, 1), day(1, 1) + if leap(year) { 366 } else { 365 })) };
    let month = number(Some(month), 2).filter(|m| (1..=12).contains(m))?;
    let days = [31, if leap(year) { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][month as usize - 1];
    let Some(d) = parts.next() else { return Some((day(month, 1), day(month, 1) + days)) };
    let d = number(Some(d), 2).filter(|d| (1..=days).contains(&i64::from(*d)))?;
    parts.next().is_none().then(|| (day(month, d), day(month, d) + 1))
}

fn leap(year: u16) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// What `date:` keeps, as FILETIMEs: from the first, up to (not with) the second. `>` before a
/// date is after it, `<` before it. `today` gives today's day number (`day_number`).
fn date_range(text: &str, today: impl FnOnce() -> Option<i64>) -> Option<(u64, u64)> {
    if let Some(v) = text.strip_prefix('>') {
        return Some((local_midnight(date_days(v, today)?.1)?, u64::MAX));
    }
    if let Some(v) = text.strip_prefix('<') {
        return Some((0, local_midnight(date_days(v, today)?.0)?));
    }
    let (first, after) = date_days(text, today)?;
    Some((local_midnight(first)?, local_midnight(after)?))
}

/// The start of a day (a `day_number`) in local time, as a FILETIME.
fn local_midnight(day: i64) -> Option<u64> {
    // The other way round from `day_number`.
    let era = day.div_euclid(146_097);
    let doe = day - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    let local = SYSTEMTIME { wYear: u16::try_from(y).ok()?, wMonth: m as u16, wDay: d as u16, ..Default::default() };
    let mut utc = SYSTEMTIME::default();
    let mut ft = FILETIME::default();
    // SAFETY: valid in/out pointers to plain structs.
    unsafe { TzSpecificLocalTimeToSystemTime(None, &local, &mut utc).ok()? };
    unsafe { SystemTimeToFileTime(&utc, &mut ft).ok()? };
    Some(((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64)
}

/// The time now, as a FILETIME.
pub fn now_filetime() -> u64 {
    // SAFETY: no arguments; returns the time now.
    let ft = unsafe { GetSystemTimeAsFileTime() };
    ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64
}

/// Today's `day_number`, in local time.
fn today() -> Option<i64> {
    // SAFETY: no arguments; returns the time now.
    let now = unsafe { GetSystemTimeAsFileTime() };
    local_time(((now.dwHighDateTime as u64) << 32) | now.dwLowDateTime as u64).map(|t| day_number(&t))
}

/// Whether `name` matches the whole pattern: `*` is any run of characters (also none), `?` is one.
/// Goes back at most to the last `*`, so it never takes long, whatever the pattern.
fn wildcard(pattern: &[char], name: &[char]) -> bool {
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == name[n]) {
            p += 1;
            n += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some((p, n));
            p += 1;
        } else if let Some((sp, sn)) = star {
            // The last `*` takes one more character.
            p = sp + 1;
            n = sn + 1;
            star = Some((sp, sn + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
}

// ---------------------------------------------------------------- paths

/// `dir` + `\` + `name`, without doubling the backslash after a drive root.
pub fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('\\') {
        format!("{dir}{name}")
    } else {
        format!("{dir}\\{name}")
    }
}

/// The folder above: "C:\Users\YourName" -> "C:\Users" -> "C:\" -> "" (This PC) -> None.
pub fn parent(path: &str) -> Option<String> {
    if path.is_empty() {
        return None;
    }
    let trimmed = path.trim_end_matches('\\');
    if trimmed.len() <= 2 && trimmed.ends_with(':') {
        return Some(String::new()); // a drive root's parent is This PC
    }
    if path.starts_with("\\\\") && root_of(path) == trimmed {
        return Some(String::new()); // \\server\share
    }
    match trimmed.rfind('\\') {
        Some(i) if i <= 2 && trimmed.as_bytes().get(1) == Some(&b':') => Some(trimmed[..=i].to_string()),
        Some(i) if i > 0 => Some(trimmed[..i].to_string()),
        _ => Some(String::new()),
    }
}

/// The last part of a path ("Downloads"); for a drive root the root itself.
pub fn file_name(path: &str) -> &str {
    let trimmed = path.trim_end_matches('\\');
    match trimmed.rfind('\\') {
        Some(i) if i + 1 < trimmed.len() => &trimmed[i + 1..],
        _ => path,
    }
}

/// The lower-case extension of a file name without the dot ("" if none).
pub fn extension(name: &str) -> String {
    after_dot(name).to_lowercase()
}

/// The extension of a file name as written, without the dot ("" if none).
fn after_dot(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i > 0 => &name[i + 1..],
        _ => "",
    }
}

/// Whether a path is complete on its own: "C:\..." or a network path "\\server\share\...".
fn is_absolute(path: &str) -> bool {
    let b = path.as_bytes();
    path.starts_with("\\\\") || (b.get(1) == Some(&b':') && b.get(2) == Some(&b'\\'))
}

/// `path` as the disk spells it ("c:\USERS\ME\FILES" typed: "C:\Users\Me\files"), so the path
/// bar and the tab show the real names. Only on this PC's own drives and USB sticks (a network
/// drive that's away would hold things up); the path as it is when a part of it isn't found.
pub fn real_case(path: &str) -> String {
    let b = path.as_bytes();
    if !(b.len() >= 3 && b[1] == b':' && b[2] == b'\\' && b[0].is_ascii_alphabetic()) {
        return path.to_string();
    }
    let root = format!("{}:\\", (b[0] as char).to_ascii_uppercase());
    let w = wide(&root);
    // SAFETY: a NUL-terminated root path that outlives the call.
    let kind = unsafe { GetDriveTypeW(PCWSTR(w.as_ptr())) };
    if !matches!(kind, 2 | 3) {
        // (DRIVE_REMOVABLE, DRIVE_FIXED only.)
        return path.to_string();
    }
    let mut out = root.trim_end_matches('\\').to_string();
    for part in path[3..].split('\\').filter(|p| !p.is_empty()) {
        let asked = format!("{out}\\{part}");
        // "." and "..", and wildcards, are left as they are.
        let name = if part == "." || part == ".." || part.contains(['*', '?']) { None } else { found_name(&asked) };
        match name {
            Some(n) if n.eq_ignore_ascii_case(part) || n.to_lowercase() == part.to_lowercase() => out = format!("{out}\\{n}"),
            _ => return path.to_string(),
        }
    }
    if out.len() == 2 {
        out.push('\\');
    }
    out
}

/// How long `go` waits for [`real_case`] before it goes with the path as typed.
pub const REAL_CASE_WAIT: std::time::Duration = std::time::Duration::from_millis(200);

/// [`real_case`] on a thread of its own, waiting at most `wait` for it: a disk that has spun down,
/// or a link to a server that's away, gives the path as it is instead of freezing the window.
/// A disk still being asked by a [`real_case_within`] thread that wasn't waited for to the end is
/// not asked again until that one ends: each Go on a disk that hangs would leave one more thread.
pub fn real_case_within(path: &str, wait: std::time::Duration) -> String {
    let Some(disk) = real_case_disk(path) else { return path.to_string() };
    {
        let mut busy = REAL_CASE_BUSY.lock().unwrap_or_else(|e| e.into_inner());
        if busy.contains(&disk) {
            return path.to_string();
        }
        busy.push(disk.clone());
    }
    let done = |disk: &str| REAL_CASE_BUSY.lock().unwrap_or_else(|e| e.into_inner()).retain(|d| d != disk);
    let (tx, rx) = std::sync::mpsc::channel();
    let p = path.to_string();
    let d = disk.clone();
    let started = std::thread::Builder::new().name("real case".into()).spawn(move || {
        let found = real_case(&p);
        // (Before the answer goes: once it's in, the disk is free to be asked again.)
        done(&d);
        let _ = tx.send(found);
    });
    if started.is_err() {
        done(&disk);
        return path.to_string();
    }
    rx.recv_timeout(wait).unwrap_or_else(|_| path.to_string())
}

/// Disks a [`real_case_within`] thread is asking right now.
static REAL_CASE_BUSY: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// The disk [`real_case`] would ask for `path` ("C:"), or None if it asks none (not a drive path).
fn real_case_disk(path: &str) -> Option<String> {
    let b = path.as_bytes();
    if !(b.len() >= 3 && b[1] == b':' && b[2] == b'\\' && b[0].is_ascii_alphabetic()) {
        return None;
    }
    #[allow(unused_mut)]
    let mut disk = format!("{}:", (b[0] as char).to_ascii_uppercase());
    // (Tests: a made-slow path counts as a disk of its own, so other tests on the same drive go on.)
    #[cfg(test)]
    if let Some(part) = SLOW_PART.lock().unwrap().clone().filter(|part| path.contains(part.as_str())) {
        disk.push_str(&part);
    }
    Some(disk)
}

/// For tests: a path part that is slow to answer (like a disk spinning up).
#[cfg(test)]
pub static SLOW_PART: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// The name of the one item at `path`, as the disk spells it.
fn found_name(path: &str) -> Option<String> {
    #[cfg(test)]
    {
        let slow = SLOW_PART.lock().unwrap().clone();
        if slow.is_some_and(|part| path.contains(&part)) {
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
    }
    let w = wide_path(path);
    let mut data = WIN32_FIND_DATAW::default();
    // SAFETY: `w` is NUL-terminated and outlives the call; `data` is a valid WIN32_FIND_DATAW.
    let handle = unsafe {
        FindFirstFileExW(PCWSTR(w.as_ptr()), FindExInfoBasic, &mut data as *mut _ as *mut _, FindExSearchNameMatch, None, Default::default())
    }
    .ok()?;
    // SAFETY: the handle FindFirstFileExW just gave.
    let _ = unsafe { FindClose(handle) };
    let len = data.cFileName.iter().position(|&c| c == 0).unwrap_or(data.cFileName.len());
    Some(String::from_utf16_lossy(&data.cFileName[..len]))
}

/// What a person typed, as a full path, with `base` (the folder they're in) as the starting point
/// for a name or relative path: "src" and "..\Music" go where Explorer's address bar would take
/// them, not somewhere under the process's current folder (which has nothing to do with what is
/// on screen). "\Windows" is the root of `base`'s drive. Otherwise like [`normalize`].
pub fn resolve(input: &str, base: &str) -> String {
    let path = normalize(input);
    // A name Glint has a place for ("Home", "Computer", "Recycle Bin") that is also a folder here
    // opens that folder: it's where a name typed in a folder goes.
    if let Some(here) = place_name_folder(input, &path, base) {
        if is_dir(&here) {
            return normalize(&here);
        }
    }
    // Already complete, This PC, the Recycle Bin, or "D:something" (rare; left to Windows). Network and
    // a tag's page have no folder of their own for a name to start from, as This PC hasn't.
    let nowhere = base.is_empty() || crate::sidebar::extraplaces::is_network(base) || crate::sidebar::extraplaces::is_tag_page(base);
    if path.is_empty() || nowhere || is_absolute(&path) || is_place(&path) || path.as_bytes().get(1) == Some(&b':') {
        return path;
    }
    if path.starts_with('\\') {
        return match base.as_bytes().get(1) {
            Some(b':') => normalize(&format!("{}{path}", &base[..2])),
            _ => path,
        };
    }
    normalize(&join(base, &path))
}

/// Where a typed place name (`input`, cleaned up as `path`) would be as a folder in `base`, to look
/// for there; None if it isn't such a name, or if `base` is on the network (asking an offline server
/// would hold the window up until it gives up; there the name opens Glint's place).
fn place_name_folder(input: &str, path: &str, base: &str) -> Option<String> {
    let typed = input.trim().trim_matches('"').trim();
    let place = (path.is_empty() || is_place(path)) && is_absolute(base) && !typed.is_empty() && !typed.contains(['\\', '/', ':', '%', '~']);
    (place && !lastseen::is_network(base)).then(|| join(base, typed))
}

/// Cleans up what a person typed into a folder path: quotes, `/`, `~` (the home folder, as in
/// "~\Downloads"), `%VARIABLES%`, `..`, "c:", "This PC", "Recycle Bin", "Home", "Network",
/// "Tag: Red". Returns "" for This PC.
pub fn normalize(input: &str) -> String {
    let mut s = input.trim().trim_matches('"').trim().replace('/', "\\");
    // A folder whose name really ends in a space ("draft ", made on another system) keeps it: only
    // asked about when the full path ends in one, which typing rarely does.
    let untrimmed = input.trim_start().replace('/', "\\");
    if untrimmed.len() > s.len() && untrimmed.ends_with(' ') && !untrimmed.contains('"') && is_absolute(&untrimmed) && odd_name_in(&untrimmed) && (is_dir(&untrimmed) || is_file(&untrimmed)) {
        s = untrimmed;
    }
    if s.is_empty() || s.eq_ignore_ascii_case("this pc") || s.eq_ignore_ascii_case("computer") {
        return String::new();
    }
    if recycle::means_bin(&s) {
        return recycle::LOCATION.to_string();
    }
    if let Some(drive) = crate::diskpage::diskspace::drive_of_location(&s) {
        return crate::diskpage::diskspace::location(&drive);
    }
    if crate::home::recent::means_home(&s) {
        return crate::home::recent::LOCATION.to_string();
    }
    if let Some(place) = crate::sidebar::extraplaces::typed(&s) {
        return place;
    }
    if s == "~" || s.starts_with("~\\") {
        s = format!("{}{}", crate::shell::home(), &s[1..]);
    }
    // (Not in the full path of something that's there, though: a folder really called %APPDATA% -
    // left by a program that didn't fill the name in - opens as it is.)
    // (Not asked on the network: a server that's away would hold the window up until it gives up.)
    if s.contains('%') && !(is_absolute(&s) && !s.starts_with("\\\\") && (is_dir(&s) || is_file(&s))) {
        let w = wide(&s);
        let mut buf = vec![0u16; 4096];
        // SAFETY: `w` is NUL-terminated; `buf` is writable and its length passed.
        let n = unsafe { ExpandEnvironmentStringsW(PCWSTR(w.as_ptr()), Some(&mut buf)) } as usize;
        if n > 0 && n <= buf.len() {
            s = String::from_utf16_lossy(&buf[..n - 1]);
        }
    }
    if s.len() == 2 && s.ends_with(':') {
        s.push('\\');
    }
    // Resolve "." and ".." for absolute paths (never relative ones: those would depend on the
    // process's current directory). Not for a path with a name that ends in a dot or a space
    // ("notes."), which Windows would trim off (to another folder, or none); it has no "." or "..".
    if is_absolute(&s) && !odd_name_in(&s) {
        let w = wide(&s);
        let mut buf = vec![0u16; 32768];
        // SAFETY: `w` is NUL-terminated; `buf` is writable and its length passed.
        let n = unsafe { GetFullPathNameW(PCWSTR(w.as_ptr()), Some(&mut buf), None) } as usize;
        if n > 0 && n < buf.len() {
            s = String::from_utf16_lossy(&buf[..n]);
        }
    }
    // Drive letters in capitals, no trailing backslash except on a root.
    if s.as_bytes().get(1) == Some(&b':') {
        s = s[..1].to_uppercase() + &s[1..];
    }
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    s
}

/// A string as a NUL-terminated UTF-16 buffer for Windows calls.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A path as a NUL-terminated UTF-16 buffer for the file-system calls. A long path gets the "\\?\"
/// prefix, which lifts Windows' old 260-character limit for that call. (The manifest asks for long
/// paths too, but that only works once they're also switched on in the registry, which by default
/// they aren't.) Short paths go as they are.
pub fn wide_path(path: &str) -> Vec<u16> {
    // Comfortably under the limit even for "folder\*" and a file name on top.
    const LONG: usize = 240;
    if (path.len() < LONG && !odd_name_in(path)) || path.starts_with("\\\\?\\") || path.starts_with("\\\\.\\") || !is_absolute(path) {
        return wide(path);
    }
    match path.strip_prefix("\\\\") {
        Some(unc) => wide(&format!("\\\\?\\UNC\\{unc}")),
        None => wide(&format!("\\\\?\\{path}")),
    }
}

/// Whether a part of the full path `path` ends in a dot or a space ("notes." or "draft "): names
/// other systems (and archives) make, which Windows quietly trims (and then can't find) unless
/// the path goes with the "\\?\" prefix. A path with "/" or "." or ".." parts never counts: those
/// the prefix would take literally.
pub fn odd_name_in(path: &str) -> bool {
    let parts: Vec<&str> = path.split('\\').skip(1).filter(|p| !p.is_empty()).collect();
    !path.contains('/') && !parts.iter().any(|p| *p == "." || *p == "..") && parts.iter().any(|p| p.ends_with('.') || p.ends_with(' '))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sorts, with the names worked out for just this one.
    fn sort_view(entries: &[Entry], view: &mut [u32], key: SortKey, descending: bool, folders_first: bool) {
        super::sort_view(&names_for(entries, view, &mut None), view, Sorting { key, descending, folders_first });
    }
    fn sort_view_by<K: Ord + Sync>(entries: &[Entry], view: &mut [u32], descending: bool, folders_first: bool, values: &[Option<K>]) {
        super::sort_view_by(&names_for(entries, view, &mut None), view, descending, folders_first, values);
    }

    /// A slow read shows its first rows soon, and the next ones only after a while: in one that takes
    /// less than a second the rows move once at most.
    #[test]
    fn a_slow_read_shows_its_first_rows_once_within_a_second() {
        let ms = Duration::from_millis;
        assert_eq!(early_at(None, 128), ms(100));
        assert_eq!(early_at(None, EARLY_BIG), ms(250), "a quick drive with a big folder");
        assert_eq!(early_at(Some(ms(100)), 256), ms(1000));
        assert_eq!(early_at(Some(ms(330)), 256), ms(1000));
        assert_eq!(early_at(Some(ms(1000)), 100_000), ms(3000));
        assert_eq!(early_at(Some(ms(3000)), 100_000), ms(9000));
    }

    #[test]
    fn names_ending_in_a_dot_or_space_go_with_the_prefix() {
        assert!(odd_name_in("X:\\files\\dot.end."));
        assert!(odd_name_in("X:\\folder \\a.txt"));
        assert!(!odd_name_in("X:\\files\\a.txt"));
        assert!(!odd_name_in("X:\\files\\..\\a."), "never with .. parts");
        assert!(!odd_name_in("X:\\"));
        assert_eq!(String::from_utf16_lossy(&wide_path("X:\\files\\dot.end.")), "\\\\?\\X:\\files\\dot.end.\0");
        assert_eq!(String::from_utf16_lossy(&wide_path("X:\\files\\a.txt")), "X:\\files\\a.txt\0");
    }

    /// A file for the sort tests: `name`, of type `kind`, `size` bytes.
    fn sort_entry(name: &str, kind: Arc<str>, size: u64) -> Entry {
        Entry {
            name: name.into(),
            lower: name.to_lowercase().into(),
            kind: if kind.is_empty() { EntryKind::Folder } else { EntryKind::File },
            size,
            modified: size * 7 % 5,
            created: 0,
            attributes: 0,
            about: FileType::new(extension(name), kind),
            rare: None,
        }
    }

    /// The sorts go by each name's place A to Z; the order is what comparing with natural_cmp on
    /// every step gives, for every column, either way, folders first or not.
    #[test]
    fn sorting_with_keys_looked_up_once_orders_as_before() {
        let names = ["file10", "file2", "File2", "FILE2", "\u{e4} umlaut", "item", "a", "B", "b", "😀 smile", "😀", "", "x01", "x1", "x001", "Été", "ete", "straße", "strasse", "ΣΟΦΟΣ", "σοφος", "new folder (2)", "new folder (10)", "a.b.c", ".hidden"];
        let mut entries: Vec<Entry> = Vec::new();
        for (i, n) in names.iter().enumerate() {
            let kind: Arc<str> = Arc::from(if i % 5 == 0 { "" } else { "File" });
            let mut e = sort_entry(n, kind, (i % 4) as u64);
            entries.push(e.clone());
            // The same name in two search folders.
            e.set_target(format!("C:\\Z{}\\{n}", i % 3));
            entries.push(e.clone());
            e.set_target(format!("C:\\a{}\\{n}", i % 2));
            entries.push(e);
        }
        let old_order = |key: SortKey, descending: bool, folders_first: bool, x: u32, y: u32| {
            let (a, b) = (&entries[x as usize], &entries[y as usize]);
            if folders_first {
                let group = b.is_container().cmp(&a.is_container());
                if group != Ordering::Equal {
                    return group;
                }
            }
            let by_name = || name_order(a, b);
            let flip = |o: Ordering| if descending { o.reverse() } else { o };
            match key {
                SortKey::Name => flip(by_name()),
                SortKey::Date => flip(a.modified.cmp(&b.modified)).then_with(by_name),
                SortKey::Created => flip(a.created.cmp(&b.created)).then_with(by_name),
                SortKey::Type => flip(cmp_ignore_case(a.type_name(), b.type_name())).then_with(by_name),
                SortKey::Size => flip(a.size.cmp(&b.size)).then_with(by_name),
                SortKey::Folder => flip(natural_cmp_ignore_case(result_folder(a), result_folder(b))).then_with(by_name),
                SortKey::Dimensions | SortKey::Length => by_name(),
            }
        };
        let keys = [SortKey::Name, SortKey::Date, SortKey::Created, SortKey::Type, SortKey::Size, SortKey::Folder, SortKey::Dimensions];
        for key in keys {
            for (descending, folders_first) in [(false, true), (true, true), (false, false), (true, false)] {
                let mut view: Vec<u32> = (0..entries.len() as u32).rev().collect();
                // (Only some in view: the others have no key looked up.)
                view.retain(|i| i % 7 != 3);
                let mut want = view.clone();
                want.sort_by(|&x, &y| old_order(key, descending, folders_first, x, y));
                sort_view(&entries, &mut view, key, descending, folders_first);
                assert_eq!(view, want, "{key:?} descending {descending} folders first {folders_first}");
            }
        }
        // By a value only some have.
        let values: Vec<Option<u32>> = (0..entries.len()).map(|i| (i % 3 != 0).then_some((i % 4) as u32)).collect();
        for descending in [false, true] {
            let mut view: Vec<u32> = (0..entries.len() as u32).collect();
            let mut want = view.clone();
            want.sort_by(|&x, &y| {
                let (a, b) = (&entries[x as usize], &entries[y as usize]);
                b.is_container().cmp(&a.is_container()).then_with(|| match (values[x as usize], values[y as usize]) {
                    (Some(p), Some(q)) => (if descending { q.cmp(&p) } else { p.cmp(&q) }).then_with(|| name_order(a, b)),
                    (Some(_), None) => Ordering::Less,
                    (None, Some(_)) => Ordering::Greater,
                    (None, None) => name_order(a, b),
                })
            });
            sort_view_by(&entries, &mut view, descending, true, &values);
            assert_eq!(view, want);
        }
        // An empty view sorts too.
        let mut none: Vec<u32> = Vec::new();
        sort_view(&entries, &mut none, SortKey::Name, false, true);
        assert!(none.is_empty());
    }

    /// Sorting by Type: entries sharing one type's Arc go just as those with copies of the text.
    #[test]
    fn by_type_shared_or_not_sorts_the_same() {
        let kinds = ["Text Document", "TEXT document", "PNG File", "ΣΟΦΟΣ", "σοφος", "😀 File", ""];
        let shared: Vec<Arc<str>> = kinds.iter().map(|k| Arc::from(*k)).collect();
        let make = |share: bool| -> Vec<Entry> {
            (0..80).map(|i| sort_entry(&format!("n{} {}", i % 9, i), if share { shared[i % kinds.len()].clone() } else { Arc::from(kinds[i % kinds.len()]) }, i as u64 % 4)).collect()
        };
        let (a, b) = (make(true), make(false));
        for (descending, folders_first) in [(false, true), (true, true), (false, false), (true, false)] {
            let mut va: Vec<u32> = (0..80).collect();
            let mut vb = va.clone();
            sort_view(&a, &mut va, SortKey::Type, descending, folders_first);
            sort_view(&b, &mut vb, SortKey::Type, descending, folders_first);
            assert_eq!(va, vb, "descending {descending}, folders first {folders_first}");
        }
    }

    #[test]
    fn accented_letters_sort_beside_their_letter() {
        // A name starting with an umlaut is among the a's, as in Explorer, not after the z's.
        let mut names = vec!["item", "\u{e4} umlaut", "zebra", "a", "b", "\u{e9}t\u{e9}", "eagle", "f"];
        names.sort_by(|a, b| natural_cmp(a, b));
        let at = |n: &str| names.iter().position(|x| *x == n).unwrap();
        assert!(at("a") < at("\u{e4} umlaut") && at("\u{e4} umlaut") < at("b"), "{names:?}");
        assert!(at("\u{e4} umlaut") < at("item"), "{names:?}");
        assert!(at("eagle") < at("\u{e9}t\u{e9}") && at("\u{e9}t\u{e9}") < at("f"), "{names:?}");
        // Numbers still count by their value.
        let mut numbered = vec!["\u{e4}10", "\u{e4}9", "a10", "a9"];
        numbered.sort_by(|a, b| natural_cmp(a, b));
        let at = |n: &str| numbered.iter().position(|x| *x == n).unwrap();
        assert!(at("a9") < at("a10") && at("\u{e4}9") < at("\u{e4}10"), "{numbered:?}");
        // Different names never tie, and either way round they agree.
        assert_ne!(natural_cmp("a", "\u{e4}"), Ordering::Equal);
        assert_eq!(natural_cmp("a", "\u{e4}"), natural_cmp("\u{e4}", "a").reverse());
    }

    #[test]
    fn folding_without_windows_keys() {
        assert_eq!(folded("\u{e4} umlaut"), "a umlaut");
        assert_eq!(folded("stra\u{df}e \u{153}uvre \u{142}\u{f3}d\u{17a} \u{17f}"), "strasse oeuvre lodz s");
        assert_eq!(folded("\u{f7}\u{fe}\u{d7} \u{4e2d}"), "\u{f7}\u{fe}\u{d7} \u{4e2d}");
        assert_eq!(folded("\u{c0}\u{ff}\u{100}\u{17e}"), "ayaz");
        assert_eq!(folded("\u{12d}\u{131}\u{135}\u{138}\u{149}\u{14b}\u{177}\u{178}"), "iijknnyy");
        // Folded names sort as the a's do, numbers counting.
        let mut names = vec!["item", "\u{e4} umlaut", "a10", "\u{e4}9", "b"];
        names.sort_by(|a, b| natural_cmp_bytes(folded(a).as_bytes(), folded(b).as_bytes(), false));
        assert_eq!(names, vec!["\u{e4} umlaut", "\u{e4}9", "a10", "b", "item"]);
    }

    #[test]
    fn sorting_many_names_is_quick() {
        let names: Vec<String> =
            (0..20_000).map(|n| format!("{} photo {}", ["\u{e4}", "a", "item", "z\u{fc}rich"][n % 4], n * 7919 % 20_000)).collect();
        let mut sorted = names.clone();
        let start = Instant::now();
        sorted.sort_by_cached_key(|n| natural_key(n));
        let took = start.elapsed();
        assert!(took < Duration::from_secs(3), "sorting 20,000 names took {took:?}");
        assert!(sorted.windows(2).all(|w| natural_cmp(&w[0], &w[1]) == Ordering::Less));
        let first = |prefix: &str| sorted.iter().position(|x| x.starts_with(prefix)).unwrap();
        assert!(first("item ") < first("z\u{fc}rich "));
        assert!(sorted.iter().position(|x| x.starts_with("\u{e4} ")).unwrap() < first("item "));
        let numbers: Vec<usize> =
            sorted.iter().filter_map(|x| x.strip_prefix("item photo ")).map(|n| n.parse().unwrap()).collect();
        assert!(numbers.len() == 5_000 && numbers.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn natural_order() {
        let mut names = vec!["file10", "file2", "file1", "file02", "a", "file", "b1", "b01"];
        names.sort_by(|a, b| natural_cmp(a, b));
        // "2" and "02" (and "1" and "01") are the same number: Windows' sort keys decide which of
        // the two goes first.
        let at = |n: &str| names.iter().position(|x| *x == n).unwrap();
        assert_eq!(&names[..1], ["a"]);
        assert!(at("b1").max(at("b01")) < at("file"), "{names:?}");
        assert!(at("file") < at("file1") && at("file1") < at("file2").min(at("file02")), "{names:?}");
        assert!(at("file2").max(at("file02")) < at("file10"), "{names:?}");
        // Without them, the one with fewer zeros.
        let mut names = vec!["file10", "file2", "file1", "file02", "a", "file", "b1", "b01"];
        names.sort_by(|a, b| natural_cmp_bytes(a.as_bytes(), b.as_bytes(), false));
        assert_eq!(names, vec!["a", "b1", "b01", "file", "file1", "file2", "file02", "file10"]);
    }

    #[test]
    fn parents() {
        assert_eq!(parent("C:\\Users\\YourName").as_deref(), Some("C:\\Users"));
        assert_eq!(parent("C:\\Users").as_deref(), Some("C:\\"));
        assert_eq!(parent("C:\\").as_deref(), Some(""));
        assert_eq!(parent(""), None);
        assert_eq!(parent("\\\\server\\share").as_deref(), Some(""));
        assert_eq!(parent("\\\\server\\share\\x").as_deref(), Some("\\\\server\\share"));
    }

    fn entry(name: &str, kind: EntryKind, size: u64) -> Entry {
        Entry {
            name: name.into(),
            lower: name.to_lowercase().into(),
            kind,
            size,
            modified: 0,
            created: 0,
            attributes: 0,
            about: FileType::new(extension(name), Arc::from("x")),
            rare: None,
        }
    }

    #[test]
    fn hidden_and_protected_files_show_like_in_explorer() {
        let mut plain = entry("a.txt", EntryKind::File, 1);
        let mut hidden = plain.clone();
        hidden.attributes = ATTR_HIDDEN;
        let mut protected = plain.clone();
        protected.attributes = ATTR_HIDDEN | ATTR_SYSTEM;
        plain.attributes = ATTR_SYSTEM; // system alone isn't hidden
        assert!(plain.is_visible(false, false));
        assert!(!hidden.is_visible(false, false) && hidden.is_visible(true, false));
        assert!(!protected.is_visible(true, false) && !protected.is_visible(false, true) && protected.is_visible(true, true));
    }

    #[test]
    fn ties_stay_a_to_z_whichever_way() {
        let entries = vec![
            entry("b", EntryKind::Folder, 0),
            entry("a", EntryKind::Folder, 0),
            entry("small.txt", EntryKind::File, 1),
            entry("big.txt", EntryKind::File, 9),
        ];
        let mut view: Vec<u32> = (0..4).collect();
        sort_view(&entries, &mut view, SortKey::Size, true, true);
        let names: Vec<&str> = view.iter().map(|&i| &*entries[i as usize].name).collect();
        assert_eq!(names, vec!["a", "b", "big.txt", "small.txt"]);
        sort_view(&entries, &mut view, SortKey::Name, true, true);
        let names: Vec<&str> = view.iter().map(|&i| &*entries[i as usize].name).collect();
        assert_eq!(names, vec!["b", "a", "small.txt", "big.txt"]);
    }

    #[test]
    fn typed_paths() {
        assert_eq!(resolve("src", "C:\\Users\\me"), "C:\\Users\\me\\src");
        assert_eq!(resolve("..", "C:\\Users\\me"), "C:\\Users");
        assert_eq!(resolve("\\Windows", "C:\\Users\\me"), "C:\\Windows");
        assert_eq!(resolve("d:/x/", "C:\\Users"), "D:\\x");
        assert_eq!(resolve("this pc", "C:\\Users"), "");
        assert_eq!(resolve("\\\\server\\share", "C:\\Users"), "\\\\server\\share");
        // What the path box shows on Home goes back there, from anywhere.
        assert_eq!(resolve("Home", crate::home::recent::LOCATION), crate::home::recent::LOCATION);
        assert_eq!(resolve(" home ", "C:\\Users"), crate::home::recent::LOCATION);
        // Network, a computer on it and a tag's page.
        assert_eq!(resolve("Network", ""), crate::sidebar::extraplaces::NETWORK);
        assert_eq!(resolve("Tag: Red", "C:\\Users"), "glint:tag:red");
        assert_eq!(resolve("\\\\nas\\", "C:\\Users"), "\\\\nas");
        assert_eq!(resolve("photos", "\\\\nas"), "\\\\nas\\photos");
        assert_eq!(resolve("photos", "glint:tag:red"), "photos", "there's no folder to start from");
        assert!(is_place("glint:tag:red") && is_place("\\\\nas") && !is_place("\\\\nas\\photos"));
    }

    #[test]
    fn long_paths() {
        let short = "C:\\Users";
        assert_eq!(wide_path(short), wide(short));
        let long = format!("C:\\{}", "x".repeat(300));
        assert_eq!(String::from_utf16_lossy(&wide_path(&long)), format!("\\\\?\\{long}\0"));
        let unc = format!("\\\\server\\share\\{}", "y".repeat(300));
        assert!(String::from_utf16_lossy(&wide_path(&unc)).starts_with("\\\\?\\UNC\\server\\share\\"));
    }

    #[test]
    fn counts() {
        assert_eq!(format_count(999), "999");
        let big = format_count(1_234_567);
        assert_eq!(big.chars().filter(char::is_ascii_digit).collect::<String>(), "1234567");
        assert!(big.len() > 7, "a thousands separator was added: {big}");
    }

    fn digits(s: &str) -> String {
        s.chars().filter(char::is_ascii_digit).collect()
    }

    #[test]
    fn sizes_round_up_and_switch_units() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1023), "1023 B");
        assert_eq!(format_size(1024), "1 KB");
        assert_eq!(format_size(12_700), "13 KB", "KB are rounded up, as in Explorer");
        // (The separators are the user's own, so only the digits are compared.)
        let mb = format_size(3 * 1024 * 1024 + 100_000);
        assert!(mb.ends_with(" MB") && digits(&mb) == "31", "{mb}");
        let gb = format_size(5 * 1024 * 1024 * 1024 + 300 * 1024 * 1024);
        assert!(gb.ends_with(" GB") && digits(&gb) == "53", "{gb}");
        let tb = format_size(2 * 1024u64.pow(4));
        assert!(tb.ends_with(" TB") && digits(&tb) == "200", "{tb}");
        // Just under a unit is one of it, not 1,024 of the one below.
        for (bytes, unit, shown) in [(1024 * 1024 - 1, " MB", "10"), (1024 * 1024 * 1024 - 1, " GB", "10"), (1024u64.pow(4) - 1, " TB", "100")] {
            let s = format_size(bytes);
            assert!(s.ends_with(unit) && digits(&s) == shown, "{s}");
        }
        let mb = format_size(1_073_636_966);
        assert!(mb.ends_with(" MB") && digits(&mb) == "10239", "{mb}");
        // Always in KB.
        assert_eq!(format_size_as(512, SizeFormat::Kb), "1 KB");
        assert_eq!(format_size_as(0, SizeFormat::Kb), "0 KB");
        let kb = format_size_as(3_247_000, SizeFormat::Kb);
        assert!(kb.ends_with(" KB") && digits(&kb) == "3171", "{kb}");
        assert_eq!(format_size_as(512, SizeFormat::Auto), "512 B");
    }

    #[test]
    fn words_in_quotes_are_for_inside_files_and_the_rest_for_the_name() {
        let split = |t: &str| {
            let (inside, rest) = split_quotes(t);
            (inside, rest.split_whitespace().collect::<Vec<_>>().join(" "))
        };
        assert_eq!(split("\"hello world\" *.md"), (vec!["hello world".to_string()], "*.md".to_string()));
        assert_eq!(split("a \"b\" c \"d e"), (vec!["b".to_string(), "d e".to_string()], "a c".to_string()));
        assert_eq!(split("\"\" x"), (vec![], "x".to_string()));
        let f = NameFilter::new("\"Hello World\" *.md *.TXT");
        assert_eq!(f.inside(), ["hello world"]);
        assert!(f.keeps("notes.md", String::new) && f.keeps("a.txt", String::new) && !f.keeps("a.png", String::new));
        assert!(f.reads("notes.md") && f.reads_any());
        let plain = NameFilter::new("\"hello\"");
        assert!(plain.keeps("anything.png", String::new), "the name doesn't matter");
        assert!(plain.reads("a.md") && plain.reads("x.glint") && !plain.reads("a.png") && !plain.reads("noext") && !plain.reads_any());
        let named = NameFilter::new("\"hello\" report");
        assert!(named.keeps("report.txt", String::new) && !named.keeps("notes.txt", String::new));
        // Without quotes, nothing changes: no looking inside, and a pattern is still the whole text.
        let old = NameFilter::new("tax 2024");
        assert!(old.inside().is_empty() && !old.reads("a.txt"));
        assert!(NameFilter::new("*.md *.txt").keeps("a.md *.txt", String::new));
    }

    #[test]
    fn numbers_the_users_way() {
        assert_eq!(number_with(1023.94, 1, ",", "."), "1,023.9");
        assert_eq!(number_with(1023.94, 1, ".", ","), "1.023,9");
        assert_eq!(number_with(1_234_567.0, 0, "\u{a0}", ","), "1\u{a0}234\u{a0}567");
        assert_eq!(number_with(3.0, 2, ",", "."), "3.00");
        assert_eq!(number_with(-1.0, 0, ",", "."), "0");
    }

    #[test]
    fn relative_dates_say_how_long_ago() {
        const MIN: u64 = 60 * 10_000_000;
        const DAY: u64 = 24 * 60 * MIN;
        let now = 1000 * DAY;
        assert_eq!(relative(now - 10 * 10_000_000, now, 5, 5), Relative::JustNow);
        assert_eq!(relative(now - 5 * MIN, now, 5, 5), Relative::MinutesAgo(5));
        assert_eq!(relative(now - 60 * MIN + 1, now, 5, 5), Relative::MinutesAgo(59));
        assert_eq!(relative(now - 61 * MIN, now, 5, 5), Relative::Today);
        assert_eq!(relative(now - 61 * MIN, now, 4, 5), Relative::Yesterday);
        assert_eq!(relative(now - 3 * DAY, now, 2, 5), Relative::Weekday);
        assert_eq!(relative(now - 6 * DAY, now, -1, 5), Relative::Weekday);
        assert_eq!(relative(now - 7 * DAY, now, -2, 5), Relative::Date);
        // In the future (a camera with its clock wrong): by its day.
        assert_eq!(relative(now + MIN, now, 5, 5), Relative::Today);
        assert_eq!(relative(now + 2 * DAY, now, 7, 5), Relative::Date);
        // Days are counted across months and years.
        let st = |y, m, d| SYSTEMTIME { wYear: y, wMonth: m, wDay: d, ..Default::default() };
        assert_eq!(day_number(&st(2026, 3, 1)) - day_number(&st(2026, 2, 28)), 1);
        assert_eq!(day_number(&st(2024, 3, 1)) - day_number(&st(2024, 2, 29)), 1);
        assert_eq!(day_number(&st(2027, 1, 1)) - day_number(&st(2026, 12, 31)), 1);
        assert_eq!(day_number(&st(2026, 10, 9)) - day_number(&st(2026, 10, 2)), 7);
    }

    #[test]
    fn date_styles() {
        // 2026-10-09 12:00 UTC: the local time differs by zone, but the shapes don't.
        let ft = 134_360_208_000_000_000u64;
        let iso = format_date_as(ft, DateFormat::Iso);
        assert!(iso.len() == 16 && iso.starts_with("2026-10-") && iso.as_bytes()[10] == b' ' && iso.as_bytes()[13] == b':', "{iso}");
        assert!(!format_date_as(ft, DateFormat::Default).is_empty());
        assert!(!format_date_as(ft, DateFormat::Relative).is_empty());
        assert_eq!(format_date_as(0, DateFormat::Iso), "", "an unknown date stays empty");
    }

    #[test]
    fn the_filter_keeps_names_with_every_word_or_matching_the_pattern() {
        // Several words: all of them, anywhere, in any order.
        let f = NameFilter::new("Tax 2024");
        assert!(f.keeps("2024 tax return.pdf", String::new));
        assert!(!f.keeps("tax return.pdf", String::new));
        // A pattern: the whole name.
        let p = NameFilter::new("*.PDF");
        assert!(p.keeps("report.pdf", String::new) && !p.keeps("report.pdf.txt", String::new) && !p.keeps("pdf", String::new));
        let q = NameFilter::new("report-??.txt");
        assert!(q.keeps("report-12.txt", String::new) && !q.keeps("report-123.txt", String::new));
        assert!(NameFilter::new("a*b*c").keeps("axxbyyc", String::new) && !NameFilter::new("a*b*c").keeps("axxbyy", String::new));
        assert!(NameFilter::new("  ").keeps("anything", String::new));
        assert!(NameFilter::new("*").keeps("", String::new));
        // A long name against a pattern with many stars stays quick.
        let long = "a".repeat(5000);
        assert!(!NameFilter::new("*a*a*a*a*b").keeps(&long, String::new));
    }

    #[test]
    fn the_filter_keeps_tagged_items_for_tag_words() {
        use crate::tags::{map_of, Tag};
        let tags = map_of(&[("C:\\x\\Invoice 3.pdf", Tag::Red), ("C:\\x\\notes.txt", Tag::Red), ("C:\\x\\Invoice 4.pdf", Tag::Blue)]);
        let f = |text: &str| NameFilter::with_tags(text, || tags.clone());
        let keeps = |filter: &NameFilter, name: &str| filter.keeps(&name.to_lowercase(), || join("C:\\x", name));
        // tag:red (in any capitals): the red ones only.
        for red in [f("tag:red"), f("TAG:Red"), f("  tag:red  ")] {
            assert!(keeps(&red, "Invoice 3.pdf") && keeps(&red, "notes.txt"));
            assert!(!keeps(&red, "Invoice 4.pdf") && !keeps(&red, "untagged.pdf"));
        }
        // tag: alone: everything tagged.
        let any = f("tag:");
        assert!(keeps(&any, "Invoice 4.pdf") && keeps(&any, "notes.txt") && !keeps(&any, "untagged.pdf"));
        // With words, or a pattern: both must hold, in any order.
        for both in [f("tag:red invoice"), f("invoice tag:red")] {
            assert!(keeps(&both, "Invoice 3.pdf"));
            assert!(!keeps(&both, "notes.txt") && !keeps(&both, "Invoice 4.pdf"));
        }
        let pattern = f("tag: *.pdf");
        assert!(keeps(&pattern, "Invoice 3.pdf") && keeps(&pattern, "Invoice 4.pdf") && !keeps(&pattern, "notes.txt"));
        // A colour no item has, or none at all: nothing.
        assert!(!keeps(&f("tag:green"), "Invoice 3.pdf"));
        let none = NameFilter::with_tags("tag:red", Default::default);
        assert!(!keeps(&none, "Invoice 3.pdf"));
        // Without a tag word nothing changes, and the path isn't even asked for.
        assert!(f("invoice").keeps("invoice 4.pdf", || unreachable!()));
        assert!(f("").keeps("anything", || unreachable!()));
    }

    /// A file with this size, changed at this FILETIME.
    fn dated(name: &str, size: u64, modified: u64) -> Entry {
        Entry { modified, ..entry(name, EntryKind::File, size) }
    }

    /// The names of `items` the filter for `text` keeps, by name, size and date.
    fn kept<'a>(text: &str, items: &'a [Entry]) -> Vec<&'a str> {
        let f = NameFilter::with_tags(text, Default::default);
        items.iter().filter(|e| f.keeps_item(e, || join("C:\\t", &e.name))).map(|e| &*e.name).collect()
    }

    #[test]
    fn size_words_keep_files_of_that_size() {
        const MB: u64 = 1 << 20;
        let items = [
            entry("empty.txt", EntryKind::File, 0),
            entry("small.txt", EntryKind::File, 400 << 10),
            entry("exactly 500kb.txt", EntryKind::File, 500 << 10),
            entry("ten.bin", EntryKind::File, 10 * MB),
            entry("big.iso", EntryKind::File, 3 << 30),
            entry("huge.vhd", EntryKind::File, 6 << 30),
            entry("Folder", EntryKind::Folder, 0),
        ];
        assert_eq!(kept("size:>10mb", &items), ["big.iso", "huge.vhd"], "more than, not as much as");
        assert_eq!(kept("size:<500kb", &items), ["empty.txt", "small.txt"], "less than, and folders never");
        assert_eq!(kept("size:1gb..5gb", &items), ["big.iso"]);
        assert_eq!(kept("size:5gb..1gb", &items), ["big.iso"], "a range the wrong way round is the same range");
        assert_eq!(kept("size:500kb..10mb", &items), ["exactly 500kb.txt", "ten.bin"], "both ends count");
        assert_eq!(kept("size:0", &items), ["empty.txt"], "a number alone is exactly that");
        assert_eq!(kept("size:>10485759", &items), ["ten.bin", "big.iso", "huge.vhd"], "no unit is bytes");
        assert_eq!(kept("size:2gb..", &items), ["big.iso", "huge.vhd"]);
        assert_eq!(kept("size:..400kb", &items), ["empty.txt", "small.txt"]);
        assert_eq!(kept("size:>0.5gb", &items), ["big.iso", "huge.vhd"], "parts of a unit");
        assert_eq!(kept("size:<0", &items), Vec::<&str>::new(), "below nothing");
        // Any capitals, and with other words.
        for text in ["SIZE:>10MB", "Size:>10Mb", "  size:>10mb  "] {
            assert_eq!(kept(text, &items), ["big.iso", "huge.vhd"], "{text}");
        }
        assert_eq!(kept("size:>1mb size:<5gb", &items), ["ten.bin", "big.iso"], "two size words: both hold");
        assert_eq!(kept("size:>1mb iso", &items), ["big.iso"]);
        assert_eq!(kept("*.txt size:>100kb", &items), ["small.txt", "exactly 500kb.txt"]);
        // Numbers that aren't: nothing, as a word no name has; nothing after the colon: not yet a word.
        for bad in ["size:>", "size:<", "size:big", "size:>10tb", "size:>-5", "size:>1.", "size:>.5mb", "size:1..2..3", "size:>1.2.3mb", "size:>99999999999gb", "size:>=1mb", "size:mb"] {
            assert!(kept(bad, &items).is_empty(), "{bad}");
        }
        assert_eq!(kept("size:", &items).len(), items.len());
        // A huge number of bytes that still fits, and one that doesn't.
        assert_eq!(kept("size:<18446744073709551615", &items).len(), 6);
        assert!(kept("size:>18446744073709551615", &items).is_empty());
        assert!(kept("size:>18446744073709551616", &items).is_empty());
    }

    #[test]
    fn date_words_keep_items_changed_then() {
        let day = |y: u16, m: u16, d: u16| day_number(&SYSTEMTIME { wYear: y, wMonth: m, wDay: d, ..Default::default() });
        let hour = 36_000_000_000;
        // At noon local time on each day.
        let at = |y, m, d| local_midnight(day(y, m, d)).unwrap() + 12 * hour;
        let today = today().unwrap();
        let items = [
            dated("old.txt", 1, at(2025, 12, 31)),
            dated("new year.txt", 1, local_midnight(day(2026, 1, 1)).unwrap()),
            dated("mid jan.txt", 1, at(2026, 1, 15)),
            dated("last of jan.txt", 1, local_midnight(day(2026, 2, 1)).unwrap() - 1),
            dated("leap.txt", 1, at(2028, 2, 29)),
            dated("unknown.txt", 1, 0),
            dated("today.txt", 1, local_midnight(today).unwrap() + hour),
            dated("yesterday.txt", 1, local_midnight(today - 1).unwrap() + hour),
            Entry { modified: at(2026, 1, 31), ..entry("Folder", EntryKind::Folder, 0) },
        ];
        assert_eq!(kept("date:2026-01", &items), ["new year.txt", "mid jan.txt", "last of jan.txt", "Folder"], "folders have a date");
        assert_eq!(kept("date:2026-01-31", &items), ["last of jan.txt", "Folder"], "to the last moment of the day");
        assert_eq!(kept("date:2026-1-15", &items), ["mid jan.txt"]);
        assert_eq!(kept("date:2025", &items), ["old.txt"]);
        assert_eq!(kept("date:2028-02-29", &items), ["leap.txt"]);
        assert_eq!(kept("date:<2026-01-01", &items), ["old.txt"], "before, not on");
        assert_eq!(kept("date:>2026-01-31", &items).first(), Some(&"leap.txt"), "after, not on");
        assert_eq!(kept("date:<2026", &items), ["old.txt"]);
        assert_eq!(kept("date:today", &items), ["today.txt"]);
        assert_eq!(kept("date:yesterday", &items), ["yesterday.txt"]);
        assert_eq!(kept("DATE:Today", &items), ["today.txt"], "any capitals");
        assert_eq!(kept("date:>2026-01-01 date:<2026-01-31", &items), ["mid jan.txt"], "two date words: both hold");
        assert_eq!(kept("date:2026-01 size:0", &items), Vec::<&str>::new());
        assert_eq!(kept("date:2026-01 jan", &items), ["mid jan.txt", "last of jan.txt"]);
        // Dates that aren't: nothing.
        for bad in ["date:2026-13-40", "date:2026-13", "date:2026-02-30", "date:2025-02-29", "date:2026-00-10", "date:26", "date:20260", "date:2026-01-31-1", "date:2026--01", "date:tomorrow", "date:>", "date:1600", "date:>today2", "date:2026-1x"] {
            assert!(kept(bad, &items).is_empty(), "{bad}");
        }
        assert_eq!(kept("date:", &items).len(), items.len(), "not yet a word");
        assert!(kept("date:2026-01 date:2025", &items).is_empty(), "two that can't both hold");
    }

    #[test]
    fn a_minus_leaves_names_out() {
        let items = [entry("report.docx", EntryKind::File, 1), entry("report draft.docx", EntryKind::File, 1), entry("cache.tmp", EntryKind::File, 1), entry("-notes.txt", EntryKind::File, 1)];
        assert_eq!(kept("-draft", &items), ["report.docx", "cache.tmp", "-notes.txt"]);
        assert_eq!(kept("-DRAFT", &items), ["report.docx", "cache.tmp", "-notes.txt"]);
        assert_eq!(kept("report -draft", &items), ["report.docx"]);
        assert_eq!(kept("-draft report", &items), ["report.docx"], "in any order");
        assert_eq!(kept("-*.tmp", &items), ["report.docx", "report draft.docx", "-notes.txt"]);
        assert_eq!(kept("*.docx -*draft*", &items), ["report.docx"]);
        assert_eq!(kept("-draft -*.tmp", &items), ["report.docx", "-notes.txt"]);
        // A minus alone is an ordinary word; a name that starts with one is found another way.
        assert_eq!(kept("-", &items), ["-notes.txt"]);
        assert_eq!(kept("*-notes*", &items), ["-notes.txt"]);
        assert_eq!(kept("regex:^-notes", &items), ["-notes.txt"]);
        // A word in the middle of a name isn't touched.
        assert_eq!(kept("rt-dr", &[entry("rt-draft", EntryKind::File, 1)]), ["rt-draft"]);
    }

    #[test]
    fn regex_words_match_the_name_in_any_capitals() {
        let items = [
            entry("IMG_2024.jpg", EntryKind::File, 1),
            entry("img_1234.JPEG", EntryKind::File, 1),
            entry("IMG_12.jpg", EntryKind::File, 1),
            entry("photo IMG_2024.jpg", EntryKind::File, 1),
            entry("İstanbul 🌉 #1.png", EntryKind::File, 1),
            entry("Año.txt", EntryKind::File, 1),
        ];
        assert_eq!(kept(r"regex:^IMG_\d{4}\.jpe?g$", &items), ["IMG_2024.jpg", "img_1234.JPEG"]);
        assert_eq!(kept(r"REGEX:^img_\d{4}\.JPE?G$", &items), ["IMG_2024.jpg", "img_1234.JPEG"]);
        assert_eq!(kept(r"regex:^\D+$", &items), ["Año.txt"], "a capital after \\ keeps its meaning (not a digit)");
        assert_eq!(kept("regex:^İst", &items), ["İstanbul 🌉 #1.png"]);
        assert_eq!(kept("regex:🌉 regex:#1", &items), ["İstanbul 🌉 #1.png"], "each must match");
        assert_eq!(kept("regex:AÑO", &items), ["Año.txt"]);
        // With other words, patterns and tags.
        assert_eq!(kept(r"regex:\d{4} photo", &items), ["photo IMG_2024.jpg"]);
        assert_eq!(kept(r"*.jpg regex:_\d{4}", &items), ["IMG_2024.jpg", "photo IMG_2024.jpg"]);
        assert_eq!(kept(r"regex:_\d{4} -photo size:1", &items), ["IMG_2024.jpg", "img_1234.JPEG"]);
        // A broken or half-typed pattern keeps nothing, and doesn't panic; nothing after it isn't one yet.
        for broken in ["regex:(", "regex:[a-", r"regex:\", "regex:a{2,1}", "regex:(?<x", "regex:img regex:)"] {
            assert!(kept(broken, &items).is_empty(), "{broken}");
        }
        assert_eq!(kept("regex:", &items).len(), items.len());
        // A pattern too big to make is refused rather than taking the memory.
        assert!(kept("regex:((a{100}){100}){100}", &items).is_empty());
        let deep = format!("regex:{}a{}", "(".repeat(500), ")".repeat(500));
        assert!(kept(&deep, &items).is_empty());
        // In quotes it's text to look for inside files.
        let f = NameFilter::new("\"regex:x\" *.txt");
        assert_eq!(f.inside(), ["regex:x"]);
        assert!(f.keeps("a.txt", String::new));
        // A long name, and a long pattern, still answer at once.
        let long = "a".repeat(300);
        let start = Instant::now();
        assert!(NameFilter::new("regex:(a|aa)*b").keeps(&long, String::new) == false);
        assert!(NameFilter::new("regex:^(a*)*$").keeps(&long, String::new));
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn the_new_words_go_with_tags_and_quotes() {
        use crate::tags::{map_of, Tag};
        let tags = map_of(&[("C:\\t\\big draft.iso", Tag::Red), ("C:\\t\\big.iso", Tag::Red), ("C:\\t\\small.iso", Tag::Red)]);
        let items = [entry("big draft.iso", EntryKind::File, 2 << 30), entry("big.iso", EntryKind::File, 2 << 30), entry("small.iso", EntryKind::File, 1), entry("other.iso", EntryKind::File, 2 << 30)];
        let f = NameFilter::with_tags("TAG:red size:>1gb -draft", || tags.clone());
        let kept: Vec<&str> = items.iter().filter(|e| f.keeps_item(e, || join("C:\\t", &e.name))).map(|e| &*e.name).collect();
        assert_eq!(kept, ["big.iso"]);
        // Quotes: inside files; the rest still counts.
        let q = NameFilter::new("\"hello -draft size:>1gb\" size:<1kb -old *.txt");
        assert_eq!(q.inside(), ["hello -draft size:>1gb"]);
        assert!(q.keeps_item(&entry("a.txt", EntryKind::File, 10), String::new));
        assert!(!q.keeps_item(&entry("a.txt", EntryKind::File, 2000), String::new));
        assert!(!q.keeps_item(&entry("old a.txt", EntryKind::File, 10), String::new));
        assert!(!q.keeps_item(&entry("a.md", EntryKind::File, 10), String::new));
        let r = NameFilter::new(r#""x" regex:"\d""#);
        assert_eq!(r.inside(), ["x"], "a quote in a pattern doesn't start words for inside files");
    }

    #[test]
    fn old_searches_work_as_before() {
        // Without the new words the filter is made just as it was.
        for text in ["tax 2024", "*.PDF", "a*  b", "report-??.txt", "  ", "\"hello\" *.md", "rt-draft", "Ünïcödé 🌉 #1", "size", "date", "regex"] {
            let f = NameFilter::with_tags(text, Default::default);
            assert!(f.without.is_empty() && f.regex.is_empty() && f.size.is_none() && f.date.is_none() && !f.broken, "{text}");
        }
        assert_eq!(NameFilter::new("a*  b").name, NameRule::Pattern("a*  b".chars().collect()), "spaces in a pattern stay");
        assert_eq!(NameFilter::new("Tax 2024").name, NameRule::Words(vec!["tax".into(), "2024".into()]));
        // keeps_item and keeps agree when there are no size or date words, also for folders.
        let f = NameFilter::new("tax");
        assert!(f.keeps_item(&entry("Tax", EntryKind::Folder, 0), String::new));
        let long = "İ".repeat(300);
        assert!(NameFilter::new(&long).keeps_item(&entry(&long, EntryKind::File, 0), String::new));
    }

    #[test]
    fn a_long_list_sorted_by_several_threads_is_in_the_same_order() {
        // (Names that repeat but for capitals, sizes that repeat a lot, folders in between.)
        let entries: Vec<Entry> = (0..20_011u64)
            .map(|i| {
                let n = i.wrapping_mul(7919) % 9_000;
                let name = if i % 3 == 0 { format!("Bilde {n}.JPG") } else { format!("bilde {n}.jpg") };
                entry(&name, if i % 50 == 0 { EntryKind::Folder } else { EntryKind::File }, n % 7)
            })
            .collect();
        for key in [SortKey::Name, SortKey::Size, SortKey::Type] {
            for (descending, folders_first) in [(false, true), (true, false)] {
                let by = Sorting { key, descending, folders_first };
                let got = Order::new(&entries, by).unwrap().rows;
                let mut all = got.clone();
                all.sort_unstable();
                assert!(all.iter().enumerate().all(|(n, &i)| n as u32 == i), "{by:?}: every item once");
                let one_by_one = |x: u32, y: u32| {
                    let (a, b) = (&entries[x as usize], &entries[y as usize]);
                    let flip = |o: Ordering| if descending { o.reverse() } else { o };
                    let first = if folders_first { b.is_container().cmp(&a.is_container()) } else { Ordering::Equal };
                    first.then_with(|| match key {
                        SortKey::Name => flip(name_order(a, b)),
                        SortKey::Size => flip(a.size.cmp(&b.size)).then_with(|| name_order(a, b)),
                        _ => flip(cmp_ignore_case(a.type_name(), b.type_name())).then_with(|| name_order(a, b)),
                    })
                };
                assert!(got.windows(2).all(|w| one_by_one(w[0], w[1]).is_le()), "{by:?}");
            }
        }
        assert!(Order::new(&entries, Sorting { key: SortKey::Length, descending: false, folders_first: true }).is_none());
    }

    /// Names of every sort the lists meet: numbers, capitals, accents, other scripts, long ones.
    fn mixed_names(n: usize) -> Vec<Entry> {
        let words = ["IMG_", "img_", "\u{c4}rger ", "\u{e4}rger ", "Stra\u{df}e ", "strasse ", "\u{4e2d}\u{6587}", "\u{1f600} ", "a-b", "a b", "a_b", "co-op ", "\u{3a3}\u{39f}\u{3a6}\u{39f}\u{3a3} ", "0", "00", ""];
        (0..n)
            .map(|i| {
                let word = words[i % words.len()];
                let name = if i % 97 == 5 { format!("{}{i}", word.repeat(60)) } else { format!("{word}{}", i.wrapping_mul(7919) % (n / 3 + 1)) };
                let mut e = entry(&name, if i % 50 == 0 { EntryKind::Folder } else { EntryKind::File }, 0);
                if i % 3 == 0 {
                    e.set_target(format!("C:\\{}\\{name}", ["b", "A", "c10", "c9"][i / 3 % 4]));
                }
                e
            })
            .collect()
    }

    /// One call for each name gives the very keys that asking for the length first does.
    #[test]
    fn sort_keys_are_windows_own() {
        let mut maker = KeyMaker::new(true);
        let mut names: Vec<String> = mixed_names(400).iter().map(|e| e.lower.to_string()).collect();
        // (Longer than the buffer it starts with, then a short one again.)
        names.extend(["\u{4e2d}9".repeat(4_000), "x".into(), String::new()]);
        for name in &names {
            let wide: Vec<u16> = name.encode_utf16().collect();
            let mut want = Vec::new();
            if !wide.is_empty() {
                let flags = LCMAP_SORTKEY | LINGUISTIC_IGNORECASE.0 | SORT_DIGITSASNUMBERS.0;
                // SAFETY: the buffers live through the calls; the second has at least as many bytes as the first asks for.
                unsafe {
                    let len = LCMapStringEx(PCWSTR::null(), flags, &wide, None, None, None, LPARAM(0));
                    assert!(len > 0, "{name:?}");
                    let mut key = vec![0u16; len as usize];
                    let wrote = LCMapStringEx(PCWSTR::null(), flags, &wide, Some(&mut key), None, None, LPARAM(0));
                    assert_eq!(wrote, len, "{name:?}");
                    want.extend(key.iter().flat_map(|k| k.to_ne_bytes()).take(wrote as usize));
                }
            }
            // (Added after what is there already.)
            let mut got = vec![7];
            maker.add(name, &mut got);
            assert_eq!((got[0], &got[1..]), (7, &want[..]), "{name:?}");
        }
    }

    /// The names' places are what comparing them one by one gives; worked out bit by bit as a search
    /// finds more, or for a few of them only, they give the same order.
    #[test]
    fn places_grown_in_steps_are_those_worked_out_at_once() {
        let entries = mixed_names(13_000);
        let at_once = Names::of(&entries);
        assert!(at_once.keys.is_none(), "the keys go once they're used");
        let mut rows: Vec<u32> = vec![u32::MAX; entries.len()];
        for (i, &place) in at_once.places.iter().enumerate() {
            assert_eq!(std::mem::replace(&mut rows[place as usize], i as u32), u32::MAX, "each place once");
        }
        // (Every eighth pair is plenty: each compare here works out both keys.)
        for w in rows.windows(2).step_by(8) {
            assert!(name_order(&entries[w[0] as usize], &entries[w[1] as usize]).is_le(), "{:?} {:?}", entries[w[0] as usize].name, entries[w[1] as usize].name);
        }
        let mut grown = Names::default();
        for (n, more) in [(0, true), (1, true), (40, true), (40, true), (6_000, true), (12_990, true), (13_000, false)] {
            grown.grow(&entries[..n], more);
            assert_eq!((grown.places.len(), grown.keys.is_some()), (n, more));
        }
        assert_eq!(grown.places, at_once.places);
        // Without what was kept, or of fewer than before: all over again.
        grown.grow(&entries[..500], false);
        assert_eq!(grown.places, Names::of(&entries[..500]).places);
        // A few of many: only theirs, and nothing is kept.
        let few: Vec<u32> = (0..entries.len() as u32).filter(|i| i % 9 == 4).collect();
        let (mut a, mut b, mut kept) = (few.clone(), few, None);
        let by = Sorting { key: SortKey::Name, descending: false, folders_first: true };
        super::sort_view(&names_for(&entries, &a, &mut kept), &mut a, by);
        assert!(kept.is_none());
        super::sort_view(&names_for(&entries, &b, &mut Some(at_once)), &mut b, by);
        assert_eq!(a, b);
    }

    #[test]
    fn a_list_in_order_already_stays_so() {
        let entries: Vec<Entry> = (0..7_000).map(|i| entry(&format!("photo {i}.jpg"), EntryKind::File, 1)).collect();
        let names = Names::of(&entries);
        assert!(names.places.iter().enumerate().all(|(i, &p)| i as u32 == p));
        let by = Sorting { key: SortKey::Name, descending: true, folders_first: true };
        let rows = Order::new(&entries, by).unwrap().rows;
        assert!(rows.iter().rev().enumerate().all(|(i, &p)| i as u32 == p));
    }

    /// An item that is really somewhere else keeps saying where, whatever else is set, copied or
    /// taken for its number; one of the folder itself takes no memory for it.
    #[test]
    fn where_an_item_really_is_stays_with_it() {
        assert!(std::mem::size_of::<Entry>() <= 80, "{} bytes for each file of a list", std::mem::size_of::<Entry>());
        let mut own = entry("a.txt", EntryKind::File, 1);
        assert!(own.rare.is_none() && own.target().is_none() && own.free() == 0);
        assert_eq!((own.path_in("C:\\x"), own.key()), ("C:\\x\\a.txt".to_string(), "a.txt".to_string()));
        assert!(Rare::new(None, 0).is_none());
        let mut found = own.clone();
        found.set_target("D:\\Deep\\A.txt".into());
        assert_eq!((found.path_in("C:\\x"), found.key(), result_folder(&found)), ("D:\\Deep\\A.txt".to_string(), "d:\\deep\\a.txt".to_string(), "D:\\Deep"));
        let before = found.clone();
        found.set_free(7);
        assert_eq!((found.target(), found.free(), before.free()), (Some("D:\\Deep\\A.txt"), 7, 0));
        found.set_target("E:\\b.txt".into());
        assert_eq!((found.target(), found.free(), before.target()), (Some("E:\\b.txt"), 7, Some("D:\\Deep\\A.txt")));
        // A number alone doesn't make it be somewhere else.
        own.set_free(3);
        assert_eq!((own.target(), own.path_in("C:\\x"), own.key()), (None, "C:\\x\\a.txt".to_string(), "a.txt".to_string()));
        // Nor do a drive's root and free space get lost on the way into a list.
        let drive = Drive { root: "E:\\".into(), name: "Stick (E:)".into(), kind_name: "Removable Disk", total: 10, free: 4, ready: true, ejectable: true };
        let pc = drives_folder(vec![drive]);
        let e = &pc.entries[0];
        assert_eq!((e.target(), e.free(), e.path_in(""), &**e.type_name(), e.ext()), (Some("E:\\"), 4, "E:\\".to_string(), "Removable Disk", ""));
        assert_eq!(result_folder(e), "", "a drive isn't in a folder");
    }

    #[test]
    fn a_name_in_lower_case_is_kept_once() {
        let once: Arc<str> = "img_0001 (2).jpg".into();
        assert!(Arc::ptr_eq(&once, &lower_of(&once)));
        assert_eq!(&*lower_of(&"\u{c5}rsrapport.PDF".into()), "\u{e5}rsrapport.pdf");
        assert_eq!(&*lower_of(&"\u{e5}r.pdf".into()), "\u{e5}r.pdf");
        let mut types = Types::default();
        let (a, b) = (types.of("a.txt", false), types.of("b.txt", false));
        assert!(Arc::ptr_eq(&a, &b), "one for the extension");
        assert_eq!((&*types.of("x.txt", true).ext, &*types.of(".gitignore", false).ext, &*types.of("end.", false).ext), ("", "", ""));
    }

    #[test]
    fn folders_first_or_mixed() {
        let entries = vec![entry("zeta", EntryKind::Folder, 0), entry("alpha.txt", EntryKind::File, 1)];
        let mut view: Vec<u32> = (0..2).collect();
        let names = |view: &[u32]| view.iter().map(|&i| entries[i as usize].name.to_string()).collect::<Vec<_>>();
        sort_view(&entries, &mut view, SortKey::Name, false, true);
        assert_eq!(names(&view), vec!["zeta", "alpha.txt"]);
        sort_view(&entries, &mut view, SortKey::Name, false, false);
        assert_eq!(names(&view), vec!["alpha.txt", "zeta"]);
    }

    #[test]
    fn search_results_sort_by_folder_and_keep_same_names_apart() {
        let result = |name: &str, path: &str| Entry { rare: Rare::at(path.to_string()), ..entry(name, EntryKind::File, 1) };
        let entries = vec![
            result("a.txt", "C:\\x\\Zed\\a.txt"),
            result("a.txt", "C:\\x\\alpha\\a.txt"),
            result("b.txt", "C:\\x\\b.txt"),
            result("a.txt", "C:\\x\\folder10\\a.txt"),
            result("a.txt", "C:\\x\\folder9\\a.txt"),
        ];
        let mut view: Vec<u32> = (0..5).collect();
        let paths = |view: &[u32]| view.iter().map(|&i| entries[i as usize].target().map(str::to_string).unwrap_or_default()).collect::<Vec<_>>();
        sort_view(&entries, &mut view, SortKey::Folder, false, true);
        assert_eq!(paths(&view), vec!["C:\\x\\b.txt", "C:\\x\\alpha\\a.txt", "C:\\x\\folder9\\a.txt", "C:\\x\\folder10\\a.txt", "C:\\x\\Zed\\a.txt"]);
        // By name, the same names go by their folder.
        sort_view(&entries, &mut view, SortKey::Name, false, true);
        assert_eq!(paths(&view)[..4], ["C:\\x\\alpha\\a.txt", "C:\\x\\folder9\\a.txt", "C:\\x\\folder10\\a.txt", "C:\\x\\Zed\\a.txt"]);
        assert_eq!(result_folder(&entries[2]), "C:\\x");
        assert_eq!(result_folder(&entry("plain", EntryKind::File, 0)), "");
    }

    /// Folders whose names end in a dot or a space (from WSL, a Mac or a zip) open as themselves,
    /// not as the folder without it.
    #[test]
    fn names_ending_in_a_dot_or_space_keep_it() {
        let dir = std::env::temp_dir().join(format!("glint-odd-names-{}", std::process::id()));
        let d = dir.to_string_lossy().to_string();
        for name in ["notes.", "draft ", "notes"] {
            let p = wide_path(&format!("{d}\\{name}"));
            std::fs::create_dir_all(&dir).unwrap();
            // SAFETY: a NUL-terminated path that outlives the call.
            let _ = unsafe { windows::Win32::Storage::FileSystem::CreateDirectoryW(PCWSTR(p.as_ptr()), None) };
        }
        assert_eq!(normalize(&format!("{d}\\notes.")), format!("{d}\\notes."));
        assert_eq!(normalize(&format!("{d}\\draft ")), format!("{d}\\draft "));
        assert_eq!(normalize(&format!("{d}\\notes.\\")), format!("{d}\\notes."));
        assert_eq!(resolve("notes.", &d), format!("{d}\\notes."));
        assert_eq!(real_case(&format!("{d}\\NOTES.")), real_case(&format!("{d}\\notes.")));
        // Typed with a space too many, a path still goes where it says.
        assert_eq!(normalize(&format!("{d}\\notes ")), format!("{d}\\notes"));
        assert_eq!(normalize(&format!("{d}\\notes\\..\\notes")), format!("{d}\\notes"));
        for name in ["notes.", "draft ", "notes"] {
            let p = wide_path(&format!("{d}\\{name}"));
            // SAFETY: as above.
            let _ = unsafe { windows::Win32::Storage::FileSystem::RemoveDirectoryW(PCWSTR(p.as_ptr())) };
        }
        let _ = std::fs::remove_dir(&dir);
    }

    /// Fixing a path's capitals never holds the window up on a disk that is slow to answer.
    #[test]
    fn real_case_gives_up_on_a_slow_disk() {
        let dir = std::env::temp_dir().join(format!("glint-slow-case-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Sleepy")).unwrap();
        let d = dir.to_string_lossy().to_string();
        assert_eq!(real_case_within(&format!("{d}\\SLEEPY"), Duration::from_secs(5)), format!("{d}\\Sleepy"));
        *SLOW_PART.lock().unwrap() = Some("glint-slow-case".into());
        let started = std::time::Instant::now();
        let typed = format!("{d}\\SLEEPY");
        assert_eq!(real_case_within(&typed, REAL_CASE_WAIT), typed, "as typed");
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
        // Asked again while that thread still hangs: no second thread, no second wait.
        let again = std::time::Instant::now();
        assert_eq!(real_case_within(&typed, REAL_CASE_WAIT), typed, "as typed");
        assert!(again.elapsed() < REAL_CASE_WAIT / 2, "waited again: {:?}", again.elapsed());
        assert_eq!(REAL_CASE_BUSY.lock().unwrap().iter().filter(|d| d.contains("glint-slow-case")).count(), 1);
        // Once it ends, the disk is asked again.
        let slow_disk = real_case_disk(&typed).unwrap();
        while REAL_CASE_BUSY.lock().unwrap().contains(&slow_disk) && started.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        *SLOW_PART.lock().unwrap() = None;
        assert_eq!(real_case_within(&typed, Duration::from_secs(5)), format!("{d}\\Sleepy"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A drive that is slow to answer (a network drive that's away) isn't asked again while it's
    /// still being asked: refreshing doesn't pile up threads.
    #[test]
    fn a_drive_still_being_asked_isnt_asked_again() {
        SLOW_DRIVE.lock().unwrap().push(("Q:\\".into(), std::time::Duration::from_millis(400)));
        let (tx, rx) = channel();
        assert!(ask_drive(0, "Q:\\", &tx));
        assert!(!ask_drive(0, "Q:\\", &tx), "still being asked");
        assert!(rx.recv_timeout(std::time::Duration::from_secs(5)).is_ok());
        assert_eq!(drives_known().get("Q:\\").map(|k| k.0.as_str()), Some("label of Q:\\"));
        assert!(ask_drive(0, "Q:\\", &tx), "answered: asked again next time");
        let _ = rx.recv_timeout(std::time::Duration::from_secs(5));
        SLOW_DRIVE.lock().unwrap().retain(|(r, _)| r != "Q:\\");
    }

    /// Two drive-list reads at once (This PC read while the sidebar's list is read, F5 twice) both
    /// get the drive's answer: the second waits for the thread already asking instead of going
    /// without.
    #[test]
    fn a_second_read_at_once_gets_the_same_answer() {
        SLOW_DRIVE.lock().unwrap().push(("P:\\".into(), std::time::Duration::from_millis(300)));
        let (tx1, rx1) = channel();
        let (tx2, rx2) = channel();
        assert!(ask_drive(3, "P:\\", &tx1));
        ask_drive(5, "P:\\", &tx2);
        drop((tx1, tx2));
        let first = rx1.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        let second = rx2.recv_timeout(std::time::Duration::from_secs(5)).expect("the second read is answered too");
        assert_eq!(first.0, 3);
        assert_eq!(second.0, 5, "with its own index");
        assert_eq!(second.1.map(|i| i.0), Some("label of P:\\".to_string()));
        SLOW_DRIVE.lock().unwrap().retain(|(r, _)| r != "P:\\");
    }

    /// A drive that has been hanging longer than a read waits (a network drive that's away): a
    /// new read doesn't wait for it too, so This PC's F5 isn't held up each time while it hangs.
    #[test]
    fn a_read_doesnt_wait_for_a_drive_that_hangs_from_before() {
        SLOW_DRIVE.lock().unwrap().push(("O:\\".into(), DRIVE_WAIT + Duration::from_millis(1500)));
        let (tx1, rx1) = channel();
        assert!(ask_drive(0, "O:\\", &tx1));
        std::thread::sleep(DRIVE_WAIT + Duration::from_millis(200));
        let (tx2, rx2) = channel();
        assert!(!ask_drive(0, "O:\\", &tx2), "still being asked: not asked twice");
        drop((tx1, tx2));
        assert_eq!(rx2.recv_timeout(Duration::from_millis(500)), Err(std::sync::mpsc::RecvTimeoutError::Disconnected), "the late read goes on at once");
        let _ = rx1.recv_timeout(Duration::from_secs(5));
        SLOW_DRIVE.lock().unwrap().retain(|(r, _)| r != "O:\\");
    }

    /// "Home", "Computer" or "Recycle Bin" typed in a folder that has a subfolder of that name
    /// opens the subfolder; elsewhere they open Glint's place.
    #[test]
    fn place_names_typed_in_a_folder_with_such_a_subfolder() {
        let dir = std::env::temp_dir().join(format!("glint-place-names-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Home")).unwrap();
        std::fs::create_dir_all(dir.join("Computer")).unwrap();
        let d = dir.to_string_lossy().to_string();
        assert_eq!(resolve("Home", &d), format!("{d}\\Home"));
        assert_eq!(resolve("computer", &d), format!("{d}\\computer"));
        assert_eq!(resolve("Recycle Bin", &d), crate::fileops::recycle::LOCATION, "no such folder here");
        assert_eq!(resolve("This PC", &d), "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// "Home" or "Computer" typed in a network folder isn't looked for there (an offline server
    /// would hold the window up); in a local folder it is.
    #[test]
    fn place_names_typed_in_a_network_folder_arent_looked_for_there() {
        assert_eq!(place_name_folder("Home", &normalize("Home"), "\\\\nas\\share"), None);
        assert_eq!(place_name_folder("computer", &normalize("computer"), "\\\\nas\\share\\docs"), None);
        assert_eq!(place_name_folder("Home", &normalize("Home"), "C:\\Users\\me").as_deref(), Some("C:\\Users\\me\\Home"));
        assert_eq!(place_name_folder("src", &normalize("src"), "C:\\Users\\me"), None, "not a place name");
    }

    /// A network path with a % isn't asked about before its variables are filled in (an offline
    /// server would freeze the window).
    #[test]
    fn a_network_path_with_a_percent_isnt_asked_about() {
        std::env::set_var("GLINT_TEST_NAS", "x");
        assert_eq!(normalize("\\\\nas\\%GLINT_TEST_NAS%"), "\\\\nas\\x");
    }

    #[test]
    fn home_and_variables_in_typed_paths() {
        let home = crate::shell::home();
        assert_eq!(normalize("~"), normalize(&home));
        assert_eq!(normalize("~/Downloads"), normalize(&format!("{home}\\Downloads")));
        assert_eq!(normalize("~x"), "~x", "only ~ on its own or before a backslash");
        std::env::set_var("GLINT_TEST_PLACE", "C:\\Somewhere");
        assert_eq!(normalize("%GLINT_TEST_PLACE%\\x"), "C:\\Somewhere\\x");
        // A folder that is really called that keeps its name.
        let real = std::env::temp_dir().join(format!("glint-{}-%GLINT_TEST_PLACE%", std::process::id()));
        std::fs::create_dir_all(&real).unwrap();
        assert!(normalize(&real.to_string_lossy()).ends_with("-%GLINT_TEST_PLACE%"));
        let _ = std::fs::remove_dir(&real);
    }
}
