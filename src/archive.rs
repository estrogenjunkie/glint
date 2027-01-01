//! Looking inside .zip, .7z and .rar files as if they were folders, unpacking them, and making
//! new zip and 7z files (with a password too). Glint never makes or changes .rar files.
//!
//! Passwords: an archive whose items (or, for a 7z or rar, its list of names too) are locked with
//! a password says so with an error, and [`take_ask`] then tells the window which archive wants
//! one. The window asks for it, hands it to [`set_password`] and tries again. Passwords are kept in
//! memory only, until Glint closes, so an archive is asked about once.
//!
//! A path like `C:\x\a.zip\sub\b.txt` is an archive file plus a path inside it ([`split`]). [`read`]
//! lists one folder inside, [`extract`] copies items out to a real folder, [`extract_all`] unpacks a
//! whole archive (Extract here), and [`pack`] makes a new one (Compress to zip / 7z) from what
//! [`plan_pack`] found. Nothing is kept between calls but the list of the archive on screen ([`Visit`]): each one
//! opens the archive again. That's cheap, because the list of what's inside sits in
//! one place (a zip's central directory at the end, a 7z's header), so listing never unpacks any
//! file data. The one exception is an archive inside the archive (`a.zip\sub\b.zip\docs`): it's
//! taken out to Glint's temporary folder the first time it's looked into, and read from there
//! ([`resolve`]), while its path stays the one through the outer archive.
//!
//! [`count`] says how many items an archive holds, for the details panel: it only lists it too, and
//! gives up on one that takes too long.
//!
//! Names inside an archive are written by whoever made it, so they're cleaned before use: `/` and
//! `\` both separate folders, and a name that climbs out (`..`) or names a drive (`C:`) is left
//! out altogether, so nothing can be written outside the folder it's extracted to. Damaged
//! archives come back as plain-words errors.
//!
//! Files taken out of an archive that came from the internet get Windows' mark for that, as the
//! archive has it ([`Mark`]).
//!
//! On solid-state drives several files are unpacked at once ([`unpackers`]).
//!
//! Unpacking and packing report how far they are to the copy queue (copyqueue.rs) when they run in
//! it: its list then shows them with Pause and Cancel.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime, TzSpecificLocalTimeToSystemTime};

use crate::folder::{self, Entry, EntryKind, Folder};

mod edit;
mod winrar;
pub use winrar::exe as winrar;
pub use edit::{change, forget_old_versions, swap, Change};

const ATTR_DIRECTORY: u32 = 0x10;

/// The id 7z gives its AES coder: a block packed with it needs a password.
const SEVENZ_AES: [u8; 4] = [0x06, 0xF1, 0x07, 0x01];

const DAMAGED_ZIP: &str = "This zip file is damaged or uses a kind of packing Glint can't read.";
const DAMAGED_7Z: &str = "This 7z file is damaged or uses a kind of packing Glint can't read.";
const DAMAGED_RAR: &str = "This rar file is damaged or uses a kind of packing Glint can't read.";
/// A locked file of at most this size is unpacked once, to check the password, before anything is
/// written: a zip's own check passes 1 wrong password in 256 (ZipCrypto), and a 7z or rar4 has
/// none, so a wrong one would only show partway, with half the files written.
const CHECK_AT_MOST: u64 = 32 * 1024 * 1024;
/// What unpacking or packing says when CANCEL was clicked in the copy queue's list.
const CANCELLED: &str = "Cancelled.";
/// How much a 7z packs into one solid block at least (more packs smaller and keeps more threads
/// busy; less unpacks one file faster). See [`solid_block`].
const SOLID_BLOCK: u64 = 64 * 1024 * 1024;
/// The most one solid block holds, however many threads pack it.
const SOLID_BLOCK_MOST: u64 = 256 * 1024 * 1024;
/// Zip files bigger than about this need the zip64 extension.
const ZIP64_FROM: u64 = 0xFFFF_0000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    Zip,
    SevenZ,
    /// Read only: Glint unpacks rar files, never changes them, and has WinRAR make them (winrar.rs).
    Rar,
}

pub(crate) fn kind_of(name: &str) -> Option<Kind> {
    // (A part of a zip or 7z cut into parts, "Holiday.7z.002", is that zip or 7z.)
    let name = split_base(name).unwrap_or(name);
    match folder::extension(name).as_str() {
        "zip" => Some(Kind::Zip),
        "7z" => Some(Kind::SevenZ),
        "rar" => Some(Kind::Rar),
        _ => None,
    }
}

/// A part of a zip or 7z file cut into parts ("Holiday.7z.002", numbered from .001): the whole
/// file's name ("Holiday.7z"). None for every other name.
pub(crate) fn split_base(name: &str) -> Option<&str> {
    let i = name.rfind('.')?;
    let digits = &name[i + 1..];
    let base = &name[..i];
    (digits.len() >= 3 && digits.bytes().all(|b| b.is_ascii_digit()) && matches!(folder::extension(base).as_str(), "zip" | "7z")).then_some(base)
}

/// An archive file as it's read: one file, or all the parts of a zip or 7z cut into parts
/// (Holiday.7z.001, Holiday.7z.002...), one after another as if they were one file.
pub(crate) struct Source {
    file: Arc<Parts>,
    pos: u64,
    /// The part whose own position is where `pos` is (no seek is needed to read on from it).
    ready: Option<usize>,
}

/// The open file(s) behind a [`Source`].
struct Parts {
    /// Each part, and where in the whole it starts.
    files: Vec<(File, u64)>,
    len: u64,
}

impl Parts {
    /// The same open file(s) to read from in another thread too, each with a place of its own in
    /// it. Opened from what's open already, not by name: whatever has the name by now, it's the
    /// file that was listed. None where that can't be done.
    fn again(&self) -> Option<Source> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle};
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Storage::FileSystem::{ReOpenFile, FILE_FLAGS_AND_ATTRIBUTES, FILE_GENERIC_READ, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE};
        let mut files = Vec::with_capacity(self.files.len());
        for (file, start) in &self.files {
            // SAFETY: the handle stays open during the call; the new one belongs to the File made
            // from it alone, which closes it.
            let new = unsafe { File::from_raw_handle(ReOpenFile(HANDLE(file.as_raw_handle()), FILE_GENERIC_READ.0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, FILE_FLAGS_AND_ATTRIBUTES(0)).ok()?.0) };
            files.push((new, *start));
        }
        Some(Source::over(Arc::new(Parts { files, len: self.len })))
    }
}

/// Opens `archive` as [`Source::open`] does, with what went wrong in words: for a file cut into
/// parts, the first part missing when there's a later one ("“Holiday.7z.002” is missing.").
fn open_source(archive: &str) -> Result<Source, String> {
    if let Some(base) = split_base(archive) {
        let width = archive.len() - base.len() - 1;
        let part = |n: usize| format!("{base}.{n:0width$}");
        let there = |n: usize| folder::is_file(&part(n));
        // The last part there (looking past up to 3 missing ones), and the first one missing
        // before it.
        let mut last = 0;
        let mut n = 1;
        while n < MOST_PARTS && n <= last + 4 {
            if there(n) {
                last = n;
            }
            n += 1;
        }
        if let Some(gap) = (1..last).find(|&n| !there(n)) {
            // The parts before the gap are a whole set when the last of them is smaller than the
            // first (cutting makes every part as big but the last): a part after it is a leftover
            // from another set, and isn't read (Source::open stops at the gap).
            let size = |n: usize| std::fs::metadata(part(n)).map_or(0, |m| m.len());
            let whole = gap > 2 && size(gap - 1) < size(1) && (2..gap - 1).all(|n| size(n) == size(1));
            if !whole {
                return Err(format!("\u{201c}{}\u{201d} is missing.", folder::file_name(&part(gap))));
            }
        }
    }
    Source::open(archive).map_err(|e| open_error(&e))
}

/// What Glint says about a zip or 7z cut into parts that can't be read.
const DAMAGED_SPLIT: &str = "This split file is damaged, or one of its parts is missing.";

impl Source {
    /// Opens `path`; for a part of a file cut into parts, every part from .001 on that's there
    /// (whichever part was named).
    pub(crate) fn open(path: &str) -> io::Result<Source> {
        let Some(base) = split_base(path) else {
            let file = File::open(path)?;
            let len = file.metadata()?.len();
            return Ok(Source::over(Arc::new(Parts { files: vec![(file, 0)], len })));
        };
        let width = path.len() - base.len() - 1;
        let mut files = Vec::new();
        let mut len = 0;
        for n in 1..=MOST_PARTS {
            let file = match File::open(format!("{base}.{n:0width$}")) {
                Ok(f) => f,
                Err(e) if n == 1 => return Err(e),
                Err(_) => break,
            };
            let size = file.metadata()?.len();
            files.push((file, len));
            len += size;
        }
        Ok(Source::over(Arc::new(Parts { files, len })))
    }

    fn over(file: Arc<Parts>) -> Source {
        Source { file, pos: 0, ready: Some(0) }
    }
}

impl Read for Source {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let Parts { files, len } = &*self.file;
        if self.pos >= *len || buf.is_empty() {
            return Ok(0);
        }
        let i = files.partition_point(|&(_, start)| start <= self.pos).saturating_sub(1);
        let end = files.get(i + 1).map_or(*len, |p| p.1);
        let (mut file, start) = (&files[i].0, files[i].1);
        if self.ready != Some(i) {
            file.seek(io::SeekFrom::Start(self.pos - start))?;
            self.ready = Some(i);
        }
        let n = buf.len().min(usize::try_from(end - self.pos).unwrap_or(usize::MAX));
        let n = watched(n)?;
        let got = file.read(&mut buf[..n])?;
        self.pos += got as u64;
        // (At a part's end the next read starts the next part from its beginning.)
        if self.pos == end {
            self.ready = None;
        }
        Ok(got)
    }
}

impl Seek for Source {
    fn seek(&mut self, to: io::SeekFrom) -> io::Result<u64> {
        let pos = match to {
            io::SeekFrom::Start(n) => Some(n),
            io::SeekFrom::End(d) => self.file.len.checked_add_signed(d),
            io::SeekFrom::Current(d) => self.pos.checked_add_signed(d),
        }
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before the start"))?;
        if pos != self.pos {
            self.ready = None;
        }
        self.pos = pos;
        Ok(pos)
    }
}

/// Whether a file name has an archive extension Glint opens (zip, 7z, rar).
pub fn is_archive_name(name: &str) -> bool {
    kind_of(name).is_some()
}

/// Splits a path like `C:\x\a.zip\sub\b.txt` into the archive file and the path inside it (`\`
/// separators, "" for the archive's root), when some part of the path is an existing file named
/// .zip, .7z or .rar. None for everything else. Ordinary paths cost only a look at the names: the file
/// system is asked only about parts with an archive extension.
pub fn split(path: &str) -> Option<(String, String)> {
    let mut start = 0;
    while start < path.len() {
        let end = path[start..].find('\\').map_or(path.len(), |i| start + i);
        if is_archive_name(&path[start..end]) && folder::is_file(&path[..end]) {
            let inner: Vec<&str> = path[end..].split('\\').filter(|p| !p.is_empty()).collect();
            return Some((path[..end].to_string(), inner.join("\\")));
        }
        start = end + 1;
    }
    None
}

/// One thing stored in an archive, with its name cleaned.
#[derive(Clone, Debug)]
struct Item {
    /// The path inside, `\` between parts, never empty, no `.`/`..` parts.
    path: String,
    is_dir: bool,
    size: u64,
    /// FILETIME, 0 when unknown.
    modified: u64,
    /// Needs a password to unpack.
    locked: bool,
    /// Where it is in the archive's own list (the zip index, the 7z file index).
    index: usize,
    /// A zip entry the zip library has no index for (its name comes twice): where it is instead.
    hidden: Option<Hidden>,
}

impl Item {
    fn parts(&self) -> std::str::Split<'_, char> {
        self.path.split('\\')
    }
}

/// An archive's name for something, as a safe relative path: None for names that climb out of
/// the folder (`..`) or are nothing but separators. Characters Windows doesn't allow in a name
/// (`:` from a Mac or Linux zip's "10:30.log", `?`, `*`...) become `_`, as 7-Zip does, so a drive
/// name (`C:/x`) stays inside the folder too. Parts that Windows takes for a device (`nul`,
/// `com1.txt`...) get a `_` in front, so they come out as files. Dots and spaces at the end of a
/// part go, as Windows drops them when writing it ("docs." is shown, opened and written as "docs");
/// a part of nothing else (`...`) can't be written, and is left out like `..`.
fn clean_name(raw: &str) -> Option<String> {
    let mut parts = Vec::new();
    for part in raw.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => return None,
            p => {
                let p: String = p.chars().map(|c| if matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|') || c < ' ' { '_' } else { c }).collect();
                let kept = p.trim_end_matches(['.', ' ']);
                if kept.is_empty() {
                    return None;
                }
                parts.push(if is_device_name(&p) { format!("_{p}") } else { kept.to_string() });
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\\"))
    }
}

/// Whether Windows opens a device for this name (CON, PRN, AUX, NUL, COM0-9, LPT0-9, CONIN$ or
/// CONOUT$, in any case, with or without an extension or trailing dots and spaces).
fn is_device_name(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or("").trim_end_matches(' ').to_ascii_uppercase();
    match stem.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" => true,
        s if s.starts_with("COM") || s.starts_with("LPT") => {
            let mut rest = s[3..].chars();
            matches!((rest.next(), rest.next()), (Some('0'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}'), None))
        }
        _ => false,
    }
}

/// The parts of a path inside the archive as the caller gave it.
fn inner_parts(inner: &str) -> Vec<&str> {
    inner.split(['\\', '/']).filter(|p| !p.is_empty()).collect()
}

fn same_name(a: &str, b: &str) -> bool {
    a.chars().flat_map(char::to_lowercase).eq(b.chars().flat_map(char::to_lowercase))
}

/// These parts as one path in lower case, the way `same_name` compares them: so many items can be
/// looked up by it at once.
fn folded(parts: &[&str]) -> String {
    fold(&parts.join("\\"))
}

/// A path in lower case, as `same_name` compares names.
fn fold(path: &str) -> String {
    path.chars().flat_map(char::to_lowercase).collect()
}

/// Whether `item` is `want` itself or something under it (names compared ignoring case, as
/// Windows does). Returns the item's parts.
fn under<'a>(item: &'a Item, want: &[&str]) -> Option<Vec<&'a str>> {
    let parts: Vec<&str> = item.parts().collect();
    if parts.len() < want.len() || !parts.iter().zip(want).all(|(a, b)| same_name(a, b)) {
        return None;
    }
    Some(parts)
}

// ---------------------------------------------------------------- listing

/// An archive file opened and read once: what [`list`] made of it, kept so that unpacking from it
/// doesn't read its central directory or header again.
enum Opened {
    Zip(ZipSet),
    SevenZ(sevenz_rust2::Archive, BufReader<Source>),
    Rar(Box<RarSet>),
}

fn list(archive: &str) -> Result<(Opened, Vec<Item>), String> {
    // (A zip or 7z cut into parts that reads as damaged may just be missing its last part.)
    let split = |e: String| if split_base(archive).is_some() && (e == DAMAGED_ZIP || e == DAMAGED_7Z) { DAMAGED_SPLIT.to_string() } else { e };
    list_one(archive).map_err(split)
}

fn list_one(archive: &str) -> Result<(Opened, Vec<Item>), String> {
    match kind_of(archive) {
        Some(Kind::Zip) => list_zip(archive).map(|(zip, items)| (Opened::Zip(zip), items)),
        Some(Kind::SevenZ) => open_7z(archive).map(|(a, source)| {
            let items = list_7z(&a);
            (Opened::SevenZ(a, source), items)
        }),
        Some(Kind::Rar) => open_rar(archive).map(|a| {
            let items = list_rar(&a);
            (Opened::Rar(Box::new(a)), items)
        }),
        None => Err("This isn't a zip, 7z or rar file.".to_string()),
    }
}

/// An open zip.
struct ZipSet {
    zip: zip::ZipArchive<BufReader<Source>>,
    /// The file it's read from.
    file: Arc<Parts>,
    /// For entries the library has no index for ([`Hidden`]): the file, read from each one's own
    /// header. Opened when the first one comes.
    direct: Option<BufReader<Source>>,
}

impl ZipSet {
    /// The zip whose list `zip` is, open once more for another thread, read `buffer` bytes at a time. The list is
    /// shared, not read or copied again.
    fn again(file: &Arc<Parts>, list: &Arc<zip::read::ZipArchiveMetadata>, buffer: usize) -> Option<ZipSet> {
        let source = file.again()?;
        // SAFETY: the list must be of the file it's used with: this is that same open file.
        let zip = unsafe { zip::ZipArchive::unsafe_new_with_metadata(BufReader::with_capacity(buffer, source), list.clone()) };
        Some(ZipSet { zip, file: file.clone(), direct: None })
    }
}

fn open_zip(archive: &str) -> Result<ZipSet, String> {
    let source = open_source(archive)?;
    let file = source.file.clone();
    let zip = zip::ZipArchive::new(BufReader::new(source)).map_err(|e| match e {
        zip::result::ZipError::Io(e) if e.kind() != io::ErrorKind::UnexpectedEof => open_error(&e),
        zip::result::ZipError::UnsupportedArchive(m) if m == zip::result::ZipError::PASSWORD_REQUIRED => "Glint can't open zip files whose list of names is locked.".to_string(),
        _ => DAMAGED_ZIP.to_string(),
    })?;
    Ok(ZipSet { zip, file, direct: None })
}

fn list_zip(archive: &str) -> Result<(ZipSet, Vec<Item>), String> {
    let set = open_zip(archive)?;
    let zip = &set.zip;
    let mut items = Vec::with_capacity(zip.len());
    for index in 0..zip.len() {
        // The central directory's copy of the entry: no seeking to the data.
        let Ok(e) = zip.by_index_data(index) else { continue };
        let Some(path) = clean_name(&zip_name(e.name_raw())) else { continue };
        let is_dir = e.is_dir();
        items.push(Item {
            path,
            is_dir,
            size: if is_dir { 0 } else { e.size() },
            modified: e.last_modified().map_or(0, |t| local_to_filetime(t.year(), t.month(), t.day(), t.hour(), t.minute(), t.second())),
            locked: e.encrypted(),
            index,
            hidden: None,
        });
    }
    // The zip library keeps one entry of each name (the last), so an entry whose name comes again
    // isn't among its entries at all: the central directory is gone through again for those, in
    // its own order (so the first of a name stays first). That's rare, and quickly ruled out.
    if has_every_entry(&set) != Some(true) {
        // Where each entry the zip library knows starts, and the item for it.
        let starts = |item: &Item| zip.by_index_data(item.index).map_or(u64::MAX, |e| e.header_start());
        let mut known: HashMap<u64, Item> = items.iter().map(|item| (starts(item), item.clone())).collect();
        if let Some(records) = central_records(archive, zip, &known) {
            items = records
                .into_iter()
                .filter_map(|r| match r {
                    Record::Known(at) => known.remove(&at),
                    Record::Hidden(item) => Some(item),
                })
                .collect();
        }
    }
    number_alike(&mut items);
    Ok((set, items))
}

/// Whether the zip library has all entries of the zip: the zip's last lines say how many there are,
/// and no more of them follow the last one it has. A few small reads, not the whole directory
/// again. None when those lines aren't where they should be.
fn has_every_entry(set: &ZipSet) -> Option<bool> {
    let zip = &set.zip;
    let mut file = set.file.again()?;
    let mut read = |at: u64, buf: &mut [u8]| file.seek(io::SeekFrom::Start(at)).and_then(|_| file.read_exact(buf)).ok();
    let number = |b: &[u8]| b.iter().rev().fold(0u64, |n, &x| n << 8 | u64::from(x));
    let mut end = [0u8; 22];
    let end_at = set.file.len.checked_sub(22 + zip.comment().len() as u64)?;
    read(end_at, &mut end)?;
    if end[..4] != *b"PK\x05\x06" || number(&end[20..22]) != zip.comment().len() as u64 {
        return None;
    }
    let (mut count, mut start) = (number(&end[10..12]), number(&end[16..20]));
    if count == 0xFFFF || start == 0xFFFF_FFFF {
        // Zip64: the real numbers are in a record of their own, and a line before this one says where.
        let mut locator = [0u8; 20];
        read(end_at.checked_sub(20)?, &mut locator)?;
        let mut wide = [0u8; 56];
        read(number(&locator[8..16]).checked_add(zip.offset())?, &mut wide)?;
        if locator[..4] != *b"PK\x06\x07" || wide[..4] != *b"PK\x06\x06" {
            return None;
        }
        (count, start) = (number(&wide[32..40]), number(&wide[48..56]));
    }
    // (It's the directory the library read, and none of its entries has gone.)
    if zip.central_directory_start() != start && zip.central_directory_start() != start.checked_add(zip.offset())? || count != zip.len() as u64 {
        return Some(false);
    }
    let last_at = zip.by_index_data(zip.len().checked_sub(1)?).ok()?.central_header_start();
    let mut last = [0u8; 46];
    read(last_at, &mut last)?;
    let mut next = [0u8; 4];
    read(last_at + 46 + number(&last[28..30]) + number(&last[30..32]) + number(&last[32..34]), &mut next)?;
    Some(last[..4] == *b"PK\x01\x02" && next != *b"PK\x01\x02")
}

/// An entry of a zip's central directory: one the zip library has (where it starts), or one it
/// doesn't, with what's needed to list and unpack it.
enum Record {
    Known(u64),
    Hidden(Item),
}

/// Where an entry the zip library can't reach by its index is, read from the central directory
/// (which holds the right sizes and checksum even when the entry's own header leaves them out).
#[derive(Clone, Copy, Debug)]
struct Hidden {
    /// Where its local header starts in the file.
    header: u64,
    compressed: u64,
    size: u64,
    crc: u32,
}

/// Every entry of the zip's central directory in order, when some aren't among the zip library's
/// (`known`, by where they start). None when there are none such, or the directory doesn't read
/// as expected (then the library's list is used as it is).
fn central_records(archive: &str, zip: &zip::ZipArchive<BufReader<Source>>, known: &HashMap<u64, Item>) -> Option<Vec<Record>> {
    let mut file = BufReader::new(open_source(archive).ok()?);
    let offset = zip.offset();
    // The directory starts here (counted from the file's start, or from where the zip starts in it).
    let start = [zip.central_directory_start(), zip.central_directory_start() + offset].into_iter().find(|&at| {
        let mut sig = [0u8; 4];
        file.seek(io::SeekFrom::Start(at)).is_ok() && file.read_exact(&mut sig).is_ok() && sig == *b"PK\x01\x02"
    })?;
    file.seek(io::SeekFrom::Start(start)).ok()?;
    let mut records = Vec::new();
    let mut found = 0;
    let mut hidden = false;
    loop {
        let mut fixed = [0u8; 46];
        if file.read_exact(&mut fixed).is_err() || fixed[..4] != *b"PK\x01\x02" {
            break;
        }
        let u16_at = |i: usize| u16::from_le_bytes([fixed[i], fixed[i + 1]]);
        let u32_at = |i: usize| u32::from_le_bytes([fixed[i], fixed[i + 1], fixed[i + 2], fixed[i + 3]]);
        let (flags, time, date, crc) = (u16_at(8), u16_at(12), u16_at(14), u32_at(16));
        let (mut compressed, mut size, mut header) = (u64::from(u32_at(20)), u64::from(u32_at(24)), u64::from(u32_at(42)));
        let mut name = vec![0u8; usize::from(u16_at(28))];
        let mut extra = vec![0u8; usize::from(u16_at(30))];
        let mut comment = vec![0u8; usize::from(u16_at(32))];
        file.read_exact(&mut name).ok()?;
        file.read_exact(&mut extra).ok()?;
        file.read_exact(&mut comment).ok()?;
        let mut unicode: Option<Vec<u8>> = None;
        let mut rest = extra.as_slice();
        while rest.len() >= 4 {
            let (id, len) = (u16::from_le_bytes([rest[0], rest[1]]), usize::from(u16::from_le_bytes([rest[2], rest[3]])));
            let Some(data) = rest.get(4..4 + len) else { break };
            match id {
                // Zip64: the 8-byte sizes and start of the fields that didn't fit, in this order.
                0x0001 => {
                    let mut wide = data.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap_or([0; 8])));
                    for field in [&mut size, &mut compressed, &mut header] {
                        if *field == 0xFFFF_FFFF {
                            *field = wide.next()?;
                        }
                    }
                }
                // The name in UTF-8, added by an older tool beside its own code page's.
                0x7075 if data.len() > 5 => unicode = Some(data[5..].to_vec()),
                _ => {}
            }
            rest = &rest[4 + len..];
        }
        let header = header.checked_add(offset)?;
        if known.contains_key(&header) {
            found += 1;
            records.push(Record::Known(header));
            continue;
        }
        hidden = true;
        let name = unicode.unwrap_or(name);
        let is_dir = name.ends_with(b"/") || name.ends_with(b"\\");
        let Some(path) = clean_name(&zip_name(&name)) else { continue };
        let modified = local_to_filetime((date >> 9) + 1980, ((date >> 5) & 15) as u8, (date & 31) as u8, (time >> 11) as u8, ((time >> 5) & 63) as u8, ((time & 31) * 2) as u8);
        let at = Hidden { header, compressed, size, crc };
        records.push(Record::Hidden(Item { path, is_dir, size: if is_dir { 0 } else { size }, modified, locked: flags & 1 != 0, index: usize::MAX, hidden: Some(at) }));
    }
    // Every entry the library has must be there (once), or this isn't the directory it read.
    (hidden && found == known.len()).then_some(records)
}

/// A zip entry's name: UTF-8 when it is (newer zips, and older ones with a Unicode name added),
/// otherwise in the PC's own old code page, as Windows' own zip folders and 7-Zip read it
/// (Russian, Japanese or Greek names from an older Windows zip).
fn zip_name(raw: &[u8]) -> String {
    if let Ok(name) = std::str::from_utf8(raw) {
        return name.to_string();
    }
    use windows::Win32::Globalization::{MultiByteToWideChar, CP_OEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS};
    // SAFETY: both buffers are slices the call only reads and writes within.
    let len = unsafe { MultiByteToWideChar(CP_OEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), raw, None) };
    let mut wide = vec![0u16; len.max(0) as usize];
    let len = unsafe { MultiByteToWideChar(CP_OEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), raw, Some(&mut wide)) };
    wide.truncate(len.max(0) as usize);
    String::from_utf16_lossy(&wide)
}

fn open_7z(archive: &str) -> Result<(sevenz_rust2::Archive, BufReader<Source>), String> {
    let file = open_source(archive)?;
    let mut source = BufReader::new(file);
    // A 7z can hide its list of names behind the password too: then it can't even be listed
    // without one. (A password given for one that doesn't hide them is simply not needed here.)
    let password = password_for(archive);
    let given = password.as_deref().map_or_else(sevenz_rust2::Password::empty, sevenz_rust2::Password::new);
    match sevenz_rust2::Archive::read(&mut source, &given) {
        Ok(a) => Ok((a, source)),
        Err(sevenz_rust2::Error::PasswordRequired) if password.is_none() => Err(needs_password(archive, false)),
        Err(e) if password.is_some() => {
            // Wrong password, or damaged? Read without one: a 7z that hides its names says so.
            let _ = source.seek(io::SeekFrom::Start(0));
            match sevenz_rust2::Archive::read(&mut source, &sevenz_rust2::Password::empty()) {
                Err(sevenz_rust2::Error::PasswordRequired) => Err(needs_password(archive, true)),
                _ => Err(sevenz_error(&e)),
            }
        }
        Err(e) => Err(sevenz_error(&e)),
    }
}

fn list_7z(a: &sevenz_rust2::Archive) -> Vec<Item> {
    let mut items = Vec::with_capacity(a.files.len());
    for (index, f) in a.files.iter().enumerate() {
        if f.is_anti_item {
            continue;
        }
        let Some(path) = clean_name(&f.name) else { continue };
        let block = a.stream_map.file_block_index.get(index).copied().flatten().and_then(|b| a.blocks.get(b));
        items.push(Item {
            path,
            is_dir: f.is_directory,
            size: if f.is_directory { 0 } else { f.size },
            modified: if f.has_last_modified_date { u64::from(f.last_modified_date) } else { 0 },
            locked: block.is_some_and(|b| b.coders.iter().any(|c| c.encoder_method_id() == SEVENZ_AES)),
            index,
            hidden: None,
        });
    }
    number_alike(&mut items);
    items
}

/// Opens a .rar file and reads its list of names (with the password typed for it, when it hides
/// them behind one).
/// A rar file split into parts (game.part1.rar, game.part2.rar...) is read from its first part
/// on, whichever part was opened, with all the parts after it that are there.
fn open_rar(archive: &str) -> Result<RarSet, String> {
    let password = password_for(archive);
    let read = |path: &str| -> Result<rars::Archive, String> {
        let file = File::open(path).map_err(|e| open_error(&e))?;
        let options = rars::ArchiveReadOptions::with_optional_password(password.as_deref().map(str::as_bytes));
        rars::ArchiveReader::read_reader_with_options(BufReader::new(RarFile(file)), options).map_err(|e| rar_error(archive, &e))
    };
    let opened = read(archive)?;
    if !opened.is_volume() {
        let members = opened.members().collect();
        return Ok(RarSet { parts: vec![opened], paths: vec![archive.to_string()], members, missing: None });
    }
    let (first_path, first) = if opened.is_first_volume() == Some(false) {
        let path = first_part(archive).filter(|p| folder::is_file(p)).ok_or_else(|| "This is a later part of a split rar file. Glint can't find its first part.".to_string())?;
        let first = read(&path)?;
        (path, first)
    } else {
        (archive.to_string(), opened)
    };
    let mut parts = vec![first];
    let mut paths = vec![first_path];
    for index in 1..MOST_PARTS {
        let Some(next) = parts[0].volume_path(Path::new(&paths[0]), index) else { break };
        let next = next.to_string_lossy().into_owned();
        if !folder::is_file(&next) {
            // The last part there says more come after it (or ends partway through a file): the
            // files in the missing ones would just not show, so it's said instead.
            let last = parts.last();
            if last.is_some_and(more_parts) || last.and_then(|p| p.members().last()).is_some_and(|m| m.meta.is_split_after) {
                return Err(format!("\u{201c}{}\u{201d} is missing.", folder::file_name(&next)));
            }
            break;
        }
        parts.push(read(&next)?);
        paths.push(next);
    }
    let members = if parts.len() == 1 { parts[0].members().collect() } else { rars::volume_members(&parts).map_err(|e| rar_error(archive, &e))? };
    Ok(RarSet { parts, paths, members, missing: None })
}

/// A rar file as it's read: just the file, but [`count`] can stop it.
struct RarFile(File);

impl Read for RarFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = watched(buf.len())?;
        self.0.read(&mut buf[..n])
    }
}

impl Seek for RarFile {
    fn seek(&mut self, to: io::SeekFrom) -> io::Result<u64> {
        self.0.seek(to)
    }
}

/// Whether a part of a split rar says another part comes after it.
fn more_parts(part: &rars::Archive) -> bool {
    match part {
        rars::Archive::Rar50Plus(a) => a.blocks.iter().any(|b| matches!(b, rars::rar50::Block::End(end) if end.has_next_volume())),
        rars::Archive::Rar15To40(a) => a.blocks.iter().any(|b| matches!(b, rars::rar15_40::Block::End(end) if end.has_next_volume())),
        _ => false,
    }
}

/// At most this many parts of a split rar are read.
const MOST_PARTS: usize = 10_000;

/// The first part of a split rar named by parts ("game.part3.rar" gives "game.part1.rar", or
/// "game.part01.rar" when the numbers have two digits).
fn first_part(path: &str) -> Option<String> {
    let stem = path.len().checked_sub(4).filter(|&n| path.is_char_boundary(n) && path[n..].eq_ignore_ascii_case(".rar")).map(|n| &path[..n])?;
    let digits = stem.bytes().rev().take_while(u8::is_ascii_digit).count();
    let at = stem.len() - digits;
    if digits == 0 || !stem[..at].to_ascii_lowercase().ends_with(".part") {
        return None;
    }
    Some(format!("{}{:0width$}.rar", &stem[..at], 1, width = digits))
}

/// A rar file, or all the parts there are of one split into parts, with the files in it (a file
/// that runs over several parts is one).
struct RarSet {
    parts: Vec<rars::Archive>,
    /// Each part's file.
    paths: Vec<String>,
    members: Vec<rars::ArchiveMember>,
    /// The next part's file name, when the last part there ends partway through a file and the
    /// next one isn't there.
    missing: Option<String>,
}

/// What to do with a file of a rar as the unpacker gets to it.
enum RarStep {
    /// Unpack it into this.
    Take(Box<dyn Write>),
    Skip,
    /// Stop here: nothing more is wanted.
    Stop,
}

impl RarSet {
    /// Whether it's packed solid: then the files before the one wanted have to be unpacked (and
    /// thrown away) to get to it. (The first file of a solid rar isn't marked solid itself, so
    /// a file that isn't marked can't be skipped either.)
    fn solid(&self) -> bool {
        self.members.iter().any(rars::ArchiveMember::is_solid)
    }

    /// How many bytes the unpacker goes through to get the file at `index` (its place in
    /// `members`) out: in a solid rar, or one in parts, every file before it as well (see
    /// [`RarSet::run`]); otherwise just the file itself.
    fn cost_to(&self, index: usize) -> u64 {
        let size = |m: &rars::ArchiveMember| if m.meta.is_directory || m.meta.is_redirection || m.meta.is_split_before { 0 } else { m.meta.unpacked_size };
        if self.solid() || self.parts.len() > 1 {
            self.members.iter().take(index.saturating_add(1)).map(size).sum()
        } else {
            self.members.get(index).map_or(0, size)
        }
    }

    /// Each name, with where it comes (in order) among the files: the unpacker names the file
    /// it's at, and this says which one that is, even when a name comes twice.
    fn names(&self) -> HashMap<&[u8], std::collections::VecDeque<usize>> {
        let mut names: HashMap<&[u8], std::collections::VecDeque<usize>> = HashMap::new();
        for (index, m) in self.members.iter().enumerate() {
            names.entry(&m.meta.name).or_default().push_back(index);
        }
        names
    }

    /// How many of `workers` threads may unpack files of it at the same time. Only in a rar that
    /// isn't solid, and is in one piece, can a file be got at without unpacking what's before it.
    /// Each thread keeps as much of what it unpacked as the rar's dictionary is big (gigabytes, in
    /// some), so there are no more of them than have room in a quarter of the memory free now.
    fn unpackers(&self, workers: usize, wanted: &[(&Item, &Path)]) -> usize {
        use rars::ArchiveMemberDetail as D;
        const MB: u64 = 1 << 20;
        if workers < 2 || self.solid() || self.parts.len() > 1 {
            return 1;
        }
        let needs = |item: &Item| match self.members.get(item.index).map(|m| &m.detail) {
            // (Its place may move once as it grows; and up to 16 MB of a file is unpacked before
            // it's written.)
            Some(D::Rar50Plus { compression_info, .. }) => rar5_dictionary(*compression_info).min(item.size).saturating_mul(2) + 32 * MB,
            // (4 MB, but one way of packing text takes far more, and only says so in the data.)
            _ => 96 * MB,
        };
        let most = wanted.iter().map(|(item, _)| needs(item)).max().unwrap_or(MB);
        let room = free_memory().map_or(4, |free| free / 4 / most);
        workers.min(usize::try_from(room).unwrap_or(usize::MAX)).max(1)
    }

    /// The error for a wanted file that runs on into a part that isn't there.
    fn cut_off(&self, item: &Item) -> Option<String> {
        if !self.members.get(item.index).is_some_and(|m| m.meta.is_split_after) {
            return None;
        }
        Some(match &self.missing {
            Some(part) => format!("\u{201c}{part}\u{201d} is missing."),
            None => format!("\u{201c}{}\u{201d} goes on in a part of this rar file that Glint can't find.", folder::file_name(&item.path)),
        })
    }

    /// Runs the unpacker over it, from the start: `decide` says what to do with each file (by its
    /// place in `members`) as it gets to it.
    fn run(&self, password: Option<&str>, decide: &mut dyn FnMut(usize) -> RarStep) -> rars::Result<()> {
        let mut names = self.names();
        let options = rars::ArchiveReadOptions::with_optional_password(password.map(str::as_bytes)).with_threads(1);
        if self.parts.len() == 1 {
            let solid = self.solid();
            return self.parts[0]
                .extract_with_control(options, |m| {
                    use rars::ExtractionDecision as D;
                    let Some(index) = names.get_mut(m.meta.name.as_slice()).and_then(std::collections::VecDeque::pop_front) else { return Ok(D::Skip) };
                    Ok(match decide(index) {
                        RarStep::Take(out) => D::Extract(out),
                        RarStep::Stop => D::Stop,
                        RarStep::Skip if solid => D::Extract(Box::new(io::sink())),
                        RarStep::Skip => D::Skip,
                    })
                })
                .map(|_| ());
        }
        // Parts: every file is unpacked as it comes (thrown away when not wanted), up to the last
        // one wanted.
        let mut stopped = false;
        let result = rars::extract_volumes_to_with_options(&self.parts, options, |meta| {
            let Some(index) = names.get_mut(meta.name.as_slice()).and_then(std::collections::VecDeque::pop_front) else { return Ok(Box::new(io::sink()) as Box<dyn Write>) };
            match decide(index) {
                RarStep::Take(out) => Ok(out),
                RarStep::Skip => Ok(Box::new(io::sink())),
                RarStep::Stop => {
                    stopped = true;
                    Err(rars::Error::InvalidHeader("stopped"))
                }
            }
        });
        match result {
            Err(_) if stopped => Ok(()),
            r => r,
        }
    }
}

/// How big the dictionary of a RAR 5 or 7 file is, from its "compression information" field.
fn rar5_dictionary(info: u64) -> u64 {
    // (Bits 0-5: the version of the packing, 1 for RAR 7, whose sizes also come in 32nds.)
    let newer = info & 0x3F != 0;
    let base = 0x2_0000u64 << ((info >> 10) & if newer { 0x1F } else { 0x0F });
    if newer { base + base / 32 * ((info >> 15) & 0x1F) } else { base }
}

fn list_rar(set: &RarSet) -> Vec<Item> {
    let mut items = Vec::new();
    for (index, m) in set.members.iter().enumerate() {
        // (Links and the rest of a file begun in an earlier part aren't files of their own here.)
        if m.meta.is_redirection || m.meta.is_split_before {
            continue;
        }
        let Ok(raw) = m.decoded_name(None) else { continue };
        let Some(path) = clean_name(&zip_name(&raw)) else { continue };
        let is_dir = m.meta.is_directory;
        let modified = m.meta.modification_time().map_or(0, |t| unix_to_filetime(t.unix_seconds(), t.nanoseconds()));
        items.push(Item { path, is_dir, size: if is_dir { 0 } else { m.meta.unpacked_size }, modified, locked: m.meta.is_encrypted, index, hidden: None });
    }
    number_alike(&mut items);
    items
}

/// A FILETIME from Unix time.
fn unix_to_filetime(seconds: i64, nanos: u32) -> u64 {
    const FROM_1601: i64 = 11_644_473_600;
    let ticks = (seconds + FROM_1601).saturating_mul(10_000_000).saturating_add(i64::from(nanos / 100));
    u64::try_from(ticks).unwrap_or(0)
}

fn rar_error(archive: &str, e: &rars::Error) -> String {
    use rars::ErrorKind as K;
    match e.kind() {
        K::PasswordRequired => needs_password(archive, false),
        K::BadPassword => needs_password(archive, true),
        K::UnsupportedFeature | K::UnsupportedFormat => "This rar file uses a kind of packing Glint can't read yet.".to_string(),
        K::Io => match e.root_cause() {
            rars::Error::Io(io) if io.kind == io::ErrorKind::PermissionDenied => "Glint isn't allowed to open this archive.".to_string(),
            _ => DAMAGED_RAR.to_string(),
        },
        _ => DAMAGED_RAR.to_string(),
    }
}

// ---------------------------------------------------------------- passwords

/// An archive Glint needs a password for before it can go on: the window asks for it and tries
/// again ([`take_ask`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    /// The archive file the password is for (for an archive inside another one, its copy in
    /// Glint's temporary folder).
    pub archive: String,
    /// Its name, as shown.
    pub name: String,
    /// The password typed for it was wrong.
    pub wrong: bool,
}

/// Passwords typed while Glint runs, by archive file (in lower case). Only ever in memory.
static PASSWORDS: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());
/// How many archives' passwords are kept at most (the oldest goes).
const PASSWORDS_KEPT: usize = 32;

thread_local! {
    /// The archive the last error on this thread wanted a password for.
    static ASKED: RefCell<Option<Ask>> = const { RefCell::new(None) };
}

/// Keeps `password` for the archive file `archive` until Glint closes.
pub fn set_password(archive: &str, password: &str) {
    forget_listing(archive);
    let key = archive.to_lowercase();
    let Ok(mut known) = PASSWORDS.lock() else { return };
    known.retain(|(k, _)| *k != key);
    if known.len() >= PASSWORDS_KEPT {
        known.remove(0);
    }
    known.push((key, password.to_string()));
}

fn password_for(archive: &str) -> Option<String> {
    let key = archive.to_lowercase();
    PASSWORDS.lock().ok()?.iter().find(|(k, _)| *k == key).map(|(_, p)| p.clone())
}

fn forget_password(archive: &str) {
    forget_listing(archive);
    let key = archive.to_lowercase();
    if let Ok(mut known) = PASSWORDS.lock() {
        known.retain(|(k, _)| *k != key);
    }
}

/// Which archive the last error on this thread (of reading, extracting, opening an item...) wanted
/// a password for, if that was why it failed. Taking it clears it: call it after each call to this
/// module that can fail.
pub fn take_ask() -> Option<Ask> {
    ASKED.with(|a| a.borrow_mut().take())
}

/// The error for an archive that needs a password (`wrong`: the one typed is wrong, and forgotten),
/// noted for [`take_ask`].
fn needs_password(archive: &str, wrong: bool) -> String {
    if wrong {
        forget_password(archive);
    }
    let name = folder::file_name(archive).to_string();
    let text = if wrong { format!("Wrong password for \u{201c}{name}\u{201d}.") } else { format!("\u{201c}{name}\u{201d} has a password.") };
    ASKED.with(|a| *a.borrow_mut() = Some(Ask { archive: archive.to_string(), name, wrong }));
    text
}

/// Gives every file a path of its own. An archive can hold the same name twice in one folder (a
/// file added again, or names that differ only in capitals, from a Linux zip), and a file can
/// have the name of a folder there. Windows keeps only one of each, so the first keeps its name
/// and the later ones are numbered as Windows numbers copies ("notes (2).txt", "notes (3).txt"),
/// never taking a name another item already has. The list then shows each of them, and opening,
/// copying or extracting one takes out its own data. Folders listed twice stay one folder.
fn number_alike(items: &mut [Item]) {
    // Every folder, named or only implied by the paths under it.
    let mut dirs: HashSet<String> = HashSet::new();
    for item in items.iter() {
        let parts: Vec<&str> = item.parts().collect();
        let implied = if item.is_dir { parts.len() } else { parts.len() - 1 };
        for n in 1..=implied {
            dirs.insert(folded(&parts[..n]));
        }
    }
    // Every file's own name, so a number given to one never takes a name that comes later.
    let mut taken: HashSet<String> = items.iter().filter(|i| !i.is_dir).map(|i| fold(&i.path)).collect();
    let mut kept: HashSet<String> = HashSet::new();
    for item in items.iter_mut().filter(|i| !i.is_dir) {
        let key = fold(&item.path);
        if !dirs.contains(&key) && kept.insert(key) {
            continue;
        }
        let (parent, name) = match item.path.rfind('\\') {
            Some(i) => (&item.path[..=i], &item.path[i + 1..]),
            None => ("", item.path.as_str()),
        };
        let name = free_name(name, false, |n| {
            let k = fold(&format!("{parent}{n}"));
            taken.contains(&k) || dirs.contains(&k)
        });
        item.path = format!("{parent}{name}");
        taken.insert(fold(&item.path));
        kept.insert(fold(&item.path));
    }
}

/// Reads the folder `inner` of the archive (`\` separators, "" for its root) as a [`Folder`] whose
/// path is `full_path`. Folders that only show up in the names of the files in them are listed too
/// (many zips have no entries for folders). Never panics; problems end up in `Folder::error`.
/// An archive inside the archive (`outer.zip\sub\inner.zip\docs`) is read like any other folder of
/// it: see [`resolve`].
pub fn read(archive: &str, inner: &str, full_path: &str) -> Folder {
    let start = Instant::now();
    let mut f = Folder { path: full_path.to_string(), ..Default::default() };
    let listed = resolve(archive, inner).and_then(|(real, inner)| {
        let (items, locked, visit) = list_for_browsing(&real)?;
        f.visit = visit;
        // (What `change` would refuse there, noted for the menus and keys.)
        let why = if real != archive {
            Some(NESTED_NOTE)
        } else if kind_of(&real) == Some(Kind::Rar) {
            Some(edit::RAR)
        } else if split_base(&real).is_some() {
            Some(edit::SPLIT)
        } else if locked {
            Some(edit::LOCKED)
        } else {
            None
        };
        note_cant_change(full_path, why);
        children(&items, &inner)
    });
    match listed {
        Ok(entries) => f.entries = entries,
        Err(msg) => f.error = Some(msg),
    }
    f.ask = take_ask().filter(|_| f.error.is_some());
    f.read_ms = start.elapsed().as_secs_f64() * 1000.0;
    f
}

/// The folder of an archive a tab shows has one of these ([`Folder::visit`]): as long as there is
/// one, the archive's list stays in memory, so going from folder to folder in it doesn't read it
/// again each time (a second or more, for 100,000 files). Once no tab shows the archive any more,
/// the list goes with the last of these. Only one archive's list is ever kept.
#[derive(Debug)]
pub struct Visit(());

/// The list of the archive being looked at.
struct Kept {
    /// The archive file, in lower case, and its size and date when it was listed: a changed one is
    /// listed again.
    archive: String,
    stamp: (u64, SystemTime),
    items: Arc<Vec<Item>>,
    /// Whether any of the items needs a password.
    locked: bool,
    visit: std::sync::Weak<Visit>,
}

static KEPT: Mutex<Option<Kept>> = Mutex::new(None);

impl Drop for Visit {
    fn drop(&mut self) {
        let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
        let gone = kept.take_if(|k| k.visit.strong_count() == 0);
        // (A long list takes a moment to go: nobody waits for that.)
        drop(kept);
        drop(gone);
    }
}

/// Forgets the list of this archive, if it's the one kept: it was changed, or its password was.
fn forget_listing(archive: &str) {
    let key = archive.to_lowercase();
    let gone = KEPT.lock().unwrap_or_else(|e| e.into_inner()).take_if(|k| k.archive == key);
    drop(gone);
}

/// What's in the archive file `archive`, whether any of it is locked, and what keeps this list for
/// the next folder looked at (None when it isn't kept: an archive in several files, or one that
/// changed a moment ago and may be changing still).
#[allow(clippy::type_complexity)]
fn list_for_browsing(archive: &str) -> Result<(Arc<Vec<Item>>, bool, Option<Arc<Visit>>), String> {
    /// A file's date can be up to two seconds off (on a USB stick): two changes within that look the same.
    const SETTLED: Duration = Duration::from_secs(3);
    let stamp = || std::fs::metadata(archive).ok().and_then(|m| Some((m.len(), m.modified().ok()?)));
    let key = archive.to_lowercase();
    let before = stamp();
    let known = {
        let kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
        // (The visit goes out of here with the list: ended in here, it would wait for this very lock.)
        kept.as_ref().filter(|k| k.archive == key && Some(k.stamp) == before).and_then(|k| Some((k.visit.upgrade()?, k.items.clone(), k.locked)))
    };
    if let Some((visit, items, locked)) = known {
        return Ok((items, locked, Some(visit)));
    }
    let (opened, items) = list(archive)?;
    let in_parts = split_base(archive).is_some() || matches!(&opened, Opened::Rar(set) if set.parts.len() > 1);
    drop(opened);
    let locked = items.iter().any(|i| i.locked);
    let items = Arc::new(items);
    let settled = |at: SystemTime| at.elapsed().is_ok_and(|age| age > SETTLED);
    let Some(stamp) = before.filter(|b| !in_parts && settled(b.1) && stamp() == before) else { return Ok((items, locked, None)) };
    let visit = Arc::new(Visit(()));
    let new = Kept { archive: key, stamp, items: items.clone(), locked, visit: Arc::downgrade(&visit) };
    let old = KEPT.lock().unwrap_or_else(|e| e.into_inner()).replace(new);
    drop(old);
    Ok((items, locked, Some(visit)))
}

/// Why Cut, Rename and Delete can't work in a folder of an archive in another archive (`change`
/// refuses those), in one short sentence.
pub const NESTED_NOTE: &str = "Glint can't change an archive inside another archive.";

/// Folders of archives Glint can't change, as reading them found (the folder's path in lower case,
/// and why): inside an archive in another archive, or in an archive with password-protected items.
/// Noted on the thread that reads the folder, so the menus can grey out Cut, Rename and Delete
/// there, and the keys say why, without opening the archive again on the window's thread. Only
/// the last few are kept.
static CANT_CHANGE: std::sync::Mutex<Vec<(String, &'static str)>> = std::sync::Mutex::new(Vec::new());
const CANT_CHANGE_KEPT: usize = 16;

fn note_cant_change(folder_path: &str, why: Option<&'static str>) {
    if folder_path.is_empty() {
        return;
    }
    let key = folder_path.trim_end_matches('\\').to_lowercase();
    let Ok(mut known) = CANT_CHANGE.lock() else { return };
    known.retain(|(k, _)| *k != key);
    if let Some(why) = why {
        if known.len() >= CANT_CHANGE_KEPT {
            known.remove(0);
        }
        known.push((key, why));
    }
}

/// Why the items of this folder of an archive (as on screen) can't be cut, renamed or deleted,
/// when reading it found that. None for everything else.
pub fn cant_change(folder_path: &str) -> Option<&'static str> {
    let key = folder_path.trim_end_matches('\\').to_lowercase();
    CANT_CHANGE.lock().ok()?.iter().find(|(k, _)| *k == key).map(|&(_, why)| why)
}

/// The direct children of `inner` among the archive's items.
fn children(items: &[Item], inner: &str) -> Result<Vec<Entry>, String> {
    let want = inner_parts(inner);
    let n = want.len();
    let mut found = n == 0;
    let mut is_a_file = false;
    let mut entries: Vec<Entry> = Vec::new();
    // (lower-case name, is folder) -> where in `entries`.
    let mut seen: HashMap<(String, bool), usize> = HashMap::new();
    let mut types = folder::Types::default();
    for item in items {
        let Some(parts) = under(item, &want) else { continue };
        if parts.len() == n {
            if item.is_dir {
                found = true;
            } else {
                is_a_file = true;
            }
            continue;
        }
        found = true;
        let name = parts[n];
        let direct = parts.len() == n + 1;
        let is_dir = !direct || item.is_dir;
        let key = (name.to_lowercase(), is_dir);
        match seen.get(&key) {
            // A folder seen before through a file inside it, now with its own entry: take its time.
            Some(&i) if direct => {
                entries[i].modified = item.modified;
                entries[i].size = if is_dir { 0 } else { item.size };
            }
            Some(_) => {}
            None => {
                let (size, modified) = if direct { (if is_dir { 0 } else { item.size }, item.modified) } else { (0, 0) };
                seen.insert(key, entries.len());
                entries.push(entry(name, is_dir, size, modified, &mut types));
            }
        }
    }
    if found {
        Ok(entries)
    } else if is_a_file {
        Err(folder::NOT_A_FOLDER.to_string())
    } else {
        Err(format!("There's no folder called \u{201c}{}\u{201d} in this archive.", want.join("\\")))
    }
}

fn entry(name: &str, is_dir: bool, size: u64, modified: u64, types: &mut folder::Types) -> Entry {
    let name: Arc<str> = name.into();
    let lower = folder::lower_of(&name);
    let about = types.of(&lower, is_dir);
    Entry {
        name,
        lower,
        kind: if is_dir { EntryKind::Folder } else { EntryKind::File },
        size,
        modified,
        created: 0,
        attributes: if is_dir { ATTR_DIRECTORY } else { 0 },
        about,
        rare: None,
    }
}

// ---------------------------------------------------------------- counting

/// What [`count`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Contents {
    Items(usize),
    /// Its list of names is behind a password that hasn't been typed.
    Locked,
    /// It can't be read, or it's so big that listing it would take too long.
    Unknown,
    /// `stop` said so.
    Stopped,
}

/// Counting gives up after this long.
const COUNT_FOR: Duration = Duration::from_secs(3);
/// ...or after reading this much of a zip: a list of about 200,000 files, however many gigabytes
/// they are. Listing more would take hundreds of megabytes of memory for one line of text.
const COUNT_ZIP: u64 = 16 << 20;
/// ...or this much of a 7z, whose list is packed itself (it unpacks to several times this).
const COUNT_7Z: u64 = 2 << 20;

/// The limits of a [`count`] under way on this thread: every read of an archive asks [`watched`].
struct Watch {
    until: Instant,
    /// How much more may be read.
    left: u64,
    stop: Box<dyn Fn() -> bool>,
    /// Why it ended early, if it did.
    ended: Option<Contents>,
}

thread_local! {
    static WATCH: RefCell<Option<Watch>> = const { RefCell::new(None) };
}

/// How many of `wanted` bytes may be read now: all of them, except while [`count`] runs, when it's
/// at most what its limits leave (and an error once they're used up, or it was stopped).
fn watched(wanted: usize) -> io::Result<usize> {
    WATCH.with(|w| {
        let mut w = w.borrow_mut();
        let Some(w) = w.as_mut() else { return Ok(wanted) };
        if w.ended.is_none() {
            if (w.stop)() {
                w.ended = Some(Contents::Stopped);
            } else if w.left == 0 || Instant::now() >= w.until {
                w.ended = Some(Contents::Unknown);
            }
        }
        if w.ended.is_some() {
            return Err(io::Error::other("stopped"));
        }
        // (A little at a time, so a slow drive doesn't keep it past its limits.)
        let n = wanted.min(usize::try_from(w.left).unwrap_or(usize::MAX)).min(256 * 1024);
        w.left -= n as u64;
        Ok(n)
    })
}

/// How many items the archive file `path` shows when it's opened: the files and folders at its top
/// level, as [`read`] lists them. It never unpacks a file, never asks for a password, and gives up
/// on one that's too big. `stop` is asked as it goes along.
pub fn count(path: &str, stop: Box<dyn Fn() -> bool>) -> Contents {
    let kind = kind_of(path);
    let left = match kind {
        Some(Kind::Zip) => COUNT_ZIP,
        // (A 7z says at its start how long its list is.)
        Some(Kind::SevenZ) if sevenz_list_size(path).is_some_and(|n| n <= COUNT_7Z) => COUNT_7Z,
        // A rar has no list: it's gone through from file to file, so only the time counts.
        Some(Kind::Rar) => u64::MAX,
        _ => return Contents::Unknown,
    };
    WATCH.with(|w| *w.borrow_mut() = Some(Watch { until: Instant::now() + COUNT_FOR, left, stop, ended: None }));
    let listed = list(path).map(|(_, items)| top_level(&items));
    let ended = WATCH.with(|w| w.borrow_mut().take()).and_then(|w| w.ended);
    // (Taken in every case, so that nobody asks the person for it.)
    let locked = take_ask().is_some();
    match (ended, listed) {
        (Some(why), _) => why,
        (None, Ok(n)) => Contents::Items(n),
        (None, Err(_)) if locked => Contents::Locked,
        (None, Err(_)) => Contents::Unknown,
    }
}

/// How long a 7z's list of names is, packed as it is, by what the file's start says.
fn sevenz_list_size(path: &str) -> Option<u64> {
    let mut start = [0u8; 32];
    open_source(path).ok()?.read_exact(&mut start).ok()?;
    start[20..28].try_into().ok().map(u64::from_le_bytes)
}

/// How many items [`children`] gives for the archive's top level.
fn top_level(items: &[Item]) -> usize {
    let mut seen: HashSet<(String, bool)> = HashSet::new();
    for item in items {
        let mut parts = item.parts();
        let Some(name) = parts.next() else { continue };
        seen.insert((name.to_lowercase(), item.is_dir || parts.next().is_some()));
    }
    seen.len()
}

/// Whether a password was typed for the archive file `path` while Glint runs.
pub fn has_password(path: &str) -> bool {
    password_for(path).is_some()
}

// ---------------------------------------------------------------- archives inside archives

/// Where a path inside an archive really is when it goes through another archive kept in it
/// (`sub\inner.zip\docs` in outer.zip): the archive file to open and the path inside that one.
/// Each archive on the way is taken out to Glint's temporary folder ([`nested_copy`]), as deep as
/// the path goes; Up, Back and the path bar keep the whole path, so going up from inner.zip lands
/// back in outer.zip's `sub`. A path that ends at an archive means the inside of it (to list it;
/// [`by_archive`] looks up an item's folder, so copying one takes the file itself). A plain path
/// comes back as it is.
fn resolve(archive: &str, inner: &str) -> Result<(String, String), String> {
    let mut archive = archive.to_string();
    let mut parts: Vec<String> = inner_parts(inner).into_iter().map(str::to_string).collect();
    'deeper: loop {
        // Only parts named like an archive can be one: a plain path costs no listing.
        let named: Vec<usize> = (1..=parts.len()).filter(|&n| is_archive_name(&parts[n - 1])).collect();
        if named.is_empty() {
            break;
        }
        let (mut opened, items) = list(&archive)?;
        for n in named {
            let key = fold(&parts[..n].join("\\"));
            // (A folder named "x.zip" is just a folder.)
            if let Some(at) = items.iter().position(|i| !i.is_dir && fold(&i.path) == key) {
                archive = nested_copy(&archive, &mut opened, &items, at)?;
                parts.drain(..n);
                continue 'deeper;
            }
        }
        break;
    }
    Ok((archive, parts.join("\\")))
}

/// The archive `items[at]` of `archive`, taken out to Glint's temporary folder to be looked into:
/// once, as later visits find it there (it's kept with the archive's other take-outs, under a name
/// made from its path inside, so a changed outer archive gets a new copy). It's unpacked to a
/// folder of its own first and then moved into place, so a copy that's there is always whole.
fn nested_copy(archive: &str, opened: &mut Opened, items: &[Item], at: usize) -> Result<String, String> {
    let item = &items[at];
    let name = folder::file_name(&item.path);
    let home = temp_home(archive)?.join("inside").join(format!("{:012x}", fnv(fold(&item.path).bytes()) >> 16));
    let copy = home.join(name);
    let whole = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() == item.size);
    if whole(&copy) {
        // (Its own mark may be older than the archive's: marked, or cleared in its Properties, since.)
        let mark = Mark::of(archive, opened);
        if mark.as_ref().map(|m| m.text.as_slice()) != read_mark(&copy).as_ref().map(|(_, text)| text.as_slice()) {
            match mark {
                Some(mark) => mark.put_on(&copy),
                None => _ = std::fs::remove_file(mark_stream(&copy)),
            }
        }
        return Ok(copy.to_string_lossy().into_owned());
    }
    let fresh = temp_dir_for(archive)?;
    let out = Path::new(&fresh).join(name);
    let made = unpack(archive, opened, items, &[(at, out.clone())], &Meter::new(0));
    let moved = made.and_then(|()| {
        std::fs::create_dir_all(&home).map_err(|e| write_error(&home, &e))?;
        // (Another window may have put it there meanwhile: then that one is used.)
        match std::fs::rename(&out, &copy) {
            Ok(()) => Ok(()),
            Err(_) if whole(&copy) => Ok(()),
            Err(e) => Err(write_error(&copy, &e)),
        }
    });
    let _ = std::fs::remove_file(&out);
    let _ = std::fs::remove_dir(&fresh);
    moved.map(|()| copy.to_string_lossy().into_owned())
}

// ---------------------------------------------------------------- extracting

/// Extracts these items of the archive (paths inside it; a folder brings everything under it)
/// into the real folder `dest_dir`, laid out as they are under their parent inside the archive.
/// Nothing already there is replaced (that's an error instead). Returns the full paths of the
/// top-level items written. Items inside an archive in the archive are taken from that one
/// ([`resolve`]). (Used for Glint's temporary folder: to open, copy or drag items out of an
/// archive.)
pub fn extract(archive: &str, inner_items: &[String], dest_dir: &str) -> Result<Vec<String>, String> {
    let mut tops = Vec::new();
    for (real, those) in by_archive(archive, inner_items)? {
        tops.extend(extract_from(&real, &those, dest_dir)?);
    }
    Ok(tops)
}

/// Paths inside `archive`, by the archive file each is really in ([`resolve`]) - the same one
/// for all, as a rule (they're from one folder) - in the order asked for.
fn by_archive(archive: &str, inner_items: &[String]) -> Result<Vec<(String, Vec<String>)>, String> {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    // Each folder is looked up once, not once for each of thousands of items in it.
    let mut folders: HashMap<String, (String, String)> = HashMap::new();
    for item in inner_items {
        let mut parts = inner_parts(item);
        let name = parts.pop().unwrap_or("");
        let parent = parts.join("\\");
        let (real, at) = match folders.get(&fold(&parent)) {
            Some(known) => known.clone(),
            None => {
                let found = resolve(archive, &parent)?;
                folders.insert(fold(&parent), found.clone());
                found
            }
        };
        let inner = if at.is_empty() { name.to_string() } else { format!("{at}\\{name}") };
        match groups.iter_mut().find(|(a, _)| *a == real) {
            Some((_, those)) => those.push(inner),
            None => groups.push((real, vec![inner])),
        }
    }
    Ok(groups)
}

/// [`extract`] from one archive file.
fn extract_from(archive: &str, inner_items: &[String], dest_dir: &str) -> Result<Vec<String>, String> {
    let (mut opened, items) = list(archive)?;
    extract_listed(archive, &mut opened, &items, inner_items, dest_dir)
}

/// [`extract_from`] an archive already listed.
fn extract_listed(archive: &str, opened: &mut Opened, items: &[Item], inner_items: &[String], dest_dir: &str) -> Result<Vec<String>, String> {
    let wants: Vec<Vec<&str>> = inner_items.iter().map(|w| inner_parts(w)).collect();
    // The items each wanted path has (it and what's under it), found in one go through the archive:
    // a go for each one asked for took minutes for thousands of them.
    let mut found: HashMap<String, Vec<usize>> = wants.iter().map(|w| (folded(w), Vec::new())).collect();
    let depths: BTreeSet<usize> = wants.iter().map(Vec::len).collect();
    for (i, item) in items.iter().enumerate() {
        let parts: Vec<&str> = item.parts().collect();
        for &n in depths.iter().take_while(|&&n| n <= parts.len()) {
            if let Some(those) = found.get_mut(&folded(&parts[..n])) {
                those.push(i);
            }
        }
    }
    // (item index in `items`, where it goes under dest_dir)
    let mut plan: Vec<(usize, PathBuf)> = Vec::new();
    let mut planned = BTreeSet::new();
    let mut tops: Vec<String> = Vec::new();
    let mut top_names: HashSet<String> = HashSet::new();
    for want in &wants {
        // Everything keeps its path from the wanted item's parent down; for the root, everything.
        let keep_from = want.len().saturating_sub(1);
        let those = &found[&folded(want)];
        if those.is_empty() {
            return Err(format!("\u{201c}{}\u{201d} isn't in this archive.", want.join("\\")));
        }
        for &i in those {
            let parts: Vec<&str> = items[i].parts().collect();
            let top = folder::join(dest_dir, parts[keep_from]);
            if top_names.insert(folded(&[&top])) {
                tops.push(top);
            }
            if planned.insert(i) {
                plan.push((i, inside(dest_dir, &parts[keep_from..])?));
            }
        }
    }
    unpack(archive, opened, items, &plan, &Meter::new(0))?;
    Ok(tops)
}

/// How many bytes taking these items out with [`extract`] unpacks: every file under a wanted
/// folder (the list shows folders as 0 bytes), and in a 7z also what's packed before them in their
/// block, which is unpacked (and thrown away) to get to them. So a big take-out can be told apart
/// before it starts. (Glint itself asks [`extract_at_most`], which reads each archive once.)
#[cfg(test)]
fn unpack_size(archive: &str, inner_items: &[String]) -> Result<u64, String> {
    let mut size = 0;
    for (real, those) in by_archive(archive, inner_items)? {
        let (opened, items) = list(&real)?;
        size += unpack_size_in(&opened, &items, &those);
    }
    Ok(size)
}

/// [`extract`] to a new folder of Glint's temporary folder ([`temp_dir_for`]), but only when that
/// unpacks no more than `most` bytes (counted as `unpack_size` counts them): otherwise `too_much` is the error, and
/// nothing is made. Each archive is read once for both. Returns the folder and the top items.
pub fn extract_at_most(archive: &str, inner_items: &[String], most: u64, too_much: &str) -> Result<(String, Vec<String>), String> {
    let mut listed = Vec::new();
    let mut size = 0;
    for (real, those) in by_archive(archive, inner_items)? {
        let (opened, items) = list(&real)?;
        size += unpack_size_in(&opened, &items, &those);
        listed.push((real, opened, items, those));
    }
    if size > most {
        return Err(too_much.to_string());
    }
    let dir = temp_dir_for(archive)?;
    let mut tops = Vec::new();
    for (real, mut opened, items, those) in listed {
        tops.extend(extract_listed(&real, &mut opened, &items, &those, &dir)?);
    }
    Ok((dir, tops))
}

/// [`unpack_size`] in one archive file, already listed.
fn unpack_size_in(opened: &Opened, items: &[Item], inner_items: &[String]) -> u64 {
    let wants: Vec<Vec<&str>> = inner_items.iter().map(|w| inner_parts(w)).collect();
    // Each item's path is looked up among the wanted ones (as in `extract`), not compared with each.
    let paths: HashSet<String> = wants.iter().map(|w| folded(w)).collect();
    let depths: BTreeSet<usize> = wants.iter().map(Vec::len).collect();
    let wanted = |item: &Item| {
        let parts: Vec<&str> = item.parts().collect();
        !item.is_dir && depths.iter().take_while(|&&n| n <= parts.len()).any(|&n| paths.contains(&folded(&parts[..n])))
    };
    let a = match opened {
        Opened::SevenZ(a, _) => a,
        // A solid rar, or one in parts, is unpacked from its start up to the last file wanted.
        Opened::Rar(set) if set.solid() || set.parts.len() > 1 => return items.iter().filter(|i| wanted(i)).map(|i| i.index).max().map_or(0, |last| set.cost_to(last)),
        _ => return items.iter().filter(|i| wanted(i)).map(|i| i.size).sum(),
    };
    let block_of = |index: usize| a.stream_map.file_block_index.get(index).copied().flatten();
    // Each block that holds a wanted file, with the last wanted file in it (as in extract_7z).
    let mut blocks: HashMap<usize, usize> = HashMap::new();
    for item in items.iter().filter(|i| wanted(i)) {
        if let Some(b) = block_of(item.index) {
            let last = blocks.entry(b).or_insert(item.index);
            *last = (*last).max(item.index);
        }
    }
    // A block's files come one after another from its first: all of them up to that last one.
    let before_last = |index: usize| block_of(index).and_then(|b| blocks.get(&b)).is_some_and(|&last| index <= last);
    a.files.iter().enumerate().filter(|&(i, _)| before_last(i)).map(|(_, f)| f.size).sum()
}

/// Unpacks the whole archive into the folder `dest_dir` (Extract here), replacing nothing: a top
/// item whose name is taken there gets the next free one, as Windows names them ("notes (2).txt",
/// "docs (2)"). The full paths of the top items it makes go in `made` before they are made, so
/// they can be cleaned up when it stops partway (a cancel). Reports to the copy queue.
pub fn extract_all(archive: &str, dest_dir: &str, made: &mut Vec<String>) -> Result<(), String> {
    let (mut opened, items) = list(archive)?;
    let keep = vec![Some(0); items.len()];
    unpack_free(archive, &mut opened, &items, &keep, dest_dir, made)
}

/// Extract all… while looking inside an archive: the whole archive the folder `inner` of
/// `archive` is in - for a folder inside an archive in the archive, that inner archive - into
/// `dest_dir`, as [`extract_all`] does it.
pub fn extract_whole(archive: &str, inner: &str, dest_dir: &str, made: &mut Vec<String>) -> Result<(), String> {
    let (real, _) = resolve(archive, inner)?;
    extract_all(&real, dest_dir, made)
}

/// Extract selected… while looking inside an archive: these items of it (paths inside it; a folder
/// brings everything under it, an item inside an archive in the archive comes from that one) into
/// `dest_dir`, replacing nothing, as [`extract_all`] does: a top item whose name is taken there
/// gets the next free one. The top items it makes go in `made` before they are made. Reports to the
/// copy queue.
pub fn extract_some(archive: &str, inner_items: &[String], dest_dir: &str, made: &mut Vec<String>) -> Result<(), String> {
    for (real, those) in by_archive(archive, inner_items)? {
        let (mut opened, items) = list(&real)?;
        let wants: HashSet<String> = those.iter().map(|w| folded(&inner_parts(w))).collect();
        let depths: BTreeSet<usize> = those.iter().map(|w| inner_parts(w).len()).collect();
        // Each item's path is kept from the wanted item it is (or is under); the rest stay in.
        let mut found: HashSet<String> = HashSet::new();
        let keep: Vec<Option<usize>> = items
            .iter()
            .map(|item| {
                let parts: Vec<&str> = item.parts().collect();
                let n = depths.iter().copied().take_while(|&n| n <= parts.len()).find(|&n| wants.contains(&folded(&parts[..n])))?;
                found.insert(folded(&parts[..n]));
                Some(n - 1)
            })
            .collect();
        if let Some(missing) = those.iter().find(|w| !found.contains(&folded(&inner_parts(w)))) {
            return Err(format!("\u{201c}{missing}\u{201d} isn't in this archive."));
        }
        unpack_free(&real, &mut opened, &items, &keep, dest_dir, made)?;
    }
    Ok(())
}

/// Unpacks the items of `items` that `keep` gives a place (each one's path from that part on)
/// into `dest_dir`, replacing nothing: a top item whose name is taken there gets the next free
/// one. Its top items go in `made` before they are made.
fn unpack_free(archive: &str, opened: &mut Opened, items: &[Item], keep: &[Option<usize>], dest_dir: &str, made: &mut Vec<String>) -> Result<(), String> {
    let meter = Meter::new(items.iter().zip(keep).filter(|(i, k)| k.is_some() && !i.is_dir).map(|(i, _)| i.size).sum());
    // The archive's top names (lower case) and the names they get in `dest_dir`.
    let mut renamed: HashMap<String, String> = HashMap::new();
    let mut given: HashSet<String> = HashSet::new();
    // Where each item goes (lower case) and its place in the plan, so a folder the archive lists
    // twice is made once. (Files never meet here: each has a path of its own, `number_alike`.)
    let mut planned: HashMap<String, usize> = HashMap::new();
    let mut plan: Vec<(usize, PathBuf)> = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let Some(from) = keep[i] else { continue };
        let mut parts: Vec<&str> = item.parts().skip(from).collect();
        let key = parts[0].to_lowercase();
        if !renamed.contains_key(&key) {
            let is_dir = item.is_dir || parts.len() > 1;
            let name = free_name(parts[0], is_dir, |n| given.contains(&n.to_lowercase()) || crate::fileops::exists(&folder::join(dest_dir, n)));
            given.insert(name.to_lowercase());
            made.push(folder::join(dest_dir, &name));
            renamed.insert(key.clone(), name);
        }
        parts[0] = &renamed[&key];
        let out = inside(dest_dir, &parts)?;
        match planned.get(&out.to_string_lossy().to_lowercase()) {
            Some(&at) => plan[at] = (i, out),
            None => {
                planned.insert(out.to_string_lossy().to_lowercase(), plan.len());
                plan.push((i, out));
            }
        }
    }
    unpack(archive, opened, items, &plan, &meter)
}

/// Writes the planned items (index in `items`, where it goes): folders first, then the files, each
/// with the archive's own [`Mark`] if it has one. A file already there is never replaced: that's an
/// error instead.
fn unpack(archive: &str, opened: &mut Opened, items: &[Item], plan: &[(usize, PathBuf)], meter: &Meter) -> Result<(), String> {
    let mark = Mark::of(archive, opened);
    unpack_with(archive, opened, items, plan, mark.as_ref(), meter)
}

/// [`unpack`], with this mark for every file (or none).
fn unpack_with(archive: &str, opened: &mut Opened, items: &[Item], plan: &[(usize, PathBuf)], mark: Option<&Mark>, meter: &Meter) -> Result<(), String> {
    // Locked files need the password typed for the archive, and it's checked before anything is
    // written, so a wrong one leaves nothing half done.
    let password = if plan.iter().any(|(i, _)| items[*i].locked && !items[*i].is_dir) {
        let password = password_for(archive).ok_or_else(|| needs_password(archive, false))?;
        check_password(archive, opened, items, plan, &password)?;
        Some(password)
    } else {
        None
    };
    // Folders first (empty ones too), and every file's folder, each once.
    let mut made: HashSet<&Path> = HashSet::new();
    for (i, out) in plan {
        let dir = if items[*i].is_dir { Some(out.as_path()) } else { out.parent() };
        if let Some(dir) = dir.filter(|d| made.insert(d)) {
            std::fs::create_dir_all(dir).map_err(|e| write_error(dir, &e))?;
        }
    }
    let files: Vec<(&Item, &Path)> = plan.iter().filter(|(i, _)| !items[*i].is_dir).map(|(i, out)| (&items[*i], out.as_path())).collect();
    let job = Job { archive, password: password.as_deref(), mark, meter, workers: unpackers(archive, &files) };
    match opened {
        Opened::Zip(zip) => extract_zip(&job, zip, &files)?,
        Opened::SevenZ(a, source) => extract_7z(&job, a, source, &files)?,
        Opened::Rar(a) => extract_rar(&job, a, &files)?,
    }
    // Folders get the times they had in the archive, now that nothing more is written into them.
    for (i, out) in plan.iter().filter(|(i, _)| items[*i].is_dir) {
        if let Some(t) = filetime_to_system(items[*i].modified) {
            set_folder_time(out, t);
        }
    }
    Ok(())
}

/// The name a new item called `name` gets where `taken` names are in use: "notes (2).txt",
/// "docs (2)" (as Windows numbers them).
fn free_name(name: &str, is_dir: bool, taken: impl Fn(&str) -> bool) -> String {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 && !is_dir => name.split_at(i),
        _ => (name, ""),
    };
    crate::fileops::unique_name(stem, ext, taken)
}

/// The folder Extract to puts an archive's contents in: the archive's name without .zip or .7z
/// ("Photos.zip" -> "Photos"), numbered when `taken` says it's in use ("Photos (2)").
pub fn extract_folder_name(archive_name: &str, taken: impl Fn(&str) -> bool) -> String {
    // (A part of a zip or 7z cut into parts: "Holiday.7z.001" is extracted to "Holiday".)
    let archive_name = split_base(archive_name).unwrap_or(archive_name);
    let stem = match archive_name.rfind('.') {
        Some(i) if i > 0 && is_archive_name(archive_name) => &archive_name[..i],
        _ => archive_name,
    };
    // A part of a split rar ("game.part1.rar") is extracted to the set's name ("game").
    let stem = match stem.to_ascii_lowercase().rfind(".part") {
        Some(i) if archive_name.to_ascii_lowercase().ends_with(".rar") && i > 0 && stem.len() > i + 5 && stem[i + 5..].bytes().all(|b| b.is_ascii_digit()) => &stem[..i],
        _ => stem,
    };
    let stem = stem.trim().trim_end_matches(['.', ' ']);
    crate::fileops::unique_name(if stem.is_empty() { "Extracted" } else { stem }, "", taken)
}

/// `dest` + these (already cleaned) parts, refusing anything that isn't a plain name, so the
/// result can't point outside `dest`.
fn inside(dest: &str, parts: &[&str]) -> Result<PathBuf, String> {
    let mut out = PathBuf::from(dest);
    for part in parts {
        let mut c = Path::new(part).components();
        match (c.next(), c.next()) {
            (Some(Component::Normal(_)), None) => out.push(part),
            _ => return Err(format!("\u{201c}{part}\u{201d} isn't a name Glint can safely write.")),
        }
    }
    Ok(out)
}

/// What unpacking an archive's files needs all the way down.
struct Job<'a> {
    archive: &'a str,
    password: Option<&'a str>,
    /// For every file made.
    mark: Option<&'a Mark>,
    meter: &'a Meter,
    /// How many files to unpack at once ([`unpackers`]).
    workers: usize,
}

/// At most this many files are unpacked at once.
const MOST_AT_ONCE: usize = 16;
/// How much of a file is unpacked before it's written.
const UNPACK_AT_ONCE: usize = 256 * 1024;

/// How many files to unpack at once: as many as the PC has processor threads (2 to
/// [`MOST_AT_ONCE`]) when both the archive and the folder they go to are on this PC's own
/// solid-state drives. Making a small file takes Windows (and the virus scanner) far longer than
/// unpacking it, and several can be made at once. One on every other drive, and for a job so small that
/// starting threads isn't worth it.
fn unpackers(archive: &str, files: &[(&Item, &Path)]) -> usize {
    #[cfg(test)]
    if let Some(n) = tests::WORKERS.with(std::cell::Cell::get) {
        return n.min(files.len()).max(1);
    }
    /// Bytes from which two files are worth two threads.
    const MUCH: u64 = 16 << 20;
    let bytes: u64 = files.iter().map(|(i, _)| i.size).sum();
    let useful = if bytes >= MUCH { files.len() } else { files.len() / 8 };
    if useful < 2 {
        return 1;
    }
    let drive = |path: &str| crate::fileops::fastbin::ntfs_drive_of(path);
    let (Some(from), Some(to)) = (drive(archive), drive(&files[0].1.to_string_lossy())) else { return 1 };
    if !crate::fileops::fastcopy::solid_state(&from) || (to != from && !crate::fileops::fastcopy::solid_state(&to)) {
        return 1;
    }
    std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(2, MOST_AT_ONCE).min(useful)
}

/// The first thing that went wrong in one of several threads (after which the others stop too).
#[derive(Default)]
struct Trouble(Mutex<Option<Wrong>>);

/// What went wrong with piece `at` of the work, and which archive's password that was about.
struct Wrong {
    at: usize,
    why: String,
    ask: Option<Ask>,
}

impl Trouble {
    /// Notes what this thread failed with, and stops the others. Of two that failed at the same
    /// time the earlier piece counts. A piece only given up because of another one's trouble says
    /// nothing new.
    fn note(&self, meter: &Meter, at: usize, why: String) {
        let ask = take_ask();
        let mut first = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if first.as_ref().is_none_or(|f| why != CANCELLED && (at < f.at || f.why == CANCELLED)) {
            *first = Some(Wrong { at, why, ask });
        }
        meter.stop();
    }

    /// The error, if there was one (noted for [`take_ask`] on this thread, when it's about a
    /// password).
    fn result(self) -> Result<(), String> {
        match self.0.into_inner().unwrap_or_else(|e| e.into_inner()) {
            None => Ok(()),
            Some(Wrong { why, ask, .. }) => {
                if ask.is_some() {
                    ASKED.with(|a| *a.borrow_mut() = ask);
                }
                Err(why)
            }
        }
    }
}

/// Does `count` pieces of work, on this thread and up to `workers` - 1 others: each takes the next
/// piece as it's done with one, until there are none left, CANCEL is clicked or a piece fails. This
/// thread works with `mine`; the others each with what `another` gives them (without it, one does
/// nothing). `piece` gets that, a buffer of [`UNPACK_AT_ONCE`] bytes to use, and which piece it is. All threads have
/// ended when this returns; the error is the first piece's that failed.
fn at_once<T>(meter: &Meter, workers: usize, count: usize, mine: &mut T, another: &(dyn Fn() -> Option<T> + Sync), piece: &(dyn Fn(&mut T, &mut [u8], usize) -> Result<(), String> + Sync)) -> Result<(), String> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let trouble = Trouble::default();
    let work = |own: &mut T| {
        let mut buf = vec![0u8; UNPACK_AT_ONCE];
        while !meter.stopped() {
            let at = next.fetch_add(1, Ordering::SeqCst);
            if at >= count {
                break;
            }
            let done = if crate::fileops::copyqueue::between_items() { piece(own, &mut buf, at) } else { Err(CANCELLED.to_string()) };
            if let Err(why) = done {
                trouble.note(meter, at, why);
            }
        }
    };
    let share = crate::fileops::copyqueue::share();
    std::thread::scope(|s| {
        for _ in 1..workers.min(count) {
            let help = || {
                share.enter();
                if let Some(mut own) = another() {
                    work(&mut own);
                }
            };
            // (Too many threads already: fewer do it.)
            if std::thread::Builder::new().spawn_scoped(s, help).is_err() {
                break;
            }
        }
        work(mine);
    });
    trouble.result()
}

/// The order several threads unpack files in. The archive is still read from front to back, but in
/// each stretch of it a file from every folder in turn: threads that make files in the same folder
/// wait for each other, as Windows lets only one at a time change a folder.
fn in_turns(files: &[(&Item, &Path)]) -> Vec<usize> {
    const FILES: usize = 2048;
    const BYTES: u64 = 32 << 20;
    let mut order = Vec::with_capacity(files.len());
    // The stretch so far: each file's place among those of its own folder, and which one it is.
    let mut stretch: Vec<(usize, usize)> = Vec::new();
    let mut seen: HashMap<Option<&Path>, usize> = HashMap::new();
    let mut bytes = 0u64;
    for (i, (item, out)) in files.iter().enumerate() {
        let turn = seen.entry(out.parent()).or_insert(0);
        stretch.push((*turn, i));
        *turn += 1;
        bytes = bytes.saturating_add(item.size);
        if stretch.len() == FILES || bytes >= BYTES || i + 1 == files.len() {
            stretch.sort_by_key(|&(turn, _)| turn);
            order.extend(stretch.drain(..).map(|(_, i)| i));
            seen.clear();
            bytes = 0;
        }
    }
    order
}

fn extract_zip(job: &Job, set: &mut ZipSet, files: &[(&Item, &Path)]) -> Result<(), String> {
    use zip::CompressionMethod as Packed;
    // Some ways of packing take a lot of memory for each file being unpacked.
    let most = |item: &Item| match set.zip.by_index_data(item.index).map(|e| e.compression()) {
        Ok(Packed::Lzma | Packed::Xz | Packed::Ppmd) => 4,
        Ok(Packed::Zstd) if item.size > 8 << 20 => 8,
        _ => MOST_AT_ONCE,
    };
    let workers = if job.workers > 1 { files.iter().map(|(item, _)| most(item)).min().unwrap_or(1).min(job.workers) } else { 1 };
    // Big files are read in big pieces; for small ones that would read their neighbours too, each time.
    let big = files.iter().map(|(item, _)| item.size).sum::<u64>() / files.len().max(1) as u64 >= 256 * 1024;
    let (file, list) = (set.file.clone(), set.zip.metadata());
    let another = || ZipSet::again(&file, &list, if big { 128 * 1024 } else { 8 * 1024 });
    let mut own = if big { another() } else { None };
    let order = if workers > 1 { in_turns(files) } else { (0..files.len()).collect() };
    at_once(job.meter, workers, files.len(), own.as_mut().unwrap_or(set), &another, &|set, buf, at| {
        let (item, out) = files[order[at]];
        unzip(job, set, item, out, buf)
    })
}

/// Unpacks one file of a zip.
fn unzip(job: &Job, set: &mut ZipSet, item: &Item, out: &Path, buf: &mut [u8]) -> Result<(), String> {
    let archive = job.archive;
    let name = folder::file_name(&item.path);
    let unreadable = |e: zip::result::ZipError| match e {
        zip::result::ZipError::CompressionMethodNotSupported(_) => format!("\u{201c}{name}\u{201d} is packed in a way Glint can't unpack yet."),
        zip::result::ZipError::UnsupportedArchive(m) if m == zip::result::ZipError::PASSWORD_REQUIRED => needs_password(archive, false),
        zip::result::ZipError::InvalidPassword => needs_password(archive, true),
        zip::result::ZipError::Io(e) => format!("Failed to read \u{201c}{name}\u{201d} from the archive ({e})."),
        _ => format!("\u{201c}{name}\u{201d} is damaged in this zip file."),
    };
    let key = job.password.filter(|_| item.locked).map(str::as_bytes);
    let Some(at) = item.hidden else {
        let opened = match key {
            Some(key) => set.zip.by_index_decrypt(item.index, key),
            None => set.zip.by_index(item.index),
        };
        let mut reader = opened.map_err(unreadable)?;
        return copy_item(&mut reader, out, item, job, buf);
    };
    if set.direct.is_none() {
        set.direct = Some(BufReader::new(set.file.again().map_or_else(|| open_source(archive), Ok)?));
    }
    let Some(source) = set.direct.as_mut() else { return Ok(()) };
    source.seek(io::SeekFrom::Start(at.header)).map_err(|e| unreadable(e.into()))?;
    // (The central directory's sizes and checksum: right even when the header leaves them out.)
    let options = zip::ZipReadOptions::new().override_compressed_size(at.compressed).override_uncompressed_size(at.size).override_crc(at.crc).password(key);
    let mut reader = zip::read::read_zipfile_from_stream_with_options(source, options).map_err(unreadable)?.ok_or_else(|| format!("\u{201c}{name}\u{201d} is damaged in this zip file."))?;
    copy_item(&mut reader, out, item, job, buf)
}

/// Unpacks the wanted files of a 7z. It holds them in blocks, each one packed stream: several
/// blocks are unpacked at once (as far as memory allows), and small files are handed to threads that
/// write them ([`Outbox`]), so a block isn't held up by the making of thousands of files.
fn extract_7z(job: &Job, a: &sevenz_rust2::Archive, source: &mut BufReader<Source>, files: &[(&Item, &Path)]) -> Result<(), String> {
    let mut wanted: HashMap<usize, (&Item, &Path)> = HashMap::new();
    // Each block that holds a wanted file, with the last wanted file in it.
    let mut blocks: BTreeMap<usize, usize> = BTreeMap::new();
    // No data stored: empty files.
    let mut empty: Vec<(&Item, &Path)> = Vec::new();
    for &(item, out) in files {
        match a.stream_map.file_block_index.get(item.index).copied().flatten() {
            Some(b) if b < a.blocks.len() => {
                let last = blocks.entry(b).or_insert(item.index);
                *last = (*last).max(item.index);
                wanted.insert(item.index, (item, out));
            }
            _ => empty.push((item, out)),
        }
    }
    let blocks: Vec<(usize, usize)> = blocks.into_iter().collect();
    let (at_a_time, threads) = blocks_at_once(job.workers, a, &blocks);
    let password = job.password.map_or_else(sevenz_rust2::Password::empty, sevenz_rust2::Password::new);
    let small = files.iter().filter(|(item, _)| item.size <= SMALL_FILE).count();
    let writers = if job.workers > 1 && small > 1 { job.workers.min(small).min(MOST_WRITERS) } else { 0 };
    let file = source.get_ref().file.clone();
    let another = || file.again().map(BufReader::new);
    let outbox = Outbox::default();
    let trouble = Trouble::default();
    let share = crate::fileops::copyqueue::share();
    let unpacked = std::thread::scope(|s| {
        let write = || {
            share.enter();
            let mut buf = vec![0u8; UNPACK_AT_ONCE];
            while let Some(one) = outbox.take(job.meter) {
                let written = copy_out(&mut one.data.as_slice(), one.out, one.item.modified, folder::file_name(&one.item.path), job, &mut buf);
                outbox.written(one.data.len());
                if let Err(why) = written {
                    trouble.note(job.meter, one.item.index, why);
                }
            }
        };
        // (Too many threads already: fewer write, or the ones that unpack do it themselves.)
        let writing = (0..writers).take_while(|_| std::thread::Builder::new().spawn_scoped(s, write).is_ok()).count();
        let outbox = (writing > 0).then_some(&outbox);
        // The empty files are the first piece of work, then each block is one.
        let unpacked = at_once(job.meter, at_a_time, blocks.len() + 1, source, &another, &|source, buf, at| match at.checked_sub(1) {
            None => empty.iter().try_for_each(|&(item, out)| match outbox {
                Some(outbox) => outbox.put(job.meter, Small { item, out, data: Vec::new() }),
                None => copy_out(&mut io::empty(), out, item.modified, folder::file_name(&item.path), job, buf),
            }),
            Some(at) => unpack_block(job, a, source, &password, threads, blocks[at], &wanted, outbox, buf),
        });
        if let Some(outbox) = outbox {
            outbox.close();
        }
        unpacked
    });
    // (When one side fails the other gives up too, and only says it was stopped.)
    match (unpacked, trouble.result()) {
        (Err(why), Err(other)) if why == CANCELLED => Err(other),
        (unpacked, written) => unpacked.and(written),
    }
}

/// Unpacks the wanted files of one block of a 7z: `block` is which one, and the last wanted file
/// in it.
#[allow(clippy::too_many_arguments)]
fn unpack_block<'a>(job: &Job, a: &sevenz_rust2::Archive, source: &mut BufReader<Source>, password: &sevenz_rust2::Password, threads: u32, (b, last_wanted): (usize, usize), wanted: &HashMap<usize, (&'a Item, &'a Path)>, outbox: Option<&Outbox<'a>>, buf: &mut [u8]) -> Result<(), String> {
    let archive = job.archive;
    // (In a locked block, a file that fails to unpack means a wrong password.)
    let locked = a.blocks[b].coders.iter().any(|c| c.encoder_method_id() == SEVENZ_AES);
    // A block is one packed stream holding its files back to back: everything before a wanted
    // file has to be unpacked (and thrown away) to get to it.
    let first = a.stream_map.block_first_file_index.get(b).copied().unwrap_or(0);
    let mut index = first;
    let mut failed: Option<String> = None;
    let decoder = sevenz_rust2::BlockDecoder::new(threads, b, a, password, source);
    let result = decoder.for_each_entries(&mut |_entry, reader: &mut dyn Read| {
        let this = index;
        index += 1;
        let done = match (wanted.get(&this), outbox) {
            _ if job.meter.stopped() || !crate::fileops::copyqueue::between_items() => Err(CANCELLED.to_string()),
            (Some(&(item, out)), Some(outbox)) if item.size <= SMALL_FILE => hold_item(reader, item, job).and_then(|data| outbox.put(job.meter, Small { item, out, data })),
            (Some(&(item, out)), _) => copy_item(reader, out, item, job, buf),
            (None, _) => io::copy(reader, &mut io::sink()).map(|_| ()).map_err(|e| if locked { needs_password(archive, true) } else { read_error_7z(&e) }),
        };
        if let Err(why) = done {
            failed = Some(why);
            return Ok(false);
        }
        Ok(this < last_wanted)
    });
    if let Some(msg) = failed {
        return Err(msg);
    }
    result.map_err(|e| if locked { needs_password(archive, true) } else { sevenz_error(&e) })?;
    // (The block ended before a wanted file: never say it's out when it isn't.)
    if index <= last_wanted {
        return Err("This 7z file is laid out in a way Glint can't read yet.".to_string());
    }
    Ok(())
}

/// How many of a 7z's `blocks` to unpack at once, and on how many threads each (a block packed in
/// independent pieces, as Glint does it, can be unpacked on several). At most `workers` blocks,
/// and only as many as have room in a quarter of the memory free now.
fn blocks_at_once(workers: usize, a: &sevenz_rust2::Archive, blocks: &[(usize, usize)]) -> (usize, u32) {
    // (Like packing, never every core: one stays free, and a PC with one or two unpacks on one.)
    let threads = cores_to_pack_on(std::thread::available_parallelism().map_or(1, |n| n.get())).min(4);
    let each = |n: usize| threads.div_ceil(n);
    // What unpacking a block keeps in memory, those that need most first. On several threads it
    // also keeps the pieces waiting for their turn: all of it, at worst.
    let mut needs: Vec<(u64, u64)> = blocks.iter().filter_map(|&(b, _)| a.blocks.get(b)).map(|b| (block_memory(b), b.get_unpack_size().saturating_mul(2))).collect();
    needs.sort_unstable_by(|x, y| y.cmp(x));
    let budget = free_memory().unwrap_or(0) / 4;
    let fits = |&n: &usize| needs[..n].iter().map(|&(one, pieces)| if each(n) > 1 { one.saturating_add(pieces) } else { one }).fold(0u64, u64::saturating_add) <= budget;
    let n = (2..=workers.min(needs.len())).rev().find(fits).unwrap_or(1);
    (n, each(n) as u32)
}

/// About how much memory unpacking a block of a 7z on one thread takes: its dictionary, for the most
/// part.
fn block_memory(block: &sevenz_rust2::Block) -> u64 {
    use sevenz_rust2::EncoderMethod as M;
    const MB: u64 = 1 << 20;
    let four = |props: &[u8]| props.get(1..5).and_then(|b| b.try_into().ok()).map_or(u64::from(u32::MAX), |b| u64::from(u32::from_le_bytes(b)));
    let needs = |c: &sevenz_rust2::Coder| match c.encoder_method_id() {
        id if id == M::ID_LZMA || id == M::ID_PPMD => four(c.properties()),
        // (One byte: 4 KB, 6 KB, 8 KB, 12 KB, 16 KB...)
        id if id == M::ID_LZMA2 => c.properties().first().map_or(u64::from(u32::MAX), |&p| (2 | u64::from(p & 1)) << (p.min(40) / 2 + 11)),
        id if id == M::ID_ZSTD => 32 * MB,
        _ => MB,
    };
    block.coders.iter().map(needs).fold(MB, u64::saturating_add)
}

/// Files of a 7z up to this size are unpacked to memory and written by threads of their own.
const SMALL_FILE: u64 = 1 << 20;
/// How many bytes of them wait to be written at most.
const MOST_WAITING: usize = 32 << 20;
const MOST_WRITERS: usize = 8;

/// A small file unpacked (and its checksum right), to be written.
struct Small<'a> {
    item: &'a Item,
    out: &'a Path,
    data: Vec<u8>,
}

/// Small files on their way from the threads that unpack a 7z's blocks to the ones that write them.
#[derive(Default)]
struct Outbox<'a> {
    held: Mutex<Held<'a>>,
    /// A file came in, or no more will. (Both sides also look ten times a second, for a stop.)
    more: std::sync::Condvar,
    /// One was written.
    room: std::sync::Condvar,
}

#[derive(Default)]
struct Held<'a> {
    files: std::collections::VecDeque<Small<'a>>,
    /// The bytes of those waiting and of those being written.
    bytes: usize,
    /// No more will come.
    closed: bool,
}

impl<'a> Outbox<'a> {
    /// Waits until `ready` gives something, looking again each time `told` is. None once
    /// everything has stopped.
    fn wait<R>(&self, told: &std::sync::Condvar, meter: &Meter, mut ready: impl FnMut(&mut Held<'a>) -> Option<R>) -> Option<R> {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        while !meter.stopped() {
            if let Some(r) = ready(&mut held) {
                return Some(r);
            }
            held = told.wait_timeout(held, Duration::from_millis(100)).map_or_else(|e| e.into_inner().0, |(held, _)| held);
        }
        None
    }

    /// Hands over a file, once there's room for it. An error when everything has stopped.
    fn put(&self, meter: &Meter, one: Small<'a>) -> Result<(), String> {
        let size = one.data.len();
        let mut one = Some(one);
        let put = self.wait(&self.room, meter, |held| {
            if held.bytes > 0 && held.bytes + size > MOST_WAITING {
                return None;
            }
            held.bytes += size;
            held.files.extend(one.take());
            Some(())
        });
        self.more.notify_one();
        put.ok_or_else(|| CANCELLED.to_string())
    }

    /// The next file to write. None when there are no more, or everything has stopped.
    fn take(&self, meter: &Meter) -> Option<Small<'a>> {
        self.wait(&self.more, meter, |held| match held.files.pop_front() {
            None if held.closed => Some(None),
            None => None,
            one => Some(one),
        })?
    }

    /// `size` bytes are written, and no longer held.
    fn written(&self, size: usize) {
        self.held.lock().unwrap_or_else(|e| e.into_inner()).bytes -= size;
        self.room.notify_all();
    }

    fn close(&self) {
        self.held.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
        self.more.notify_all();
    }
}

/// Unpacks a small file to memory, with the errors [`copy_item`] has.
fn hold_item(reader: &mut dyn Read, item: &Item, job: &Job) -> Result<Vec<u8>, String> {
    let mut data = Vec::with_capacity(item.size as usize);
    let name = folder::file_name(&item.path);
    let read = reader.read_to_end(&mut data);
    match read {
        Ok(n) if n as u64 == item.size => Ok(data),
        _ if item.locked => Err(needs_password(job.archive, true)),
        Ok(_) => Err(unpack_error(name, &io::ErrorKind::UnexpectedEof.into())),
        Err(e) => Err(unpack_error(name, &e)),
    }
}

/// [`copy_out`] for an item: when it's locked, data that fails to unpack means a wrong password.
fn copy_item(reader: &mut dyn Read, out: &Path, item: &Item, job: &Job, buf: &mut [u8]) -> Result<(), String> {
    let name = folder::file_name(&item.path);
    if !item.locked {
        return copy_out(reader, out, item.modified, name, job, buf);
    }
    /// Notes whether reading failed (rather than writing, or CANCEL).
    struct Watch<'a> {
        inner: &'a mut dyn Read,
        failed: bool,
    }
    impl Read for Watch<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let r = self.inner.read(buf);
            self.failed |= r.as_ref().is_err_and(|e| e.kind() != io::ErrorKind::Interrupted);
            r
        }
    }
    let mut watch = Watch { inner: reader, failed: false };
    copy_out(&mut watch, out, item.modified, name, job, buf).map_err(|e| if watch.failed { needs_password(job.archive, true) } else { e })
}

/// Checks `password` before anything locked is unpacked: one locked file of the plan (the
/// quickest to get to) is unpacked to nowhere, when that's at most [`CHECK_AT_MOST`] bytes. A
/// wrong password is the error; anything else is left for the unpacking itself to say.
fn check_password(archive: &str, opened: &mut Opened, items: &[Item], plan: &[(usize, PathBuf)], password: &str) -> Result<(), String> {
    let locked: Vec<&Item> = plan.iter().map(|(i, _)| &items[*i]).filter(|i| i.locked && !i.is_dir).collect();
    let wrong = || Err(needs_password(archive, true));
    match opened {
        Opened::Zip(zip) => {
            let Some(item) = locked.iter().filter(|i| i.hidden.is_none()).min_by_key(|i| i.size) else { return Ok(()) };
            let mut reader = match zip.zip.by_index_decrypt(item.index, password.as_bytes()) {
                Ok(r) => r,
                Err(zip::result::ZipError::InvalidPassword) => return wrong(),
                Err(_) => return Ok(()),
            };
            if item.size <= CHECK_AT_MOST && io::copy(&mut reader, &mut io::sink()).is_err() {
                return wrong();
            }
            Ok(())
        }
        Opened::SevenZ(a, source) => {
            let block_of = |index: usize| a.stream_map.file_block_index.get(index).copied().flatten().filter(|&b| b < a.blocks.len());
            // What getting to each locked file costs: everything before it in its block, and it.
            let cost = |item: &Item| -> Option<(u64, usize)> {
                let b = block_of(item.index)?;
                let first = a.stream_map.block_first_file_index.get(b).copied().unwrap_or(0);
                Some((a.files.get(first..=item.index)?.iter().map(|f| f.size).sum(), b))
            };
            let Some((bytes, b, target)) = locked.iter().filter_map(|i| cost(i).map(|(c, b)| (c, b, i.index))).min_by_key(|x| x.0) else { return Ok(()) };
            if bytes > CHECK_AT_MOST {
                return Ok(());
            }
            let first = a.stream_map.block_first_file_index.get(b).copied().unwrap_or(0);
            let mut index = first;
            let key = sevenz_rust2::Password::new(password);
            let decoder = sevenz_rust2::BlockDecoder::new(1, b, a, &key, source);
            let result = decoder.for_each_entries(&mut |_entry, reader: &mut dyn Read| {
                io::copy(reader, &mut io::sink())?;
                index += 1;
                Ok(index <= target)
            });
            if result.is_err() || index <= target {
                return wrong();
            }
            Ok(())
        }
        Opened::Rar(a) => {
            // (In a solid rar, or one in parts, what comes before the file is unpacked too.)
            let Some(item) = locked.iter().min_by_key(|i| a.cost_to(i.index)) else { return Ok(()) };
            if a.cost_to(item.index) > CHECK_AT_MOST {
                return Ok(());
            }
            if a.cut_off(item).is_some() {
                return Ok(()); // (said when unpacking)
            }
            let target = item.index;
            let result = a.run(Some(password), &mut |index| match index {
                i if i == target => RarStep::Take(Box::new(io::sink())),
                i if i > target => RarStep::Stop,
                _ => RarStep::Skip,
            });
            match result.map_err(|e| e.kind()) {
                Err(rars::ErrorKind::BadPassword | rars::ErrorKind::ChecksumMismatch | rars::ErrorKind::PasswordRequired) => wrong(),
                _ => Ok(()),
            }
        }
    }
}

/// Where a rar's file is unpacked to, as the unpacker hands it the data. Counts for the copy
/// queue (and stops at CANCEL); gives the file its time once it's whole.
struct RarOut {
    file: File,
    path: PathBuf,
    modified: u64,
    size: u64,
    written: u64,
    meter: Arc<Meter>,
    /// What went wrong here, in plain words (the unpacker's own errors say less).
    problem: std::rc::Rc<RefCell<Option<String>>>,
    /// The files unpacked whole so far.
    whole: std::rc::Rc<RefCell<HashSet<PathBuf>>>,
}

impl Write for RarOut {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Err(e) = self.file.write_all(buf) {
            *self.problem.borrow_mut() = Some(write_error(&self.path, &e));
            return Err(io::Error::other("stopped"));
        }
        self.written += buf.len() as u64;
        if !self.meter.add(buf.len() as u64) {
            *self.problem.borrow_mut() = Some(CANCELLED.to_string());
            return Err(io::Error::other("stopped"));
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Drop for RarOut {
    fn drop(&mut self) {
        if self.written == self.size {
            if let Some(t) = filetime_to_system(self.modified) {
                let _ = self.file.set_modified(t);
            }
            self.whole.borrow_mut().insert(self.path.clone());
        }
    }
}

fn extract_rar(job: &Job, a: &RarSet, files: &[(&Item, &Path)]) -> Result<(), String> {
    // A file that runs on into a part that isn't there: said before anything is written.
    if let Some(why) = files.iter().find_map(|(item, _)| a.cut_off(item)) {
        return Err(why);
    }
    let wanted: HashMap<usize, (&Item, &Path)> = files.iter().map(|&(item, out)| (item.index, (item, out))).collect();
    // Each thread goes through the rar from its start, and takes every wanted file that no other
    // one has begun (`begun`) as it gets to it.
    let begun: Mutex<HashSet<usize>> = Mutex::default();
    let workers = a.unpackers(job.workers, files);
    // (The files being written count for themselves, so they need a meter of their own to hold on to.)
    let local = Arc::new(Meter { total: job.meter.total, done: AtomicU64::new(job.meter.done()), problem: Mutex::new(None), stopped: AtomicBool::new(false) });
    let result = at_once(&local, workers, workers, &mut (), &|| Some(()), &|_, _, _| extract_rar_files(job, a, &wanted, &begun, &local));
    job.meter.set_done(local.done());
    result?;
    let begun = begun.into_inner().unwrap_or_else(|e| e.into_inner());
    if let Some((_, (item, _))) = wanted.iter().find(|(i, _)| !begun.contains(i)) {
        return Err(format!("Failed to unpack \u{201c}{}\u{201d} from this rar file.", folder::file_name(&item.path)));
    }
    Ok(())
}

/// One thread's go through the rar, for [`extract_rar`].
fn extract_rar_files(job: &Job, a: &RarSet, wanted: &HashMap<usize, (&Item, &Path)>, begun: &Mutex<HashSet<usize>>, meter: &Arc<Meter>) -> Result<(), String> {
    let archive = job.archive;
    let Some(&last) = wanted.keys().max() else { return Ok(()) };
    let whole: std::rc::Rc<RefCell<HashSet<PathBuf>>> = std::rc::Rc::default();
    let problem: std::rc::Rc<RefCell<Option<String>>> = std::rc::Rc::default();
    let mut made: Vec<(usize, PathBuf)> = Vec::new();
    let mut failed: Option<String> = None;
    let result = a.run(job.password, &mut |index| {
        if index > last || meter.stopped() {
            return RarStep::Stop;
        }
        let Some(&(item, out)) = wanted.get(&index) else { return RarStep::Skip };
        if !begun.lock().unwrap_or_else(|e| e.into_inner()).insert(index) {
            return RarStep::Skip;
        }
        if !crate::fileops::copyqueue::between_items() {
            failed = Some(CANCELLED.to_string());
            return RarStep::Stop;
        }
        match new_file(out, job.mark) {
            Ok(file) => {
                made.push((index, out.to_path_buf()));
                RarStep::Take(Box::new(RarOut { file, path: out.to_path_buf(), modified: item.modified, size: item.size, written: 0, meter: meter.clone(), problem: problem.clone(), whole: whole.clone() }))
            }
            Err(why) => {
                failed = Some(why);
                RarStep::Stop
            }
        }
    });
    // A file begun but not finished (an error, CANCEL) goes again; after an error, so does the last
    // one begun, even when it's all there (a rar4 file checks its data only once it's all out).
    let whole = whole.borrow();
    // (Without one, all that was begun is whole: the unpacker stops only between files.)
    let last_begun = made.last().map(|(_, p)| p.clone());
    let half = made.iter().filter(|(_, p)| result.is_err() && (!whole.contains(p) || last_begun.as_ref() == Some(p)));
    let mut half_locked = false;
    for (index, path) in half {
        half_locked |= wanted.get(index).is_some_and(|(item, _)| item.locked);
        let _ = std::fs::remove_file(path);
    }
    if let Some(why) = problem.borrow_mut().take().or(failed) {
        return Err(why);
    }
    result.map_err(|e| match e.kind() {
        rars::ErrorKind::ChecksumMismatch if half_locked => needs_password(archive, true),
        _ => rar_error(archive, &e),
    })
}

/// Copies one file's data out of the archive to `out`, then gives it the time it had in the
/// archive. A half-written file is removed again.
fn copy_out(reader: &mut dyn Read, out: &Path, modified: u64, name: &str, job: &Job, buf: &mut [u8]) -> Result<(), String> {
    let mut file = new_file(out, job.mark)?;
    let result = loop {
        let n = match reader.read(buf) {
            Ok(0) => break Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => break Err(unpack_error(name, &e)),
        };
        if let Err(e) = file.write_all(&buf[..n]) {
            break Err(write_error(out, &e));
        }
        if !job.meter.add(n as u64) {
            break Err(CANCELLED.to_string());
        }
    };
    if result.is_err() {
        drop(file);
        let _ = std::fs::remove_file(out);
        return result;
    }
    if let Some(t) = filetime_to_system(modified) {
        let _ = file.set_modified(t);
    }
    Ok(())
}

/// Makes the file `out`, which isn't there yet, with `mark`: before anything is in it, so it's never
/// there without, and before it gets its own date (marking a file changes that).
fn new_file(out: &Path, mark: Option<&Mark>) -> Result<File, String> {
    let file = File::create_new(out).map_err(|e| write_error(out, &e))?;
    if let Some(mark) = mark {
        mark.put_on(out);
    }
    Ok(file)
}

// ---------------------------------------------------------------- the "downloaded" mark

/// The mark Windows puts on files that came from the internet (or from a mail, or another PC): a
/// few lines of text in a stream of the file's own, "Zone.Identifier", which say from where. With
/// it, Windows warns before opening a program, and Office opens a document read-only. Files taken
/// out of a marked archive get the archive's mark, or the warnings would stop at the archive.
struct Mark {
    text: Vec<u8>,
    /// The drive the files go to keeps no streams (a USB stick's FAT, exFAT): not tried again.
    refused: AtomicBool,
}

/// What a mark that can't be made sense of is taken for: the internet.
const FROM_INTERNET: (u32, &[u8]) = (3, b"[ZoneTransfer]\r\nZoneId=3\r\n");

impl Mark {
    /// The mark of an archive: of its parts, when it's in several, the one of the strictest zone.
    /// None when there is none.
    fn of(archive: &str, opened: &Opened) -> Option<Mark> {
        let read = |path: &String| read_mark(Path::new(path));
        let found = match (opened, split_base(archive)) {
            (Opened::Rar(set), _) => set.paths.iter().filter_map(read).max_by_key(|m| m.0),
            (_, None) => read_mark(Path::new(archive)),
            (_, Some(base)) => {
                let width = archive.len() - base.len() - 1;
                let parts = (1..=MOST_PARTS).map(|n| format!("{base}.{n:0width$}"));
                parts.take_while(|p| folder::is_file(p)).filter_map(|p| read(&p)).max_by_key(|m| m.0)
            }
        };
        found.map(|(_, text)| Mark { text, refused: AtomicBool::new(false) })
    }

    /// Marks `file`. Where that can't be done the file just goes without.
    fn put_on(&self, file: &Path) {
        /// ERROR_INVALID_NAME: what a drive without streams says to a stream's name.
        const INVALID_NAME: i32 = 123;
        if self.refused.load(Ordering::Relaxed) {
            return;
        }
        if std::fs::write(mark_stream(file), &self.text).is_err_and(|e| e.raw_os_error() == Some(INVALID_NAME)) {
            self.refused.store(true, Ordering::Relaxed);
        }
    }
}

/// Where a file's mark is kept.
fn mark_stream(file: &Path) -> PathBuf {
    let mut stream = file.as_os_str().to_os_string();
    stream.push(":Zone.Identifier");
    stream.into()
}

/// A file's mark: its zone (the higher, the stricter: 3 is the internet, 4 a site not to be
/// trusted) and its whole text. None when it has none.
fn read_mark(file: &Path) -> Option<(u32, Vec<u8>)> {
    const MOST: usize = 64 * 1024;
    let mut text = Vec::new();
    let _ = File::open(mark_stream(file)).ok()?.take(MOST as u64 + 1).read_to_end(&mut text);
    if text.is_empty() {
        return None;
    }
    match zone_of(&text) {
        Some(zone) if text.len() <= MOST => Some((zone, text)),
        _ => Some((FROM_INTERNET.0, FROM_INTERNET.1.to_vec())),
    }
}

/// The zone a mark's text names ("ZoneId=3").
fn zone_of(text: &[u8]) -> Option<u32> {
    String::from_utf8_lossy(text).lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        key.trim().eq_ignore_ascii_case("ZoneId").then(|| value.trim().parse().ok())?
    })
}

// ---------------------------------------------------------------- reading one file

/// Hands the unpacked data of the file at `path` (a path inside an archive, like
/// `C:\x\a.zip\sub\b.txt`; inside an archive in the archive too) to `take`, a piece at a time,
/// without writing it anywhere: for its fingerprint. `take` returning false stops it (the error is
/// then "Cancelled."). The archive's own check of the data (its CRC, or a locked zip's AES code) is
/// made, so data that fails it ends in an error. A locked file needs its password typed already:
/// otherwise the error asks for it ([`take_ask`]).
pub fn read_file(path: &str, take: &mut (dyn FnMut(&[u8]) -> bool + Send)) -> Result<(), String> {
    let (archive, inner) = split(path).ok_or_else(|| "This file isn't inside a zip, 7z or rar file.".to_string())?;
    let mut parts = inner_parts(&inner);
    let name = parts.pop().ok_or_else(|| "This is the archive itself, not a file inside it.".to_string())?.to_string();
    let (real, at) = resolve(&archive, &parts.join("\\"))?;
    let inner = if at.is_empty() { name } else { format!("{at}\\{name}") };
    let (mut opened, items) = list(&real)?;
    let want = fold(&inner);
    let item = items.iter().find(|i| !i.is_dir && fold(&i.path) == want).ok_or_else(|| format!("\u{201c}{inner}\u{201d} isn't in this archive."))?;
    let password = if item.locked { Some(password_for(&real).ok_or_else(|| needs_password(&real, false))?) } else { None };
    let archive = real.as_str();
    let name = folder::file_name(&item.path);
    let mut feed = Pour { take, stopped: false };
    // A failed read of a locked file's data means a wrong password; CANCEL is said as such.
    let failed = |feed: &Pour, e: &io::Error| {
        if feed.stopped {
            CANCELLED.to_string()
        } else if item.locked {
            needs_password(archive, true)
        } else {
            unpack_error(name, e)
        }
    };
    match &mut opened {
        Opened::Zip(zip) => {
            let key = password.as_deref().map(str::as_bytes);
            let unreadable = |e: zip::result::ZipError| match e {
                zip::result::ZipError::CompressionMethodNotSupported(_) => format!("\u{201c}{name}\u{201d} is packed in a way Glint can't unpack yet."),
                zip::result::ZipError::InvalidPassword => needs_password(archive, true),
                zip::result::ZipError::Io(e) => format!("Failed to read \u{201c}{name}\u{201d} from the archive ({e})."),
                _ => format!("\u{201c}{name}\u{201d} is damaged in this zip file."),
            };
            match item.hidden {
                None => {
                    let mut reader = match key {
                        Some(key) => zip.zip.by_index_decrypt(item.index, key),
                        None => zip.zip.by_index(item.index),
                    }
                    .map_err(unreadable)?;
                    io::copy(&mut reader, &mut feed).map_err(|e| failed(&feed, &e))?;
                }
                Some(at) => {
                    let mut source = BufReader::new(open_source(archive)?);
                    source.seek(io::SeekFrom::Start(at.header)).map_err(|e| unreadable(e.into()))?;
                    let options = zip::ZipReadOptions::new().override_compressed_size(at.compressed).override_uncompressed_size(at.size).override_crc(at.crc).password(key);
                    let mut reader = zip::read::read_zipfile_from_stream_with_options(&mut source, options).map_err(unreadable)?.ok_or_else(|| format!("\u{201c}{name}\u{201d} is damaged in this zip file."))?;
                    io::copy(&mut reader, &mut feed).map_err(|e| failed(&feed, &e))?;
                }
            }
        }
        Opened::SevenZ(a, source) => {
            let Some(b) = a.stream_map.file_block_index.get(item.index).copied().flatten().filter(|&b| b < a.blocks.len()) else {
                return Ok(()); // no data stored: an empty file
            };
            // Without its CRC, a wrong password would give wrong data that nothing catches.
            if item.locked && !a.files.get(item.index).is_some_and(|f| f.has_crc) {
                return Err(format!("Glint can't check the data of \u{201c}{name}\u{201d} in this 7z file."));
            }
            let first = a.stream_map.block_first_file_index.get(b).copied().unwrap_or(0);
            let mut index = first;
            let mut problem: Option<String> = None;
            let key = password.as_deref().map_or_else(sevenz_rust2::Password::empty, sevenz_rust2::Password::new);
            let decoder = sevenz_rust2::BlockDecoder::new(1, b, a, &key, source);
            let result = decoder.for_each_entries(&mut |_entry, reader: &mut dyn Read| {
                let this = index;
                index += 1;
                // Everything before it in its block is unpacked (and thrown away) to get to it.
                let copied = if this == item.index { io::copy(reader, &mut feed) } else { io::copy(reader, &mut io::sink()) };
                if let Err(e) = copied {
                    problem = Some(failed(&feed, &e));
                    return Ok(false);
                }
                Ok(this < item.index)
            });
            if let Some(why) = problem {
                return Err(why);
            }
            result.map_err(|e| if item.locked { needs_password(archive, true) } else { sevenz_error(&e) })?;
            if index <= item.index {
                return Err("This 7z file is laid out in a way Glint can't read yet.".to_string());
            }
        }
        Opened::Rar(a) => {
            if let Some(why) = a.cut_off(item) {
                return Err(why);
            }
            read_rar(archive, a, item, password.as_deref(), &mut feed)?;
        }
    }
    Ok(())
}

/// [`read_file`] for a rar: the unpacker wants a writer of its own (`'static`), so the data goes
/// to `feed` through a short queue, `feed` taking it on a thread of its own.
fn read_rar(archive: &str, a: &RarSet, item: &Item, password: Option<&str>, feed: &mut Pour) -> Result<(), String> {
    /// Sends what the unpacker writes to the queue; fails once nobody takes it any more.
    struct Pipe(std::sync::mpsc::SyncSender<Vec<u8>>);
    impl Write for Pipe {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.send(buf.to_vec()).map_err(|_| io::Error::other("stopped"))?;
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let target = item.index;
    let (send, receive) = std::sync::mpsc::sync_channel::<Vec<u8>>(4);
    let (result, taken) = std::thread::scope(|s| {
        let taker = s.spawn(move || {
            let mut bytes = 0u64;
            for piece in receive {
                if feed.write_all(&piece).is_err() {
                    return None; // (dropping `receive` stops the unpacker)
                }
                bytes += piece.len() as u64;
            }
            Some(bytes)
        });
        let mut send = Some(send);
        let result = a.run(password, &mut |index| match index {
            i if i == target => match send.take() {
                Some(send) => RarStep::Take(Box::new(Pipe(send))),
                None => RarStep::Stop,
            },
            i if i > target => RarStep::Stop,
            _ => RarStep::Skip,
        });
        drop(send);
        (result, taker.join().ok().flatten())
    });
    let stopped = taken.is_none();
    if stopped {
        return Err(CANCELLED.to_string());
    }
    if let Err(e) = result {
        return Err(match e.kind() {
            rars::ErrorKind::ChecksumMismatch if item.locked => needs_password(archive, true),
            _ => rar_error(archive, &e),
        });
    }
    if taken != Some(item.size) {
        return Err(format!("Failed to unpack \u{201c}{}\u{201d} from this rar file.", folder::file_name(&item.path)));
    }
    Ok(())
}

/// Where [`read_file`] puts the data: `take`, until it says stop.
struct Pour<'a> {
    take: &'a mut (dyn FnMut(&[u8]) -> bool + Send),
    stopped: bool,
}

impl Write for Pour<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.stopped || !(self.take)(buf) {
            self.stopped = true;
            return Err(io::Error::other("stopped"));
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// ---------------------------------------------------------------- making archives

/// The kinds of archive Glint makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// Deflate, at zlib's usual level: opens everywhere, even in Windows itself.
    Zip,
    /// LZMA2, at its usual level: smaller, for 7-Zip and Glint.
    SevenZ,
    /// Made by WinRAR's own Rar.exe, where WinRAR is installed (winrar.rs): nothing else can.
    Rar,
}

impl Format {
    /// ".zip", ".7z" or ".rar".
    pub fn ext(self) -> &'static str {
        match self {
            Format::Zip => ".zip",
            Format::SevenZ => ".7z",
            Format::Rar => ".rar",
        }
    }
}

/// Everything that goes into a new archive, found by [`plan_pack`].
pub struct Packing {
    items: Vec<Packed>,
    /// How many bytes the files hold together.
    pub total: u64,
}

/// One file or folder to pack.
struct Packed {
    path: PathBuf,
    /// Its name in the archive, `/` between parts.
    name: String,
    is_dir: bool,
    size: u64,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
    accessed: Option<SystemTime>,
    /// Windows' attributes to store (7z only): those a 7z being changed had for it.
    attributes: Option<u32>,
}

/// The name a new archive of `paths` gets, without .zip / .7z: one file's name without its
/// extension ("report.pdf" -> "report"), one folder's name, or for several items the name of the
/// folder they're in ("Archive" when that's a drive).
pub fn pack_name(paths: &[String]) -> String {
    let name = match paths {
        [one] if !crate::fileops::is_folder(one) => {
            let name = folder::file_name(one);
            match name.rfind('.') {
                Some(i) if i > 0 => name[..i].to_string(),
                _ => name.to_string(),
            }
        }
        [one] => folder::file_name(one).to_string(),
        _ => paths.first().and_then(|p| folder::parent(p)).map(|p| folder::file_name(&p).to_string()).unwrap_or_default(),
    };
    let name = name.trim().trim_end_matches(['.', ' ']);
    if name.is_empty() || name.contains([':', '\\']) {
        "Archive".to_string()
    } else {
        name.to_string()
    }
}

/// Lists what an archive of `paths` holds: each item under its own name (two of the same name get
/// "(2)"), and folders with everything in them. Links to folders inside are left out (they can
/// lead round in circles). None when `stop` was set meanwhile (CANCEL).
pub fn plan_pack(paths: &[String], stop: &AtomicBool) -> Result<Option<Packing>, String> {
    let mut plan = Packing { items: Vec::new(), total: 0 };
    let mut taken: HashSet<String> = HashSet::new();
    for p in paths {
        let disk = on_disk(Path::new(p));
        let path = disk.as_path();
        let meta = std::fs::metadata(path).map_err(|e| read_error(path, &e))?;
        let name = free_name(folder::file_name(p), meta.is_dir(), |n| taken.contains(&n.to_lowercase()));
        taken.insert(name.to_lowercase());
        plan.add(path, name.clone(), &meta);
        if meta.is_dir() && !walk(path, &name, &mut plan, stop)? {
            return Ok(None);
        }
    }
    Ok(Some(plan))
}

impl Packing {
    fn add(&mut self, path: &Path, name: String, meta: &std::fs::Metadata) {
        let size = if meta.is_dir() { 0 } else { meta.len() };
        self.total += size;
        self.items.push(Packed { path: path.to_path_buf(), name, is_dir: meta.is_dir(), size, modified: meta.modified().ok(), created: meta.created().ok(), accessed: meta.accessed().ok(), attributes: None });
    }
}

/// Adds everything inside the folder `dir` (named `name` in the archive). False: stopped.
fn walk(dir: &Path, name: &str, plan: &mut Packing, stop: &AtomicBool) -> Result<bool, String> {
    let mut todo = vec![(dir.to_path_buf(), name.to_string())];
    while let Some((dir, name)) = todo.pop() {
        if stop.load(Ordering::SeqCst) {
            return Ok(false);
        }
        for entry in std::fs::read_dir(&dir).map_err(|e| read_error(&dir, &e))? {
            let entry = entry.map_err(|e| read_error(&dir, &e))?;
            let path = on_disk(&entry.path());
            let inner = format!("{name}/{}", entry.file_name().to_string_lossy());
            let kind = entry.file_type().map_err(|e| read_error(&path, &e))?;
            let meta = if kind.is_symlink() {
                // A link to a file brings the file; a link to a folder is left out.
                match std::fs::metadata(&path) {
                    Ok(m) if m.is_file() => m,
                    _ => continue,
                }
            } else {
                entry.metadata().map_err(|e| read_error(&path, &e))?
            };
            // A folder's own times: in its parent's listing Windows can still show older ones
            // after files were added inside it. (One more look per folder; folders are few.)
            let meta = if meta.is_dir() { std::fs::metadata(&path).unwrap_or(meta) } else { meta };
            plan.add(&path, inner.clone(), &meta);
            if meta.is_dir() {
                todo.push((path, inner));
            }
        }
    }
    Ok(true)
}

/// A path the file system takes as it is: one with a name ending in a dot or space (made by
/// another system) gets the "\\?\" prefix, or Windows would trim the name and not find it.
fn on_disk(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if !folder::odd_name_in(&s) || s.starts_with("\\\\?\\") {
        return path.to_path_buf();
    }
    match s.strip_prefix("\\\\") {
        Some(unc) => PathBuf::from(format!("\\\\?\\UNC\\{unc}")),
        None => PathBuf::from(format!("\\\\?\\{s}")),
    }
}

/// Makes the archive `out` (a new file: nothing is ever replaced) from `plan`, with each file's
/// time. Reports to the copy queue as it goes. When it fails or is cancelled, the half-made file
/// is removed again.
#[cfg(test)]
pub fn pack(plan: &Packing, out: &str, format: Format) -> Result<(), String> {
    pack_with(plan, out, format, None)
}

/// [`pack`], locked with `password` when there is one: a zip's files with AES-256 (its names stay
/// readable, as zip has no way to hide them), a 7z's files and its list of names with AES-256.
pub fn pack_with(plan: &Packing, out: &str, format: Format, password: Option<&str>) -> Result<(), String> {
    let path = Path::new(out);
    let meter = Meter::new(plan.total);
    if format == Format::Rar {
        return winrar::pack(plan, path, password, &meter);
    }
    let file = File::create_new(path).map_err(|e| write_error(path, &e))?;
    let password = password.filter(|p| !p.is_empty());
    let result = match format {
        Format::Zip => pack_zip(plan, file, path, password, &meter),
        Format::SevenZ => pack_7z(plan, file, path, password, &meter),
        Format::Rar => unreachable!("made above"),
    };
    if result.is_err() {
        let _ = std::fs::remove_file(path);
    }
    // The packers' tables and buffers are all freed by now: the heap's free space goes back to
    // Windows rather than staying with Glint after the job.
    // SAFETY: plain call on our own process's default heap.
    unsafe {
        use windows::Win32::System::Memory::{GetProcessHeap, HeapCompact, HEAP_FLAGS};
        if let Ok(heap) = GetProcessHeap() {
            HeapCompact(heap, HEAP_FLAGS(0));
        }
    }
    result
}

/// The names of the parts a file cut into `n` parts gets: "Holiday.7z.001", "Holiday.7z.002"...
pub fn part_names(name: &str, n: u32) -> Vec<String> {
    (1..=n).map(|i| format!("{name}.{i:03}")).collect()
}

/// Cuts the finished archive `path` into `n` parts of the same size (the last one may be a few
/// bytes smaller): `path.001`, `path.002`... (see [`part_names`]), which 7-Zip and Glint read as
/// one file again. Done in place, from the end, so it needs room for only one part more. Returns
/// the parts' paths. On a failure the parts made so far are put back, so `path` is whole again.
pub fn cut_into_parts(path: &str, n: u32) -> Result<Vec<String>, String> {
    let len = std::fs::metadata(path).map_err(|e| write_error(Path::new(path), &e))?.len();
    let n = u64::from(n.max(1)).min(len.max(1));
    cut(path, len.div_ceil(n).max(1))
}

/// The most parts a file is cut into (their numbers have three digits).
pub const MOST_CUT_PARTS: u64 = 999;

/// Cuts the finished archive `path` into parts of `size` bytes each (the last one smaller), as
/// [`cut_into_parts`] does. One that fits in one part stays as it is: its path is all that's
/// returned. More than [`MOST_CUT_PARTS`] parts: refused, and `path` is left whole.
pub fn cut_by_size(path: &str, size: u64) -> Result<Vec<String>, String> {
    let len = std::fs::metadata(path).map_err(|e| write_error(Path::new(path), &e))?.len();
    if len <= size {
        return Ok(vec![path.to_string()]);
    }
    if len.div_ceil(size.max(1)) > MOST_CUT_PARTS {
        return Err(format!("that would make over {MOST_CUT_PARTS} files. Pick a bigger size."));
    }
    cut(path, size.max(1))
}

/// Moves `from` to `to` on its own drive, never replacing a file already at `to` (that fails).
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVE_FILE_FLAGS};
    let wide = |p: &Path| -> Vec<u16> { std::os::windows::ffi::OsStrExt::encode_wide(p.as_os_str()).chain([0]).collect() };
    let (f, t) = (wide(from), wide(to));
    // SAFETY: both paths are NUL-terminated and outlive the call. Without
    // MOVEFILE_REPLACE_EXISTING a file already at `to` makes this fail.
    unsafe { MoveFileExW(PCWSTR(f.as_ptr()), PCWSTR(t.as_ptr()), MOVE_FILE_FLAGS(0)) }.map_err(|e| io::Error::from_raw_os_error(e.code().0 & 0xFFFF))
}

/// `path` itself when none of its `n` part names is in use; otherwise it's first renamed to a
/// free name ("Docs (2).zip") whose parts are all free too, so cutting never touches a file
/// that was already there.
fn free_for_parts(path: &str, n: u32) -> Result<String, String> {
    let taken = |p: &str| Path::new(p).exists() || std::fs::symlink_metadata(p).is_ok();
    if !part_names(path, n).iter().any(|p| taken(p)) {
        return Ok(path.to_string());
    }
    let here = Path::new(path);
    let dir = here.parent().unwrap_or(Path::new(""));
    let name = here.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let at = |n: &str| dir.join(n).to_string_lossy().into_owned();
    let free = free_name(&name, false, |c| taken(&at(c)) || part_names(&at(c), n).iter().any(|p| taken(p)));
    let to = dir.join(&free);
    if free == name || to.exists() {
        return Err(format!("\u{201c}{}\u{201d} is already there, and no free name was found.", part_names(&name, n).into_iter().find(|p| taken(&at(p))).unwrap_or(name)));
    }
    rename_new(here, &to).map_err(|e| write_error(&to, &e))?;
    Ok(to.to_string_lossy().into_owned())
}

/// Cuts `path` into parts of `size` bytes (see [`cut_into_parts`]). A file already named like
/// one of the parts is never replaced or removed: the archive takes a free name first (see
/// [`free_for_parts`]), so the parts returned may be named after that.
fn cut(path: &str, size: u64) -> Result<Vec<String>, String> {
    let len = std::fs::metadata(path).map_err(|e| write_error(Path::new(path), &e))?.len();
    let n = len.div_ceil(size).max(1);
    let original = path;
    let path = &free_for_parts(path, n as u32)?;
    let result = cut_in_place(path, size, n);
    if result.is_err() && path != original {
        // Whole again after a failure: back under the name it was made with.
        let _ = rename_new(Path::new(path), Path::new(original));
    }
    result
}

/// [`cut`], once all `n` part names of `path` are known to be free.
fn cut_in_place(path: &str, size: u64, n: u64) -> Result<Vec<String>, String> {
    let mut file = std::fs::OpenOptions::new().read(true).write(true).open(path).map_err(|e| write_error(Path::new(path), &e))?;
    let len = file.metadata().map_err(|e| write_error(Path::new(path), &e))?.len();
    let names = part_names(path, n as u32);
    // The last parts first: each is copied out, and the file shortened to what's before it.
    let mut made: Vec<(PathBuf, u64)> = Vec::new();
    let mut result = Ok(());
    for i in (1..n).rev() {
        let start = i * size;
        let to = PathBuf::from(&names[i as usize]);
        // (A file already there isn't ours: it's never removed.)
        let mut out = match File::create_new(&to) {
            Ok(out) => out,
            Err(e) => {
                result = Err(write_error(&to, &e));
                break;
            }
        };
        let copied = (|| -> io::Result<()> {
            file.seek(io::SeekFrom::Start(start))?;
            io::copy(&mut (&mut file).take(len.min(start + size) - start), &mut out)?;
            out.sync_all()?;
            file.set_len(start)
        })();
        drop(out);
        if let Err(e) = copied {
            let _ = std::fs::remove_file(&to);
            result = Err(write_error(&to, &e));
            break;
        }
        made.push((to, start));
    }
    if let Err(why) = result {
        // Put back what was cut off, in order.
        for (part, start) in made.iter().rev() {
            if let Ok(mut from) = File::open(part) {
                if file.seek(io::SeekFrom::Start(*start)).is_ok() && io::copy(&mut from, &mut file).is_ok() {
                    let _ = std::fs::remove_file(part);
                }
            }
        }
        return Err(why);
    }
    drop(file);
    rename_new(Path::new(path), Path::new(&names[0])).map_err(|e| write_error(Path::new(&names[0]), &e))?;
    Ok(names.into_iter().take(n as usize).collect())
}

/// Whether Compress packs on several cores ("Use multiple cores" under Settings > Tools, off by default).
static ALL_CORES: AtomicBool = AtomicBool::new(false);

/// Settings' "Use multiple cores" (main.rs at start, the Settings window on a change).
pub fn set_pack_all_cores(on: bool) {
    ALL_CORES.store(on, Ordering::Relaxed);
}

/// How many cores Compress may keep busy: one, or with "Use multiple cores" on, what this PC
/// really has ([`cores_to_pack_on`]).
fn pack_cores() -> usize {
    if ALL_CORES.load(Ordering::Relaxed) {
        cores_to_pack_on(std::thread::available_parallelism().map_or(1, |n| n.get()))
    } else {
        1
    }
}

/// On a PC with `cores` cores: all but one, so the PC stays usable while it packs, and never
/// fewer than one. A PC with one or two cores packs on one, the same as with the setting off.
fn cores_to_pack_on(cores: usize) -> usize {
    cores.saturating_sub(1).max(1)
}

/// A file packed on its own, waiting to go into the zip at its place: a zip of just that file, in
/// memory or (when big) in a hidden file next to the new zip.
enum Piece {
    Memory(Vec<u8>),
    Disk(PathBuf),
}

impl Piece {
    fn discard(self) {
        if let Piece::Disk(path) = self {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Files up to this size are packed in memory when several are packed at once; bigger ones into a
/// hidden file next to the new zip (so memory stays low: at most two pieces per core wait).
const PIECE_IN_MEMORY: u64 = 8 << 20;

fn zip_problem(out: &Path) -> impl Fn(zip::result::ZipError) -> String + '_ {
    move |e| match e {
        zip::result::ZipError::Io(e) => write_error(out, &e),
        e => format!("Failed to write \u{201c}{}\u{201d} ({e}).", out.display()),
    }
}

/// How a file or folder goes into the zip: Deflate at zlib's usual level (or Zstandard), its date,
/// AES-256 with a password.
fn zip_options<'k>(p: &Packed, password: Option<&'k str>) -> zip::write::FileOptions<'k, 'static, ()> {
    let (method, level) = if packs_zstandard() { (zip::CompressionMethod::Zstd, i64::from(ZSTANDARD_LEVEL)) } else { (zip::CompressionMethod::Deflated, 6) };
    let mut opts = zip::write::SimpleFileOptions::default().compression_method(method).compression_level(Some(level));
    if let Some(t) = p.modified.and_then(dos_time) {
        opts = opts.last_modified_time(t);
    }
    if p.is_dir {
        return opts;
    }
    let opts = opts.large_file(p.size >= ZIP64_FROM);
    match password {
        Some(pw) => opts.with_aes_encryption(zip::AesMode::Aes256, pw),
        None => opts,
    }
}

/// Packs the file `p` into `zip` as its next entry.
fn zip_file<W: Write + io::Seek>(zip: &mut zip::ZipWriter<W>, p: &Packed, password: Option<&str>, out: &Path, meter: &Meter, buf: &mut [u8]) -> Result<(), String> {
    zip.start_file(p.name.as_str(), zip_options(p, password)).map_err(zip_problem(out))?;
    let mut feed = Feed::new(&p.path, meter);
    loop {
        let n = match feed.read(buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(_) => return Err(meter.problem().unwrap_or_else(|| read_error(&p.path, &io::Error::other("read failed")))),
        };
        zip.write_all(&buf[..n]).map_err(|e| write_error(out, &e))?;
    }
}

fn pack_zip(plan: &Packing, file: File, out: &Path, password: Option<&str>, meter: &Meter) -> Result<(), String> {
    let mut zip = zip::ZipWriter::new(BufWriter::new(file));
    let files = plan.items.iter().filter(|p| !p.is_dir).count();
    let workers = pack_cores().min(MOST_THREADS).min(files);
    if workers > 1 {
        pack_zip_at_once(plan, &mut zip, out, password, meter, workers)?;
    } else {
        let mut buf = vec![0u8; 256 * 1024];
        for p in &plan.items {
            if p.is_dir {
                zip.add_directory(p.name.as_str(), zip_options(p, password)).map_err(zip_problem(out))?;
            } else {
                zip_file(&mut zip, p, password, out, meter, &mut buf)?;
            }
        }
    }
    let mut w = zip.finish().map_err(zip_problem(out))?;
    w.flush().map_err(|e| write_error(out, &e))
}

/// Packs `workers` files at once, each on a core of its own, and puts them into `zip` in the
/// plan's order as they're done (Deflate packs one file on one core, so this is what makes a zip
/// of many files faster; one big file still takes as long as before). The zip comes out the same
/// as packed one by one.
fn pack_zip_at_once<W: Write + io::Seek>(plan: &Packing, zip: &mut zip::ZipWriter<W>, out: &Path, password: Option<&str>, meter: &Meter, workers: usize) -> Result<(), String> {
    use std::sync::atomic::AtomicUsize;
    use std::sync::{mpsc, Condvar};
    let order: Vec<&Packed> = plan.items.iter().filter(|p| !p.is_dir).collect();
    // How far ahead of the writer the packers may get: two pieces a core, and not much more than
    // BIG_AHEAD bytes of big files (packed into hidden files next to the zip) at once.
    let ahead = workers * 2;
    let sizes: Vec<u64> = order.iter().map(|p| p.size).collect();
    let big = big_ahead_sums(&sizes);
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    // (How many pieces are in the zip; the packers wait on it when far enough ahead.)
    let written = (Mutex::new(0usize), Condvar::new());
    let task = crate::fileops::copyqueue::share();
    let (tx, rx) = mpsc::channel::<(usize, Result<Piece, String>)>();
    let tag = format!("{}.{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
    let result = std::thread::scope(|s| {
        for _ in 0..workers {
            let tx = tx.clone();
            let (order, next, stop, written, task, tag, big) = (&order, &next, &stop, &written, &task, &tag, &big);
            s.spawn(move || {
                task.enter();
                let mut buf = vec![0u8; 256 * 1024];
                loop {
                    let k = next.fetch_add(1, Ordering::SeqCst);
                    if k >= order.len() || stop.load(Ordering::SeqCst) {
                        return;
                    }
                    {
                        let (lock, turn) = written;
                        let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
                        while !may_pack(k, *done, ahead, big) && !stop.load(Ordering::SeqCst) {
                            done = turn.wait(done).unwrap_or_else(|e| e.into_inner());
                        }
                    }
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    let piece = pack_piece(order[k], k, tag, out, password, meter, &mut buf);
                    if piece.is_err() {
                        stop.store(true, Ordering::SeqCst);
                    }
                    if let Err(e) = tx.send((k, piece)) {
                        if let (_, Ok(p)) = e.0 {
                            p.discard();
                        }
                        return;
                    }
                }
            });
        }
        drop(tx);
        let mut waiting: BTreeMap<usize, Result<Piece, String>> = BTreeMap::new();
        let mut k = 0;
        let mut outcome = Ok(());
        for p in &plan.items {
            if p.is_dir {
                if let Err(e) = zip.add_directory(p.name.as_str(), zip_options(p, password)) {
                    outcome = Err(zip_problem(out)(e));
                    break;
                }
                continue;
            }
            let piece = loop {
                if let Some(r) = waiting.remove(&k) {
                    break r;
                }
                match rx.recv() {
                    Ok((i, r)) => {
                        waiting.insert(i, r);
                    }
                    Err(_) => break Err(meter.take_problem().unwrap_or_else(|| format!("Failed to write \u{201c}{}\u{201d}.", out.display()))),
                }
            };
            let put = piece.and_then(|piece| {
                let r = put_piece(zip, &piece, out);
                piece.discard();
                r
            });
            if let Err(why) = put {
                outcome = Err(why);
                break;
            }
            k += 1;
            let (lock, turn) = &written;
            *lock.lock().unwrap_or_else(|e| e.into_inner()) = k;
            turn.notify_all();
        }
        if outcome.is_err() {
            stop.store(true, Ordering::SeqCst);
            written.1.notify_all();
        }
        // Whatever was packed and not used goes (the packers end once they see `stop`).
        for (_, r) in std::mem::take(&mut waiting) {
            if let Ok(p) = r {
                p.discard();
            }
        }
        for (_, r) in rx.iter() {
            if let Ok(p) = r {
                p.discard();
            }
        }
        outcome
    });
    result
}

/// Packs the file `p` (the `k`th) on its own: see [`Piece`].
/// About how many bytes of big files (over [`PIECE_IN_MEMORY`], each packed into a hidden file
/// next to the zip) may be packed at once, the one going into the zip next included.
const BIG_AHEAD: u64 = 2 * 1024 * 1024 * 1024;

/// For each place `i` in the files to pack, how many bytes the big files before it hold (one more
/// than there are files: the last is all of them).
fn big_ahead_sums(sizes: &[u64]) -> Vec<u64> {
    let mut sums = Vec::with_capacity(sizes.len() + 1);
    let mut total = 0u64;
    sums.push(0);
    for &size in sizes {
        if size > PIECE_IN_MEMORY {
            total = total.saturating_add(size);
        }
        sums.push(total);
    }
    sums
}

/// Whether a packer may start on file `k` while `done` files are in the zip: the next one always
/// may; another only within `ahead` files, and while the big ones from `done` to it hold at most
/// [`BIG_AHEAD`] bytes (`big`: [`big_ahead_sums`]), so a folder of huge videos doesn't need many
/// extra copies' worth of room.
fn may_pack(k: usize, done: usize, ahead: usize, big: &[u64]) -> bool {
    if k <= done {
        return true;
    }
    let held = big.get(k + 1).zip(big.get(done)).map_or(0, |(to, from)| to.saturating_sub(*from));
    k < done + ahead && held <= BIG_AHEAD
}

fn pack_piece(p: &Packed, k: usize, tag: &str, out: &Path, password: Option<&str>, meter: &Meter, buf: &mut [u8]) -> Result<Piece, String> {
    if p.size <= PIECE_IN_MEMORY {
        let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::with_capacity(p.size as usize / 2 + 1024)));
        zip_file(&mut zip, p, password, out, meter, buf)?;
        return Ok(Piece::Memory(zip.finish().map_err(zip_problem(out))?.into_inner()));
    }
    let name = format!(".{}.{tag}.{k}.part", out.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
    let path = out.with_file_name(name);
    let made = (|| {
        use std::os::windows::fs::OpenOptionsExt;
        // Hidden, and kept in memory by Windows where it can (it is read back at once and deleted).
        const HIDDEN_TEMPORARY: u32 = 0x2 | 0x100;
        let file = std::fs::OpenOptions::new().read(true).write(true).create_new(true).attributes(HIDDEN_TEMPORARY).open(&path).map_err(|e| write_error(&path, &e))?;
        let mut zip = zip::ZipWriter::new(BufWriter::new(file));
        zip_file(&mut zip, p, password, out, meter, buf)?;
        let mut w = zip.finish().map_err(zip_problem(out))?;
        w.flush().map_err(|e| write_error(&path, &e))
    })();
    match made {
        Ok(()) => Ok(Piece::Disk(path)),
        Err(why) => {
            let _ = std::fs::remove_file(&path);
            Err(why)
        }
    }
}

/// Copies the packed file in `piece` into `zip` as it is (no packing again).
fn put_piece<W: Write + io::Seek>(zip: &mut zip::ZipWriter<W>, piece: &Piece, out: &Path) -> Result<(), String> {
    fn copy<W: Write + io::Seek, R: Read + io::Seek>(zip: &mut zip::ZipWriter<W>, from: R, out: &Path) -> Result<(), String> {
        let mut one = zip::ZipArchive::new(from).map_err(zip_problem(out))?;
        let entry = one.by_index_raw(0).map_err(zip_problem(out))?;
        zip.raw_copy_file(entry).map_err(zip_problem(out))
    }
    match piece {
        Piece::Memory(bytes) => copy(zip, io::Cursor::new(bytes.as_slice()), out),
        Piece::Disk(path) => copy(zip, BufReader::new(File::open(path).map_err(|e| read_error(path, &e))?), out),
    }
}

fn pack_7z(plan: &Packing, file: File, out: &Path, password: Option<&str>, meter: &Meter) -> Result<(), String> {
    use sevenz_rust2::ArchiveWriter;
    let seven_error = |e: sevenz_rust2::Error| meter.take_problem().unwrap_or_else(|| format!("Failed to write \u{201c}{}\u{201d} ({e}).", out.display()));
    let mut w = ArchiveWriter::new(BufWriter::new(file)).map_err(seven_error)?;
    // Files go in solid blocks of up to SOLID_BLOCK bytes, packed together. Those already packed
    // (photos, videos, archives...), which LZMA2 would only spend its time on, are stored as they
    // are, in blocks of their own: (files, bytes) for each kind.
    let mut packed: (Vec<&Packed>, u64) = (Vec::new(), 0);
    let mut stored: (Vec<&Packed>, u64) = (Vec::new(), 0);
    let (level, most_dict) = pack_setup();
    let block_size = solid_block(pack_cores().min(packers_with_room()), most_dict);
    // Folders go in first and empty files last. The 7z's list of which entries without data are
    // files ends at the last such file, but readers want it as long as there are entries without
    // data: with several folders after the last empty file (8 always did it) nothing could open the
    // 7z (sevenz-rust2 0.24).
    for p in plan.items.iter().filter(|p| p.is_dir) {
        w.push_archive_entry::<&[u8]>(sevenz_entry(p), None).map_err(seven_error)?;
    }
    let mut empties: Vec<&Packed> = Vec::new();
    // Whether each file is stored or packed is decided a stretch of files ahead, on several
    // threads (each look reads a little of the file), rather than one file at a time here.
    for stretch in plan.items.chunks(DECIDE_AHEAD) {
        let decided = decide_all(stretch);
        for (p, decision) in stretch.iter().zip(decided) {
            if p.is_dir {
                continue;
            }
            // (A file that was empty when found but has something in it now is packed as it is
            // now, like a file whose size changed otherwise.)
            if p.size == 0 && std::fs::metadata(&p.path).map_or(true, |m| m.len() == 0) {
                empties.push(p);
                continue;
            }
            let store = decision.unwrap_or_else(|| already_packed(p));
            let block = if store { &mut stored } else { &mut packed };
            block.0.push(p);
            block.1 += p.size;
            if block.1 >= block_size {
                push_block(&mut w, block, store, (level, most_dict), password, meter).map_err(seven_error)?;
            }
        }
    }
    push_block(&mut w, &mut packed, false, (level, most_dict), password, meter).map_err(seven_error)?;
    push_block(&mut w, &mut stored, true, (level, most_dict), password, meter).map_err(seven_error)?;
    for p in empties {
        w.push_archive_entry::<&[u8]>(sevenz_entry(p), None).map_err(seven_error)?;
    }
    // (The list of names is locked when the last methods set have AES in them: set them here too,
    // for a 7z of only folders and empty files, which has no blocks.)
    if let Some(pw) = password {
        use sevenz_rust2::{encoder_options::AesEncoderOptions, EncoderConfiguration, EncoderMethod};
        w.set_content_methods(vec![AesEncoderOptions::new(sevenz_rust2::Password::new(pw)).into(), EncoderConfiguration::new(EncoderMethod::COPY)]);
    }
    let mut f = w.finish().map_err(|e| meter.take_problem().unwrap_or_else(|| write_error(out, &e)))?;
    f.flush().map_err(|e| write_error(out, &e))
}

/// How many files [`pack_7z`] decides about at a time, ahead of packing them.
const DECIDE_AHEAD: usize = 256;

/// [`already_packed`] for each file of `items` that needs a look (files of 1 MB or more, of a kind
/// that isn't known to be packed), on up to 8 threads at once; None for the rest, which are
/// decided at once by name or size.
fn decide_all(items: &[Packed]) -> Vec<Option<bool>> {
    use std::sync::atomic::AtomicUsize;
    let needs_look = |p: &Packed| !p.is_dir && p.size >= TRY_FROM && !is_packed_kind(&p.name);
    let looks = items.iter().filter(|p| needs_look(p)).count();
    let threads = pack_cores().min(8).min(looks);
    if threads <= 1 {
        return items.iter().map(|_| None).collect();
    }
    let next = AtomicUsize::new(0);
    let found: Vec<Mutex<Option<bool>>> = items.iter().map(|_| Mutex::new(None)).collect();
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(p) = items.get(i) else { break };
                if needs_look(p) {
                    *found[i].lock().unwrap_or_else(|e| e.into_inner()) = Some(already_packed(p));
                }
            });
        }
    });
    found.into_iter().map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner())).collect()
}

/// The most bytes one solid block of a 7z holds when `threads` pack it with pieces of `dict`
/// bytes: two pieces for each thread, so all of them have work until the block is
/// nearly done - a block of 64 MB was only 8 pieces, which left half of a 16-core PC waiting at
/// the end of each block. 64 MB at least, 256 MB at most (unpacking one file from a 7z goes
/// through its block from the start).
fn solid_block(threads: usize, dict: u32) -> u64 {
    (threads as u64 * 2 * u64::from(dict)).clamp(SOLID_BLOCK, SOLID_BLOCK_MOST)
}

/// The 7z entry for `p`: what sevenz_rust2's `ArchiveEntry::from_path` makes, but from what the
/// walk already found (from_path asks the disk again, which opens each file three more times).
fn sevenz_entry(p: &Packed) -> sevenz_rust2::ArchiveEntry {
    use sevenz_rust2::NtTime;
    // (A time before 1601 isn't kept, as from_path keeps none.)
    let time = |t: Option<SystemTime>| t.and_then(|t| NtTime::try_from(t).ok()).filter(|&t| u64::from(t) > 0);
    let mut entry = sevenz_rust2::ArchiveEntry { name: p.name.clone(), has_stream: !p.is_dir, is_directory: p.is_dir, ..Default::default() };
    if let Some(t) = time(p.modified) {
        entry.last_modified_date = t;
        entry.has_last_modified_date = true;
    }
    if let Some(t) = time(p.created) {
        entry.creation_date = t;
        entry.has_creation_date = true;
    }
    if let Some(t) = time(p.accessed) {
        entry.access_date = t;
        entry.has_access_date = true;
    }
    if let Some(a) = p.attributes {
        entry.windows_attributes = a;
        entry.has_windows_attributes = true;
    }
    entry
}

/// Kinds of file that are packed already: LZMA2 makes them a percent or two smaller at most, at
/// its full (slow) speed.
const PACKED_KINDS: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "heic", "heif", "avif", "jxl", "mp4", "m4v", "mkv", "webm", "mov", "avi", "wmv", "flv", "mp3", "m4a", "aac", "ogg", "opus", "flac", "wma", "zip", "7z", "rar", "gz", "tgz", "bz2", "xz", "zst", "lz4", "lzma", "cab", "jar", "apk", "docx", "xlsx", "pptx", "odt", "ods", "odp", "epub",
];
/// From this size a file of another kind is tried first ([`barely_shrinks`]): smaller ones take
/// little time anyway.
const TRY_FROM: u64 = 1 << 20;

/// Whether `p` goes into the 7z stored as it is: a kind that's packed already, or a big file
/// whose data doesn't shrink (random-looking: packed or encrypted data with another name).
fn already_packed(p: &Packed) -> bool {
    is_packed_kind(&p.name) || (p.size >= TRY_FROM && barely_shrinks(&p.path, p.size))
}

/// The extension of the file named `name` (a path inside the archive), in lower case.
fn extension_of(name: &str) -> String {
    let name = name.rsplit('/').next().unwrap_or("");
    match name.rfind('.') {
        Some(i) if i > 0 => name[i + 1..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// Whether the file named `name` is of a kind that's packed already ([`PACKED_KINDS`]).
fn is_packed_kind(name: &str) -> bool {
    PACKED_KINDS.contains(&extension_of(name).as_str())
}

/// Whether three samples of this file (its start, middle and end) shrink by less than 2% with a
/// quick Deflate. False when it can't be read: then packing it says why.
fn barely_shrinks(path: &Path, size: u64) -> bool {
    const SAMPLE: u64 = 64 * 1024;
    /// Counts what's written to it.
    struct Count(u64);
    impl Write for Count {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0 += buf.len() as u64;
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let Ok(mut file) = File::open(path) else { return false };
    let mut deflate = flate2::write::DeflateEncoder::new(Count(0), flate2::Compression::fast());
    let mut buf = vec![0u8; SAMPLE as usize];
    let mut read = 0u64;
    for at in [0, (size / 2).saturating_sub(SAMPLE / 2), size.saturating_sub(SAMPLE)] {
        if file.seek(io::SeekFrom::Start(at)).is_err() {
            return false;
        }
        let mut n = 0;
        while n < buf.len() {
            match file.read(&mut buf[n..]) {
                Ok(0) => break,
                Ok(m) => n += m,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return false,
            }
        }
        // (Each sample apart: the next one's start shouldn't look like a repeat of this one.)
        if deflate.write_all(&buf[..n]).and_then(|()| deflate.flush()).is_err() {
            return false;
        }
        read += n as u64;
    }
    let Ok(Count(out)) = deflate.finish() else { return false };
    // (A file that's shorter now than it was is packed as it is.)
    read >= SAMPLE && out * 100 >= read * 98
}

/// Packs these files (`block.1` bytes in all) together as one solid block of the 7z: stored as
/// they are, or with LZMA2 sized for them ([`lzma2_setup`]). Leaves `block` empty.
fn push_block<W: Write + io::Seek>(w: &mut sevenz_rust2::ArchiveWriter<W>, block: &mut (Vec<&Packed>, u64), store: bool, (level, most_dict): (u32, u32), password: Option<&str>, meter: &Meter) -> Result<(), sevenz_rust2::Error> {
    use sevenz_rust2::encoder_options::{AesEncoderOptions, Lzma2Options};
    use sevenz_rust2::{EncoderConfiguration, EncoderMethod};
    let (files, bytes) = (std::mem::take(&mut block.0), std::mem::take(&mut block.1));
    if files.is_empty() {
        return Ok(());
    }
    // With a password, AES comes first: the packed data is what's locked.
    let lock: Vec<EncoderConfiguration> = password.map(|pw| AesEncoderOptions::new(sevenz_rust2::Password::new(pw)).into()).into_iter().collect();
    if store {
        w.set_content_methods([lock, vec![EncoderConfiguration::new(EncoderMethod::COPY)]].concat());
    } else if packs_zstandard() {
        let options = sevenz_rust2::encoder_options::ZstandardOptions::from_level(ZSTANDARD_LEVEL);
        w.set_content_methods([lock, vec![EncoderConfiguration::from(options)]].concat());
    } else {
        let (dict, threads) = lzma2_setup(bytes, pack_cores().min(packers_with_room()), most_dict);
        let mut options = if threads > 1 {
            // (Chunk size 0: one dictionary's worth for each thread, the smallest allowed.)
            Lzma2Options::from_level_mt(level, threads, 0)
        } else {
            Lzma2Options::from_level(level)
        };
        options.set_dictionary_size(dict);
        w.set_content_methods([lock, vec![EncoderConfiguration::from(options)]].concat());
    }
    let entries = files.iter().map(|p| sevenz_entry(p)).collect();
    let feeds = files.iter().map(|p| sevenz_rust2::SourceReader::new(Feed::new(&p.path, meter))).collect();
    w.push_archive_entries(entries, feeds).map(|_| ())
}

/// How hard the next 7z is packed (Settings > Tools > Compress): 0 Smallest, 1 Balanced, 2 Fastest.
static PACK_SPEED: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(1);

/// Settings' "7z packing" (main.rs at start, the Settings window on a change).
pub fn set_pack_speed(speed: crate::settings::PackSpeed) {
    use crate::settings::PackSpeed;
    let n = match speed {
        PackSpeed::Smallest => 0,
        PackSpeed::Balanced => 1,
        PackSpeed::Fastest => 2,
    };
    PACK_SPEED.store(n, Ordering::Relaxed);
}

/// The LZMA2 level and the biggest dictionary the next 7z is packed with. Measured on made-up
/// game-like data (sound, tables, random bytes) on a 16-core PC, 15 threads: level 6 with 8 MB
/// packed 41 MB/s and left 66.6% of the size; level 5 with 256 KB, 78 MB/s and 65.9%; level 1
/// with 256 KB, 187 MB/s and 79.5%. A small dictionary is quicker mostly because the packer's
/// tables stay in the processor's cache; a big one finds repeats further apart.
fn pack_setup() -> (u32, u32) {
    match PACK_SPEED.load(Ordering::Relaxed) {
        0 => (6, LEVEL_DICT),
        2 => (1, FAST_DICT),
        _ => (5, FAST_DICT),
    }
}
/// Whether zip and 7z files are packed with Zstandard ("Use Zstandard" under Compress).
static ZSTANDARD: AtomicBool = AtomicBool::new(false);

/// Settings' "Use Zstandard" (main.rs at start, the Settings window on a change).
pub fn set_pack_zstandard(on: bool) {
    ZSTANDARD.store(on, Ordering::Relaxed);
}

fn packs_zstandard() -> bool {
    ZSTANDARD.load(Ordering::Relaxed)
}
/// Zstandard's level (its own usual one). Its packer in the 7z library runs on one core, whatever
/// "Use multiple cores" says (a zip still packs one file on each core).
const ZSTANDARD_LEVEL: u32 = 3;
/// The dictionary Balanced and Fastest use at most.
const FAST_DICT: u32 = 256 << 10;
/// Level 6's dictionary: the most a block is given.
const LEVEL_DICT: u32 = 8 << 20;
/// The least a block is given.
const MIN_DICT: u32 = 64 << 10;
/// The most packers that run at once. (It was 8, which left half of a 16-core PC idle: 15 threads
/// packed 39 MB/s where 8 packed 28.)
const MOST_THREADS: usize = 16;

/// How the 7z packer is set up for a solid block of `bytes`, on a PC with `cores`: (dictionary
/// size, threads). The packer's memory goes with its dictionary - its match tables are about
/// eleven times as big, whatever it's given to pack, so level 6's 8 MB took about 95 MB for each
/// thread even for one small file - and a dictionary bigger than the data finds nothing more. So
/// it's the next power of two up from the data (64 KB at least, 8 MB at most). Threads each pack a
/// dictionary's worth of their own (and hold a packer each), so there's one for each such piece,
/// up to 16 (a block of many files is 8 pieces, one big file can be more): a block smaller than one piece is packed by one packer, without
/// a thread pool.
fn lzma2_setup(bytes: u64, cores: usize, most_dict: u32) -> (u32, u32) {
    let dict = bytes.clamp(1, u64::from(most_dict)).next_power_of_two().max(u64::from(MIN_DICT)) as u32;
    let pieces = bytes.div_ceil(u64::from(dict)).max(1);
    let threads = (cores.clamp(1, MOST_THREADS) as u64).min(pieces) as u32;
    (dict, threads)
}

/// How many full-size packers (about 100 MB each) fit in a quarter of the memory free now, one
/// at least: on a PC short of memory a big 7z is packed by fewer threads rather than pushing
/// everything else out to the page file.
fn packers_with_room() -> usize {
    free_memory().map_or(MOST_THREADS, |free| ((free / 4 / (12 * u64::from(LEVEL_DICT))) as usize).max(1))
}

/// How many bytes of the PC's memory are free now. None when Windows doesn't say.
fn free_memory() -> Option<u64> {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: a plain query filling our own struct, its size given.
    unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
    Some(status.ullAvailPhys)
}

/// How far unpacking or packing is, for the copy queue's list (copyqueue.rs) - and whether it was
/// cancelled. Outside the queue (extracting to Glint's temporary folder) it never stops anything.
struct Meter {
    /// Bytes to go through in all (0: unknown).
    total: u64,
    done: AtomicU64,
    /// What went wrong reading a file, in plain words (the packers' own errors say less).
    problem: Mutex<Option<String>>,
    /// Several threads unpack, and one of them failed: the others stop as at a CANCEL.
    stopped: AtomicBool,
}

impl Meter {
    fn new(total: u64) -> Meter {
        Meter { total, done: AtomicU64::new(0), problem: Mutex::new(None), stopped: AtomicBool::new(false) }
    }

    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }

    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    /// `n` more bytes are done. Holds here while paused. False: cancelled, or stopped. (Files
    /// packed or unpacked at once report from several threads.)
    fn add(&self, n: u64) -> bool {
        if self.stopped() {
            return false;
        }
        let done = self.done.fetch_add(n, Ordering::Relaxed) + n;
        if self.total == 0 {
            return crate::fileops::copyqueue::between_items();
        }
        crate::fileops::copyqueue::progress(1_000_000, (done.min(self.total) as u128 * 1_000_000 / self.total as u128) as u32)
    }

    fn done(&self) -> u64 {
        self.done.load(Ordering::Relaxed)
    }

    fn set_done(&self, n: u64) {
        self.done.store(n, Ordering::Relaxed);
    }

    /// Keeps what went wrong, in plain words.
    fn fail(&self, why: String) {
        self.problem.lock().unwrap_or_else(|e| e.into_inner()).replace(why);
    }

    fn take_problem(&self) -> Option<String> {
        self.problem.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    /// What went wrong, left in place (several packers may stop over the same thing).
    fn problem(&self) -> Option<String> {
        self.problem.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// A file being packed: opened when first read (a block can hold thousands), closed when read to
/// its end. Read problems and CANCEL are kept in the meter, in plain words.
struct Feed<'a> {
    path: &'a Path,
    /// Read 1 MB at a time: the packers ask for 4 KB at a time, which was one trip to the disk
    /// each.
    file: Option<BufReader<File>>,
    ended: bool,
    meter: &'a Meter,
}

impl<'a> Feed<'a> {
    fn new(path: &'a Path, meter: &'a Meter) -> Feed<'a> {
        Feed { path, file: None, ended: false, meter }
    }

    fn fail(&self, why: String) -> io::Error {
        self.meter.fail(why);
        io::Error::other("stopped")
    }
}

/// How much [`Feed`] reads from the disk at a time.
const READ_AT_ONCE: usize = 1 << 20;

impl Read for Feed<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.ended {
            return Ok(0);
        }
        if self.file.is_none() {
            match File::open(self.path) {
                Ok(f) => self.file = Some(BufReader::with_capacity(READ_AT_ONCE, f)),
                Err(e) => return Err(self.fail(read_error(self.path, &e))),
            }
        }
        let n = match self.file.as_mut().map(|f| f.read(buf)) {
            Some(Ok(n)) => n,
            Some(Err(e)) => return Err(self.fail(read_error(self.path, &e))),
            None => 0,
        };
        if n == 0 {
            self.ended = true;
            self.file = None;
        } else if !self.meter.add(n as u64) {
            return Err(self.fail(CANCELLED.to_string()));
        }
        Ok(n)
    }
}

// ---------------------------------------------------------------- temp folder

/// A new, empty folder for one take-out from this archive (to open its items, copy them or drag
/// them out). It's numbered (1, 2...) inside the archive's own folder in %TEMP%\Glint\archives,
/// named after the archive's path and when it last changed. Each take-out has its own, so two
/// folders of the same name from different places in the archive aren't mixed together, and a
/// file still open from an earlier take-out isn't in the way.
pub fn temp_dir_for(archive: &str) -> Result<String, String> {
    fresh_folder_in(&temp_home(archive)?)
}

/// A new numbered folder (1, 2...) in `dir`, for [`temp_dir_for`].
fn fresh_folder_in(dir: &Path) -> Result<String, String> {
    // The earlier take-outs stay (for two days: `forget_old_versions`), so counting starts past them.
    let mut n = std::fs::read_dir(dir).map_or(0, |d| d.count()) + 1;
    let mut remade = false;
    loop {
        let fresh = dir.join(n.to_string());
        match std::fs::create_dir(&fresh) {
            Ok(()) => return Ok(fresh.to_string_lossy().into_owned()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => n += 1,
            // (The start-up clean-up removes an archive's folder once it's empty, and may just have
            // removed this one: made again, once.)
            Err(e) if e.kind() == io::ErrorKind::NotFound && !remade => {
                remade = true;
                std::fs::create_dir_all(dir).map_err(|e| write_error(dir, &e))?;
            }
            Err(e) => return Err(write_error(&fresh, &e)),
        }
    }
}

/// The archive's own folder in %TEMP%\Glint\archives (made if need be), named after the archive's
/// path and when it last changed.
fn temp_home(archive: &str) -> Result<PathBuf, String> {
    let meta = std::fs::metadata(archive).map_err(|e| open_error(&e))?;
    let changed = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() as u64);
    let hash = fnv(archive.to_lowercase().bytes().chain(changed.to_le_bytes()));
    let dir = std::env::temp_dir().join("Glint").join("archives").join(format!("{:012x}", hash >> 16));
    std::fs::create_dir_all(&dir).map_err(|e| write_error(&dir, &e))?;
    Ok(dir)
}

/// FNV-1a: tiny, and the same on every run (unlike std's hasher).
fn fnv(bytes: impl Iterator<Item = u8>) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash = (hash ^ byte as u64).wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

// ---------------------------------------------------------------- times and errors

/// A zip's time (local time, two-second steps, as MS-DOS kept it) as a FILETIME; 0 if it's not a
/// real date.
fn local_to_filetime(year: u16, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> u64 {
    if !(1980..=2107).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return 0;
    }
    let local = SYSTEMTIME { wYear: year, wMonth: month as u16, wDay: day as u16, wHour: hour as u16, wMinute: minute as u16, wSecond: second as u16, ..Default::default() };
    let mut utc = SYSTEMTIME::default();
    let mut ft = FILETIME::default();
    // SAFETY: plain value structs, all valid for the calls.
    unsafe {
        if TzSpecificLocalTimeToSystemTime(None, &local, &mut utc).is_err() || SystemTimeToFileTime(&utc, &mut ft).is_err() {
            return 0;
        }
    }
    ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64
}

/// 1601 to 1970 in 100 ns steps (FILETIME counts from 1601).
const UNIX_START: u64 = 116_444_736_000_000_000;

fn filetime_to_system(ft: u64) -> Option<SystemTime> {
    let since = ft.checked_sub(UNIX_START)?;
    UNIX_EPOCH.checked_add(Duration::from_nanos(since.checked_mul(100)?))
}

/// A file's time as a zip stores it (local time, two-second steps); None before 1980 or after 2107.
fn dos_time(t: SystemTime) -> Option<zip::DateTime> {
    let ft = u64::try_from(t.duration_since(UNIX_EPOCH).ok()?.as_nanos() / 100).ok()?.checked_add(UNIX_START)?;
    let ft = FILETIME { dwLowDateTime: ft as u32, dwHighDateTime: (ft >> 32) as u32 };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    // SAFETY: plain value structs, all valid for the calls.
    unsafe {
        FileTimeToSystemTime(&ft, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()?;
    }
    let small = |v: u16| u8::try_from(v).ok();
    zip::DateTime::from_date_and_time(local.wYear, small(local.wMonth)?, small(local.wDay)?, small(local.wHour)?, small(local.wMinute)?, small(local.wSecond)?).ok()
}

/// Gives a folder a time (folders open only with "backup semantics" on Windows).
fn set_folder_time(dir: &Path, t: SystemTime) {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    if let Ok(f) = std::fs::OpenOptions::new().access_mode(FILE_WRITE_ATTRIBUTES).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(dir) {
        let _ = f.set_modified(t);
    }
}

fn open_error(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::NotFound => "This archive isn't there any more.".to_string(),
        io::ErrorKind::PermissionDenied => "Glint isn't allowed to open this archive.".to_string(),
        _ => format!("Failed to open this archive ({e})."),
    }
}

fn read_error(path: &Path, e: &io::Error) -> String {
    // (Shown without the "\\?\" prefix `on_disk` may have added.)
    let path = path.display().to_string();
    let path = path.strip_prefix("\\\\?\\UNC\\").map(|p| format!("\\\\{p}")).or_else(|| path.strip_prefix("\\\\?\\").map(str::to_string)).unwrap_or(path);
    match e.kind() {
        io::ErrorKind::NotFound => format!("\u{201c}{path}\u{201d} isn't there any more."),
        io::ErrorKind::PermissionDenied => format!("Glint isn't allowed to read \u{201c}{path}\u{201d}."),
        _ => format!("Failed to read \u{201c}{path}\u{201d} ({e})."),
    }
}

fn write_error(path: &Path, e: &io::Error) -> String {
    let path = path.display();
    match e.kind() {
        io::ErrorKind::PermissionDenied => format!("Glint isn't allowed to write \u{201c}{path}\u{201d}."),
        io::ErrorKind::StorageFull => format!("There's no room left to write \u{201c}{path}\u{201d}."),
        _ => format!("Failed to write \u{201c}{path}\u{201d} ({e})."),
    }
}

/// Reading a file's data failed partway: the archive is damaged (or, for a 7z, locked).
fn unpack_error(name: &str, e: &io::Error) -> String {
    if let Some(inner) = e.get_ref().and_then(|i| i.downcast_ref::<sevenz_rust2::Error>()) {
        return sevenz_error(inner);
    }
    format!("Failed to unpack \u{201c}{name}\u{201d}: it's damaged in this archive.")
}

fn read_error_7z(e: &io::Error) -> String {
    match e.get_ref().and_then(|i| i.downcast_ref::<sevenz_rust2::Error>()) {
        Some(inner) => sevenz_error(inner),
        None => DAMAGED_7Z.to_string(),
    }
}

fn sevenz_error(e: &sevenz_rust2::Error) -> String {
    use sevenz_rust2::Error as E;
    match e {
        E::PasswordRequired | E::MaybeBadPassword(_) => "This 7z file has a password.".to_string(),
        E::UnsupportedCompressionMethod(_) | E::ExternalUnsupported | E::Unsupported(_) => "This 7z file uses a kind of packing Glint can't read yet.".to_string(),
        E::BadSignature(_) => "This isn't really a 7z file, or it's damaged.".to_string(),
        E::FileOpen(io, _) => open_error(io),
        E::MaxMemLimited { .. } => "This 7z file needs more memory to unpack than Glint can give it.".to_string(),
        _ => DAMAGED_7Z.to_string(),
    }
}

#[cfg(test)]
mod tests;
