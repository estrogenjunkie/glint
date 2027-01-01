//! A fast way to copy many files between folders on this PC's own solid-state drives.
//! Windows' copy engine does one file after another, with a good deal of work around each; for
//! thousands of small files that work takes far longer than the copying. Here several threads copy
//! files at the same time, each with Windows' own CopyFileEx, which takes a file's contents, its
//! dates, its attributes and its extra streams (the "came from the internet" mark) along. Big files
//! among them go along: a few threads start with those, so none is left for the end on its own.
//!
//! A move to another drive goes the same way: a copy first, then each file is taken away where it
//! was once its copy is checked ([`move_over`]). A move on the same drive only gives each item its new name
//! ([`move_within`]).
//!
//! That is for fixed drives with NTFS, exFAT or ReFS (a move: NTFS only). What a drive can't hold
//! (extra streams, on exFAT) isn't dropped without a word: such files are left for Windows' engine.
//!
//! Only where nothing can go another way than with Windows' engine: every item is new in the
//! folder it goes to (so there is nothing to ask), there are enough files to be worth it, and
//! nothing among them is special (links, files that are only online, encrypted files). It never
//! writes over anything. What can't be copied (a file another program holds, a folder that can't be
//! read) is left for Windows' engine, which does just those, with its own questions and messages
//! ([`Copied::left`]). When it's the drive that can't go on (it's full, or gone), all that was made is
//! taken away again and Windows' engine does the whole copy.

use std::cell::Cell;
use std::collections::HashSet;
use std::os::windows::fs::{FileTimesExt, MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CopyFileExW, CreateDirectoryExW, CreateFileW, DeleteFileW, FindClose, FindFirstStreamW, FindNextStreamW, FileDispositionInfoEx,
    FindStreamInfoStandard, GetDiskFreeSpaceExW, MoveFileExW, RemoveDirectoryW, SetFileAttributesW, SetFileInformationByHandle, COPYPROGRESSROUTINE_PROGRESS,
    COPY_FILE_FAIL_IF_EXISTS, DELETE, FILE_ATTRIBUTE_NORMAL, FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO_EX, FILE_DISPOSITION_INFO_EX_FLAGS, FILE_FLAGS_AND_ATTRIBUTES,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FILE_WRITE_ATTRIBUTES, LPPROGRESS_ROUTINE_CALLBACK_REASON, OPEN_EXISTING, PROGRESS_CANCEL, PROGRESS_CONTINUE, MOVE_FILE_FLAGS, WIN32_FIND_STREAM_DATA,
};
use windows::Win32::System::IO::DeviceIoControl;

use crate::fileops::{attributes, distinct_parents, exists, is_same_or_inside, same_path, volume_of, win32_code};
use crate::folder::{file_name, join, parent, wide_path};
use crate::{fileops::copyqueue, fileops::fastbin, log, preview::peek};

/// Fewer small files than this: Windows' engine, which is quick enough then.
const FEW: usize = 200;
/// Up to this size the work around a file takes longer than copying what's in it.
const SMALL: u64 = 2 * 1024 * 1024;
/// Up to this size a file still counts, as MEDIUM_COUNTS small ones (so 20 of them are enough): a
/// solid-state drive takes several at once faster than one by one. Bigger ones go along, but
/// are no reason to copy this way.
const MEDIUM: u64 = 256 * 1024 * 1024;
const MEDIUM_COUNTS: usize = 10;
/// At most this many files at once.
const THREADS: usize = 16;
/// This many of the threads start with the big files, the others with the small ones.
const BIG_AT_ONCE: usize = 4;
/// Taking a moved file away is about as much work as copying this many bytes (for the progress).
const TAKING: u64 = 16 * 1024;
/// Fewer items than this to move on the same drive: Windows' engine, which is quick enough then.
const FEW_NAMES: usize = 20;
const DIRECTORY: u32 = 0x10;
const SYSTEM: u32 = 4;
/// Attributes of items that Windows' engine treats in a way of its own: encrypted, links and other
/// reparse points, offline.
const SPECIAL: u32 = 0x4000 | 0x400 | peek::NOT_HERE;

/// How a fast copy ended. (The drive couldn't go on: None from [`copy`], and nothing is left of it.)
#[derive(Default)]
pub struct Copied {
    /// The full path of each item it made in the folder it copied to (not of those inside them).
    pub made: Vec<String>,
    pub cancelled: bool,
    /// What it couldn't copy, for Windows' engine: each item, and the folder it goes in.
    pub left: Vec<(String, String)>,
    /// The folders of a move, for [`finish_move`].
    folders: Vec<Item>,
}

/// One file or folder to make.
struct Item {
    from: String,
    to: String,
    size: u64,
    /// Its place among the files of its own folder.
    turn: usize,
    /// For a move, when it was made and last changed: a moved item keeps both. (CopyFileEx sees
    /// to a file's last change itself.)
    times: Option<(SystemTime, SystemTime)>,
}

fn times(about: &std::fs::Metadata, way: Way) -> Option<(SystemTime, SystemTime)> {
    if way == Way::Move { about.created().ok().zip(about.modified().ok()) } else { None }
}

/// Everything there is to copy: folders with the outer ones first, and files.
#[derive(Default)]
struct Plan {
    folders: Vec<Item>,
    /// The big files, biggest first, then the small ones.
    files: Vec<Item>,
    /// How many of `files` are big (over SMALL).
    big: usize,
    bytes: u64,
    /// Folders that can't be read, as in [`Copied::left`].
    left: Vec<(String, String)>,
    way: Way,
}

/// What is done.
#[derive(Clone, Copy, Default, PartialEq)]
enum Way {
    #[default]
    Copy,
    /// A copy to a drive that can't hold extra streams (exFAT): a file that has some is left for
    /// Windows' engine, which knows which matter, and asks.
    CopyPlain,
    /// A move to another drive.
    Move,
}

impl Plan {
    /// Whether there are enough files that several at once are quicker. It's how many small ones
    /// there are that counts: one huge file among them changes nothing about the rest.
    fn worth_it(&self) -> bool {
        let medium = self.files[..self.big].iter().filter(|f| f.size <= MEDIUM).count();
        self.files.len() - self.big + medium * MEDIUM_COUNTS >= FEW
    }

    /// Tells the copy queue how far it is: `copied` bytes, and `taken` files looked at after that,
    /// for a move.
    fn report(&self, copied: u64, taken: usize) {
        let files = self.files.len() as u64;
        let (mut done, mut all) = (copied, self.bytes.saturating_add(files)); // (an empty file is a byte)
        if self.way == Way::Move {
            done = done.saturating_add(taken as u64 * TAKING);
            all = all.saturating_add(files * TAKING);
        }
        copyqueue::progress(1_000_000, (done as f64 / all.max(1) as f64 * 1_000_000.0) as u32);
    }
}

/// Copies `sources` into the folder `dest`, if this way is right for them. None: Windows' engine
/// should do it; nothing has changed.
pub fn copy(sources: &[String], dest: &str) -> Option<Copied> {
    let way = if drives_fit(sources, dest, &["NTFS", "exFAT", "ReFS"])? { Way::Copy } else { Way::CopyPlain };
    if sources.iter().any(|s| is_same_or_inside(dest, s)) {
        return None;
    }
    let plan = plan(sources, dest, way)?;
    if !plan.worth_it() || !fits_in(dest, &plan) {
        return None;
    }
    run(sources, dest, &plan, threads())
}

/// Whether there is room for all of `plan` on the drive of `dest`, and some to spare.
fn fits_in(dest: &str, plan: &Plan) -> bool {
    room(dest).is_some_and(|free| free >= plan.bytes.saturating_add(plan.bytes / 8).saturating_add(64 * 1024 * 1024))
}

/// Moves `sources` into the folder `dest` on another drive, if this way is right for them (NTFS
/// drives only: only there does everything about an item come along). None: Windows' engine should
/// do it; nothing has changed.
///
/// Everything is copied first, as [`copy`] does. Then each file is taken away where it was, once
/// its copy is checked ([`take_away`]); folders go last and only when they're empty
/// ([`finish_move`]). So at every moment each file is whole in at least one of the two places.
pub fn move_over(sources: &[String], dest: &str) -> Option<Copied> {
    let to = fastbin::drive_letter(&join(dest, "x"))?;
    if sources.iter().any(|s| fastbin::drive_letter(s).is_none_or(|from| from == to)) {
        return None;
    }
    let own = fastbin::own_folders();
    // (A path that leads somewhere else than it says, through a link, could end in what's moved.)
    let real = std::fs::canonicalize(crate::fileops::std_path(dest)).ok()?;
    if !same_path(real.to_str()?.trim_start_matches("\\\\?\\"), dest) || sources.iter().any(|s| is_same_or_inside(dest, s) || fastbin::is_own_folder(s, &own)) {
        return None;
    }
    drives_fit(sources, dest, &["NTFS"])?;
    let plan = plan(sources, dest, Way::Move)?;
    if !plan.worth_it() || !fits_in(dest, &plan) {
        return None;
    }
    run_move(sources, dest, plan, threads())
}

/// Moves `sources` into the folder `dest` on the same drive: each is only a new name on the disk, and
/// Windows' engine takes far longer over that than the drive does. None: that engine should do it;
/// nothing has changed.
pub fn move_within(sources: &[String], dest: &str) -> Option<Copied> {
    let mut names = HashSet::new();
    // (Two of the same name, from two folders: Windows asks what to do.)
    if sources.iter().any(|s| is_same_or_inside(dest, s) || !names.insert(file_name(s).to_lowercase())) {
        return None;
    }
    let pairs: Vec<(String, String)> = sources.iter().map(|s| (s.clone(), join(dest, file_name(s)))).collect();
    let left = rename_all(&pairs)?;
    let stayed: HashSet<&str> = left.iter().map(|(from, _)| from.as_str()).collect();
    let made = pairs.iter().filter(|(from, _)| !stayed.contains(from.as_str())).map(|(_, to)| to.clone()).collect();
    Some(Copied { made, left: left.iter().map(|(from, _)| (from.clone(), dest.to_string())).collect(), ..Default::default() })
}

/// Moves each item to the path beside it by giving it a new name on the disk, when there are many, all
/// on one fixed drive with NTFS, and nothing among them that Windows' engine treats in a way of its
/// own. Never writes over anything. Returns those that couldn't go (one is in use, say): they are
/// where they were.
pub fn rename_all(pairs: &[(String, String)]) -> Option<Vec<(String, String)>> {
    let first = &pairs.first()?.0;
    if pairs.len() < FEW_NAMES || fastbin::fixed_drive_of(first).is_none_or(|d| d.system != "NTFS") {
        return None;
    }
    let mut folders = distinct_parents(pairs.iter().flat_map(|(a, b)| [a, b]));
    let volume = volume_of(folders.first()?);
    // (OneDrive has questions of its own about what leaves its folder.)
    let cloud: Vec<String> = ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"].iter().filter_map(|v| std::env::var(v).ok()).filter(|d| !d.is_empty()).collect();
    folders.dedup();
    if volume.len() != 2 || folders.iter().any(|d| volume_of(d) != volume || cloud.iter().any(|c| is_same_or_inside(d, c))) {
        return None;
    }
    let own = fastbin::own_folders();
    for (from, to) in pairs {
        let attrs = attributes(from)?;
        if attrs & (SPECIAL | SYSTEM) != 0 || !plain_name(file_name(from)) || !plain_name(file_name(to)) || (attrs & DIRECTORY != 0 && fastbin::is_own_folder(from, &own)) {
            return None;
        }
    }
    let renamed = |(from, to): &&(String, String)| {
        let (from, to) = (wide_path(from), wide_path(to));
        // SAFETY: NUL-terminated paths that outlive the call. Without flags it neither replaces
        // anything nor copies to another drive.
        unsafe { MoveFileExW(PCWSTR(from.as_ptr()), PCWSTR(to.as_ptr()), MOVE_FILE_FLAGS(0)) }.is_ok()
    };
    Some(pairs.iter().filter(|p| !renamed(p)).cloned().collect())
}

/// [`copy`] or [`move_over`] on whatever drive the tests run on, however few files there are.
#[cfg(test)]
pub fn anywhere(sources: &[String], dest: &str, moving: bool) -> Option<Copied> {
    if moving {
        run_move(sources, dest, plan(sources, dest, Way::Move)?, threads())
    } else {
        run(sources, dest, &plan(sources, dest, Way::Copy)?, threads())
    }
}

/// Whether `sources` and `dest` are all on solid-state drives of this PC, with one of these file
/// systems; if so, whether the one of `dest` can hold extra streams. Each drive is asked once,
/// however many items there are.
fn drives_fit(sources: &[String], dest: &str, systems: &[&str]) -> Option<bool> {
    let mut asked: Vec<(char, Option<bool>)> = Vec::new();
    let mut fits = |path: &str| {
        let letter = fastbin::drive_letter(path)?;
        if let Some(&(_, streams)) = asked.iter().find(|(l, _)| *l == letter) {
            return streams;
        }
        let drive = fastbin::fixed_drive_of(path).filter(|d| systems.contains(&d.system.as_str()) && solid_state(&d.root));
        let streams = drive.map(|d| d.streams);
        asked.push((letter, streams));
        streams
    };
    // (Another disk can be mounted in a folder of a drive: what the letter says isn't true there.)
    let on_its_letter = |dir: &str| volume_of(dir).len() == 2;
    let streams = fits(&join(dest, "x"))?;
    (sources.iter().all(|s| fits(s).is_some()) && on_its_letter(dest) && distinct_parents(sources).iter().all(|d| on_its_letter(d))).then_some(streams)
}

/// How many files at once on this PC.
pub fn threads() -> usize {
    std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(2, THREADS)
}

/// Goes through `sources`. None when something among them isn't plain, or is already in `dest`.
fn plan(sources: &[String], dest: &str, way: Way) -> Option<Plan> {
    let mut plan = Plan { way, ..Default::default() };
    let mut folders = Vec::new();
    let mut names = HashSet::new();
    for s in sources {
        let to = join(dest, file_name(s));
        // (Two of the same name, from two folders: Windows asks what to do.)
        if !names.insert(file_name(s).to_lowercase()) {
            return None;
        }
        let attrs = attributes(s)?;
        if exists(&to) || attrs & SPECIAL != 0 || !plain_name(file_name(s)) {
            return None;
        }
        let about = std::fs::metadata(crate::fileops::std_path(s)).ok()?;
        if attrs & DIRECTORY != 0 {
            folders.push((s.clone(), to));
        } else {
            plan.files.push(Item { from: s.clone(), to, size: about.len(), turn: plan.files.len(), times: times(&about, way) });
        }
    }
    while let Some((from, to)) = folders.pop() {
        // (Asked of the folder itself: what the list of the one above says of it can be old.)
        let when = if way == Way::Move { std::fs::metadata(crate::fileops::std_path(&from)).ok().and_then(|about| times(&about, way)) } else { None };
        let (first, first_folder) = (plan.files.len(), folders.len());
        let mut whole = false;
        // (A folder that can't be opened, or stops half-way, is never taken for an empty one:
        // Windows' engine does that one.)
        for item in std::fs::read_dir(crate::fileops::std_path(&from)).into_iter().flat_map(|d| d.map(Some).chain([None])) {
            let item = match item {
                Some(Ok(item)) => item,
                Some(Err(_)) => break,
                None => {
                    whole = true;
                    break;
                }
            };
            let about = item.metadata().ok()?; // (as listed: the file isn't opened)
            // (A name that isn't proper text can't be written down as a path here.)
            let name = item.file_name().into_string().ok()?;
            if about.file_attributes() & SPECIAL != 0 || !plain_name(&name) || !copyqueue::between_items() {
                return None;
            }
            let (from, to) = (join(&from, &name), join(&to, &name));
            if about.file_attributes() & DIRECTORY != 0 {
                folders.push((from, to));
            } else {
                plan.files.push(Item { from, to, size: about.len(), turn: plan.files.len() - first, times: times(&about, way) });
            }
        }
        if whole && way == Way::CopyPlain && has_streams(&from) {
            return None;
        }
        if !whole {
            plan.files.truncate(first);
            folders.truncate(first_folder);
            plan.left.push((from, parent(&to)?));
            continue;
        }
        plan.folders.push(Item { from, to, size: 0, turn: 0, times: when });
    }
    plan.bytes = plan.files.iter().fold(0, |sum, f| sum.saturating_add(f.size));
    // Small files, one from each folder in turn: threads that make files in the same folder wait
    // for each other, as Windows lets only one at a time change a folder. Big ones by size.
    plan.files.sort_by_key(|f| if f.size > SMALL { (0, u64::MAX - f.size) } else { (1, f.turn as u64) });
    plan.big = plan.files.partition_point(|f| f.size > SMALL);
    Some(plan)
}

/// Names Windows itself can't open the usual way go through its engine, which says so.
fn plain_name(name: &str) -> bool {
    !name.ends_with('.') && !name.ends_with(' ')
}

/// What [`copy_all`] did.
struct Ran<'a> {
    /// How many of the plan's folders it made (the first ones).
    folders: usize,
    made: Vec<&'a Item>,
    /// As [`Copied::left`].
    left: Vec<(String, String)>,
    cancelled: bool,
}

impl Ran<'_> {
    /// What it made in `dest` itself: only that, not something of the same name that came meanwhile.
    fn tops(&self, sources: &[String], dest: &str, plan: &Plan) -> Vec<String> {
        let new: HashSet<&str> = plan.folders[..self.folders].iter().chain(self.made.iter().copied()).map(|f| f.to.as_str()).collect();
        sources.iter().map(|s| join(dest, file_name(s))).filter(|p| new.contains(p.as_str())).collect()
    }
}

fn run(sources: &[String], dest: &str, plan: &Plan, threads: usize) -> Option<Copied> {
    let ran = copy_all(plan, threads)?;
    Some(Copied { made: ran.tops(sources, dest, plan), cancelled: ran.cancelled, left: ran.left, folders: Vec::new() })
}

/// Makes the plan's folders and copies its files. None: the drive couldn't go on, and all that was
/// made is gone again.
fn copy_all(plan: &Plan, threads: usize) -> Option<Ran<'_>> {
    let started = std::time::Instant::now();
    // Only what this copy made itself is ever taken away again: each folder and file is noted once
    // Windows has said that it is new.
    let mut folders_made = 0;
    let mut failed = false;
    for f in &plan.folders {
        if !copyqueue::between_items() {
            break;
        }
        if !make_folder(f) {
            failed = true;
            break;
        }
        folders_made += 1;
    }
    let whole = folders_made == plan.folders.len();
    let made: Vec<AtomicBool> = plan.files.iter().map(|_| AtomicBool::new(false)).collect();
    let (next_big, next_small) = (AtomicUsize::new(0), AtomicUsize::new(plan.big));
    let next = |big_first: bool| {
        let big = || Some(next_big.fetch_add(1, Ordering::SeqCst)).filter(|&i| i < plan.big);
        let small = || Some(next_small.fetch_add(1, Ordering::SeqCst)).filter(|&i| i < plan.files.len());
        if big_first { big().or_else(small) } else { small().or_else(big) }
    };
    let (bytes, stop) = (AtomicU64::new(0), AtomicBool::new(false));
    let left = Mutex::new(plan.left.clone());
    let share = copyqueue::share();
    let work = |big_first: bool| {
        share.enter();
        while !stop.load(Ordering::SeqCst) && copyqueue::between_items() {
            let Some(i) = next(big_first) else { break };
            let f = &plan.files[i];
            let copied = if plan.way == Way::CopyPlain && has_streams(&f.from) { Err(0) } else { copy_file(f, &bytes, &stop) };
            match copied {
                Ok(()) => {
                    if let Some((created, _)) = f.times {
                        set_times(&f.to, std::fs::FileTimes::new().set_created(created));
                    }
                    made[i].store(true, Ordering::SeqCst);
                }
                // (Stopped in the middle, by Cancel or a problem in another thread.)
                Err(_) if stop.load(Ordering::SeqCst) || !copyqueue::between_items() => break,
                Err(code) if drive_trouble(code) => stop.store(true, Ordering::SeqCst),
                Err(_) => left.lock().unwrap_or_else(|e| e.into_inner()).push((f.from.clone(), parent(&f.to).unwrap_or_default())),
            }
        }
    };
    let work = &work;
    if whole {
        std::thread::scope(|s| {
            let helpers: Vec<_> = (0..threads).filter_map(|n| std::thread::Builder::new().spawn_scoped(s, move || work(n < BIG_AT_ONCE)).ok()).collect();
            if helpers.is_empty() {
                work(true);
            }
            while helpers.iter().any(|h| !h.is_finished()) {
                std::thread::sleep(Duration::from_millis(15));
                plan.report(bytes.load(Ordering::SeqCst), 0);
            }
        });
    }
    let made: Vec<&Item> = plan.files.iter().zip(&made).filter(|(_, m)| m.load(Ordering::SeqCst)).map(|(f, _)| f).collect();
    if failed || stop.load(Ordering::SeqCst) {
        take_back(&plan.folders[..folders_made], &made);
        log::line("fast copy: something was in the way, Windows' copy engine does it");
        return None;
    }
    let mut left = left.into_inner().unwrap_or_else(|e| e.into_inner());
    // (Only reads as cancelled when something is missing: a Cancel at the very end stopped nothing.)
    let cancelled = !whole || made.len() + left.len() < plan.files.len() + plan.left.len();
    if cancelled {
        left.clear();
    }
    log::line(&format!("fast copy: {} files in {:.0} ms, {} left for Windows", made.len(), started.elapsed().as_secs_f64() * 1000.0, left.len()));
    Some(Ran { folders: folders_made, made, left, cancelled })
}

/// [`copy_all`], then [`take_all_away`]. Cancelled while it copied: the copies go again, and all is as
/// it was.
fn run_move(sources: &[String], dest: &str, plan: Plan, threads: usize) -> Option<Copied> {
    let ran = copy_all(&plan, threads)?;
    if ran.cancelled {
        take_back(&plan.folders[..ran.folders], &ran.made);
        return Some(Copied { cancelled: true, ..Default::default() });
    }
    let made = ran.tops(sources, dest, &plan);
    let (left, cancelled) = take_all_away(&plan, ran, threads);
    // (A cancelled move leaves the old folders, also the ones that are empty now.)
    Some(Copied { made, cancelled, left, folders: plan.folders })
}

/// Takes the files that were copied away where they were. What is left for Windows' engine then, and
/// whether it was cancelled: all of it is in the new place then, and what wasn't taken away yet is
/// still in the old one too.
fn take_all_away(plan: &Plan, ran: Ran, threads: usize) -> (Vec<(String, String)>, bool) {
    let bytes: u64 = ran.made.iter().map(|f| f.size.max(1)).sum();
    let left = Mutex::new(ran.left);
    let looked_at = AtomicUsize::new(0);
    several(
        ran.made.len(),
        threads,
        &|i| {
            if !copyqueue::between_items() {
                return false;
            }
            let f = ran.made[i];
            if !take_away(f) {
                left.lock().unwrap_or_else(|e| e.into_inner()).push((f.from.clone(), parent(&f.to).unwrap_or_default()));
            }
            looked_at.fetch_add(1, Ordering::SeqCst);
            true
        },
        &|| plan.report(bytes, looked_at.load(Ordering::SeqCst)),
    );
    let mut left = left.into_inner().unwrap_or_else(|e| e.into_inner());
    let cancelled = looked_at.into_inner() < ran.made.len();
    if cancelled {
        left.clear();
    }
    log::line(&format!("fast move: {} files, {} left for Windows, cancelled {cancelled}", ran.made.len(), left.len()));
    (left, cancelled)
}

/// Runs `each` for every number below `n`, on several threads, until one says false. `tick` runs on
/// this thread now and then meanwhile.
pub fn several(n: usize, threads: usize, each: &(dyn Fn(usize) -> bool + Sync), tick: &dyn Fn()) {
    let (next, stop) = (AtomicUsize::new(0), AtomicBool::new(false));
    let work = || {
        while !stop.load(Ordering::SeqCst) {
            let i = next.fetch_add(1, Ordering::SeqCst);
            if i >= n {
                break;
            }
            if !each(i) {
                stop.store(true, Ordering::SeqCst);
            }
        }
    };
    let share = copyqueue::share();
    std::thread::scope(|s| {
        let help = || {
            share.enter();
            work();
        };
        // (Hardly anything to do, or one at a time: still on another thread, so `tick` runs.)
        let helpers: Vec<_> = (0..threads.min(n)).filter_map(|_| std::thread::Builder::new().spawn_scoped(s, help).ok()).collect();
        if helpers.is_empty() {
            work();
        }
        while helpers.iter().any(|h| !h.is_finished()) {
            std::thread::sleep(Duration::from_millis(if n < 200 { 1 } else { 15 }));
            tick();
        }
    });
}

/// Takes a moved file away where it was, if its copy is there and is the same: as long, and last
/// changed at the same moment. False: it's still there, and Windows' engine should move it.
fn take_away(f: &Item) -> bool {
    let mut why = remove_checked(f);
    for wait in [20, 80] {
        // (Often it's a virus scanner or the search index that looks at it for a moment.)
        if why != Err(Some(32)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(wait));
        why = remove_checked(f);
    }
    match why {
        Ok(()) => true,
        // Changed since it was copied (or its copy was): both stay, and Windows asks which one to
        // keep.
        Err(None) => false,
        // It can't be taken away (in use, or not yours to delete). It didn't move, so the copy goes
        // again - as long as it's still the same as what stays - and Windows' engine says why.
        Err(Some(code)) => {
            log::line(&format!("fast move: {} stays for Windows ({code})", f.from));
            if look_at(&f.from).zip(look_at(&f.to)).is_some_and(|(a, b)| a == b) {
                remove_file(&f.to);
            }
            false
        }
    }
}

/// Opens a file or folder itself (a link, not what it leads to), without reading it. `share`: what
/// others may do with it meanwhile.
pub fn open_itself(path: &str, access: u32, share: u32) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .access_mode(access)
        .share_mode(share)
        .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
        .open(crate::fileops::std_path(path))
}

pub const SHARE_ALL: u32 = FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0;

/// How long a plain file is and when it was last changed. None: it isn't one, or can't be looked at.
fn look_at(path: &str) -> Option<(u64, u64)> {
    size_and_change(&open_itself(path, FILE_READ_ATTRIBUTES.0, SHARE_ALL).ok()?)
}

fn size_and_change(file: &std::fs::File) -> Option<(u64, u64)> {
    let about = file.metadata().ok()?;
    (about.file_attributes() & (DIRECTORY | 0x400) == 0).then(|| (about.file_size(), about.last_write_time()))
}

/// Deletes `f.from` if `f.to` is the same. The file is opened first so that nothing can be writing to
/// it (or start to), then looked at, then deleted through that very handle: what goes is what was
/// checked. Err(None): it isn't the same; else Windows' error number.
fn remove_checked(f: &Item) -> Result<(), Option<u32>> {
    let code = |e: std::io::Error| Some(e.raw_os_error().unwrap_or(0) as u32);
    let file = match open_itself(&f.from, DELETE.0 | FILE_READ_ATTRIBUTES.0, FILE_SHARE_READ.0 | FILE_SHARE_DELETE.0) {
        Ok(file) => file,
        // (Something else took it away meanwhile. The copy is there.)
        Err(e) if matches!(e.raw_os_error(), Some(2 | 3)) => return if look_at(&f.to).is_some() { Ok(()) } else { Err(None) },
        Err(e) => return Err(code(e)),
    };
    let same = size_and_change(&file).zip(look_at(&f.to)).is_some_and(|(a, b)| a == b);
    if !same {
        return Err(None);
    }
    dispose(&file).map_err(Some)
}

/// Deletes the open file `file` (opened with the right to), also a read-only one, as Windows'
/// engine does when it was told to. Else Windows' error number.
pub fn dispose(file: &std::fs::File) -> Result<(), u32> {
    let how = FILE_DISPOSITION_FLAG_DELETE.0 | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0 | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE.0;
    let how = FILE_DISPOSITION_INFO_EX { Flags: FILE_DISPOSITION_INFO_EX_FLAGS(how) };
    // SAFETY: the open file's handle, and the structure this class of information takes, with its
    // size.
    unsafe { SetFileInformationByHandle(HANDLE(file.as_raw_handle()), FileDispositionInfoEx, (&raw const how).cast(), size_of_val(&how) as u32) }.map_err(|e| win32_code(e.code()).unwrap_or(0))
}

fn set_times(path: &str, times: std::fs::FileTimes) {
    if let Ok(item) = open_itself(path, FILE_WRITE_ATTRIBUTES.0, SHARE_ALL) {
        let _ = item.set_times(times);
    }
}

/// The end of a move, once Windows' engine has done what was left for it too: the new folders get the
/// dates of the old ones, and the old ones go if nothing is in them any more.
pub fn finish_move(moved: &Copied) {
    for f in moved.folders.iter().rev() {
        if let Some((created, changed)) = f.times {
            set_times(&f.to, std::fs::FileTimes::new().set_created(created).set_modified(changed));
        }
        if !moved.cancelled {
            remove_empty(&f.from);
        }
    }
}

/// Removes the folder `path` if there's nothing in it. A link to a folder stays.
pub fn remove_empty(path: &str) -> bool {
    let Some(attrs) = attributes(path).filter(|a| a & (DIRECTORY | 0x400) == DIRECTORY) else { return false };
    let w = wide_path(path);
    // SAFETY: a NUL-terminated path that outlives the calls. (Windows itself refuses a folder with
    // something in it.)
    unsafe {
        if RemoveDirectoryW(PCWSTR(w.as_ptr())).is_ok() {
            return true;
        }
        // A read-only folder can't be removed (folders with an icon of their own are); one that
        // stays keeps its attributes.
        let empty = || std::fs::read_dir(crate::fileops::std_path(path)).is_ok_and(|mut d| d.next().is_none());
        if attrs & 1 == 0 || !empty() || SetFileAttributesW(PCWSTR(w.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(attrs & !1)).is_err() {
            return false;
        }
        let removed = RemoveDirectoryW(PCWSTR(w.as_ptr())).is_ok();
        if !removed {
            let _ = SetFileAttributesW(PCWSTR(w.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(attrs));
        }
        removed
    }
}

/// Removes the copies `files` and then the folders made for them. (Inner folders first. One that
/// something else has put a file in meanwhile isn't empty, so Windows leaves it.)
fn take_back(folders: &[Item], files: &[&Item]) {
    for f in files {
        // (Never the only one there is.)
        if exists(&f.from) {
            remove_file(&f.to);
        }
    }
    for f in folders.iter().rev() {
        remove_folder(&f.to);
    }
}

/// Whether Windows' error `code` is about the whole drive (full, write-protected, gone), not one file.
fn drive_trouble(code: u32) -> bool {
    // ERROR_WRITE_PROTECT, NOT_READY, HANDLE_DISK_FULL, DEV_NOT_EXIST, DISK_FULL, NO_SUCH_DEVICE,
    // MEDIA_CHANGED, DEVICE_NOT_CONNECTED, DISK_QUOTA_EXCEEDED
    matches!(code, 19 | 21 | 39 | 55 | 112 | 433 | 1110 | 1167 | 1295)
}

/// Whether a file or folder has more than its contents: extra streams, which not every drive can
/// hold. True when Windows can't say.
fn has_streams(path: &str) -> bool {
    let w = wide_path(path);
    let mut data = WIN32_FIND_STREAM_DATA::default();
    // SAFETY: a NUL-terminated path and a valid structure, which outlive the calls; the handle is
    // closed.
    unsafe {
        let found = match FindFirstStreamW(PCWSTR(w.as_ptr()), FindStreamInfoStandard, (&raw mut data).cast(), None) {
            Ok(found) => found,
            // ERROR_HANDLE_EOF: none at all (a folder). ERROR_INVALID_PARAMETER: its own drive
            // has no streams either.
            Err(e) => return !matches!(win32_code(e.code()), Some(38 | 87)),
        };
        let more = loop {
            let len = data.cStreamName.iter().position(|&c| c == 0).unwrap_or(data.cStreamName.len());
            if String::from_utf16_lossy(&data.cStreamName[..len]) != "::$DATA" {
                break true;
            }
            if let Err(e) = FindNextStreamW(found, (&raw mut data).cast()) {
                break win32_code(e.code()) != Some(38);
            }
        };
        let _ = FindClose(found);
        more
    }
}

/// A new folder with the attributes of the one it is a copy of. False if it can't be made, or is
/// there already.
fn make_folder(f: &Item) -> bool {
    let (from, to) = (wide_path(&f.from), wide_path(&f.to));
    // SAFETY: NUL-terminated paths that outlive the call.
    unsafe { CreateDirectoryExW(PCWSTR(from.as_ptr()), PCWSTR(to.as_ptr()), None) }.is_ok()
}

/// Follows one big file while it's copied ([`on_part`]).
struct Watch<'a> {
    /// What all threads together have copied.
    bytes: &'a AtomicU64,
    stop: &'a AtomicBool,
    size: u64,
    /// How much of this file is in `bytes`.
    counted: Cell<u64>,
}

/// CopyFileEx calls this after each part of a big file, on the thread that copies it: it counts the
/// part, holds the file there while the copy is paused, and stops it when it's cancelled (or
/// something went wrong in another thread).
unsafe extern "system" fn on_part(_: i64, so_far: i64, _: i64, _: i64, _: u32, _: LPPROGRESS_ROUTINE_CALLBACK_REASON, _: HANDLE, _: HANDLE, watch: *const std::ffi::c_void) -> COPYPROGRESSROUTINE_PROGRESS {
    // SAFETY: the Watch that `copy_file` handed over, which outlives the copy; only this thread
    // uses it.
    let watch = unsafe { &*watch.cast::<Watch>() };
    let now = (so_far.max(0) as u64).clamp(watch.counted.get(), watch.size.max(watch.counted.get()));
    watch.bytes.fetch_add(now - watch.counted.replace(now), Ordering::SeqCst);
    if copyqueue::between_items() && !watch.stop.load(Ordering::SeqCst) { PROGRESS_CONTINUE } else { PROGRESS_CANCEL }
}

/// Copies a file, and counts it in `bytes`. Windows' error number if it couldn't be copied; nothing
/// of it is left then (CopyFileEx takes a half-made copy away itself).
fn copy_file(f: &Item, bytes: &AtomicU64, stop: &AtomicBool) -> Result<(), u32> {
    let (from, to) = (wide_path(&f.from), wide_path(&f.to));
    let watch = Watch { bytes, stop, size: f.size, counted: Cell::new(0) };
    // (A small file is done before there is anything to follow.)
    let big = f.size > SMALL;
    // SAFETY: NUL-terminated paths and `watch` outlive the call.
    let copied = unsafe {
        CopyFileExW(PCWSTR(from.as_ptr()), PCWSTR(to.as_ptr()), if big { Some(on_part) } else { None }, big.then_some((&raw const watch).cast()), None, COPY_FILE_FAIL_IF_EXISTS)
    };
    if copied.is_ok() {
        bytes.fetch_add(f.size.max(1) - watch.counted.get(), Ordering::SeqCst);
    } else {
        bytes.fetch_sub(watch.counted.get(), Ordering::SeqCst);
    }
    copied.map_err(|e| win32_code(e.code()).unwrap_or(0))
}

fn remove_file(path: &str) {
    let w = wide_path(path);
    // SAFETY: a NUL-terminated path that outlives the calls.
    unsafe {
        // (A copy of a read-only file is read-only too.)
        let _ = SetFileAttributesW(PCWSTR(w.as_ptr()), FILE_ATTRIBUTE_NORMAL);
        let _ = DeleteFileW(PCWSTR(w.as_ptr()));
    }
}

fn remove_folder(path: &str) {
    let w = wide_path(path);
    // SAFETY: as in `remove_file`.
    unsafe {
        let _ = SetFileAttributesW(PCWSTR(w.as_ptr()), FILE_ATTRIBUTE_NORMAL);
        let _ = RemoveDirectoryW(PCWSTR(w.as_ptr()));
    }
}

/// Bytes free for this person on the drive of `dir`.
fn room(dir: &str) -> Option<u64> {
    let w = wide_path(dir);
    let mut free = 0u64;
    // SAFETY: a NUL-terminated path that outlives the call, and a valid out-pointer.
    unsafe { GetDiskFreeSpaceExW(PCWSTR(w.as_ptr()), Some(&mut free), None, None) }.ok()?;
    Some(free)
}

/// Whether Windows says that drive `root` ("C:\") has no arm to move. A spinning disk is slower with
/// several files at once, so "don't know" counts as spinning.
pub fn solid_state(root: &str) -> bool {
    /// IOCTL_STORAGE_QUERY_PROPERTY, asked for StorageDeviceSeekPenaltyProperty.
    const QUERY: u32 = 0x002D_1400;
    const SEEK_PENALTY: u32 = 7;
    let device: Vec<u16> = format!("\\\\.\\{}\0", root.trim_end_matches('\\')).encode_utf16().collect();
    // STORAGE_PROPERTY_QUERY: the property, the kind of question (0: its value), and padding.
    let query = [SEEK_PENALTY, 0, 0];
    // DEVICE_SEEK_PENALTY_DESCRIPTOR: version, size, and a byte that says whether there is one.
    let mut answer = [0u32; 3];
    let mut got = 0u32;
    // SAFETY: NUL-terminated name; no access rights are asked for (so no administrator is needed);
    // both buffers are passed with their size, and the handle is closed.
    unsafe {
        let Ok(handle) = CreateFileW(PCWSTR(device.as_ptr()), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) else { return false };
        let asked = DeviceIoControl(handle, QUERY, Some(query.as_ptr().cast()), 12, Some(answer.as_mut_ptr().cast()), 12, Some(&mut got), None);
        let _ = CloseHandle(handle);
        asked.is_ok() && got >= 9 && answer[2] & 0xFF == 0
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::PathBuf;

    pub(crate) struct Scratch(PathBuf);
    impl Scratch {
        pub(crate) fn new(name: &str) -> Scratch {
            let dir = std::env::temp_dir().join(format!("glint-fastcopy-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("to")).unwrap();
            Scratch(dir)
        }
        pub(crate) fn at(&self, name: &str) -> String {
            self.0.join(name).to_string_lossy().into_owned()
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A folder with `n` files, some in folders inside it, one empty folder and one empty file.
    pub(crate) fn filled(s: &Scratch, n: usize) -> String {
        let top = s.0.join("Bilder æøå");
        std::fs::create_dir_all(top.join("empty")).unwrap();
        std::fs::write(top.join("nothing.txt"), b"").unwrap();
        for i in 0..n {
            let dir = top.join(format!("{}", i % 7)).join("inner");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("file {i} \u{1f600}.txt")), format!("text {i}").repeat(i % 50)).unwrap();
        }
        top.to_string_lossy().into_owned()
    }

    /// Every file below `dir`: its path inside it, what it holds, and when it was changed.
    pub(crate) fn all(dir: &std::path::Path) -> Vec<(String, Vec<u8>, std::time::SystemTime)> {
        let (mut out, mut todo) = (Vec::new(), vec![dir.to_path_buf()]);
        while let Some(d) = todo.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                let name = p.strip_prefix(dir).unwrap().to_string_lossy().into_owned();
                if p.is_dir() {
                    out.push((format!("{name}\\"), Vec::new(), std::time::UNIX_EPOCH));
                    todo.push(p);
                } else {
                    out.push((name, std::fs::read(&p).unwrap(), e.metadata().unwrap().modified().unwrap()));
                }
            }
        }
        out.sort();
        out
    }

    #[test]
    fn everything_arrives_as_it_was() {
        let s = Scratch::new("all");
        let from = filled(&s, 500);
        let plan = plan(&[from.clone()], &s.at("to"), Way::Copy).expect("plain files");
        assert_eq!(plan.files.len(), 501);
        let out = run(&[from.clone()], &s.at("to"), &plan, threads()).expect("copied");
        assert!(!out.cancelled);
        assert_eq!(out.made, [join(&s.at("to"), "Bilder æøå")]);
        assert!(all(from.as_ref()) == all(out.made[0].as_ref()), "the same files, contents and dates");
    }

    pub(crate) fn read_only(path: &std::path::Path, on: bool) {
        let mut p = std::fs::metadata(path).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        p.set_readonly(on);
        std::fs::set_permissions(path, p).unwrap();
    }

    #[test]
    fn a_file_that_cant_be_copied_is_left_and_the_rest_arrives() {
        use std::os::windows::fs::OpenOptionsExt;
        let s = Scratch::new("locked");
        let from = filled(&s, 300);
        let nothing = s.0.join("Bilder æøå\\nothing.txt");
        read_only(&nothing, true);
        std::fs::write(s.0.join("to\\mine.txt"), "mine").unwrap();
        let plan = plan(&[from.clone()], &s.at("to"), Way::Copy).unwrap();
        let held_name = "3\\inner\\file 150 \u{1f600}.txt";
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(join(&from, held_name)).expect("held open");
        let out = run(&[from.clone()], &s.at("to"), &plan, threads()).expect("the rest is copied");
        drop(held);
        assert!(!out.cancelled);
        let to = s.at("to\\Bilder æøå");
        assert_eq!(out.made, [to.clone()]);
        assert_eq!(out.left, [(join(&from, held_name), join(&to, "3\\inner"))]);
        let before = all(from.as_ref());
        assert!(all(to.as_ref()) == before.iter().filter(|(name, ..)| name != held_name).cloned().collect::<Vec<_>>(), "everything else, as it was");
        assert!(std::fs::metadata(join(&to, "nothing.txt")).unwrap().permissions().readonly());
        assert_eq!(std::fs::read_to_string(s.0.join("to\\mine.txt")).unwrap(), "mine");
        read_only(&nothing, false);
        read_only(join(&to, "nothing.txt").as_ref(), false);
    }

    #[test]
    fn taking_back_removes_the_copies_and_nothing_else() {
        let s = Scratch::new("back");
        let from = filled(&s, 40);
        read_only(&s.0.join("Bilder æøå\\nothing.txt"), true);
        let to = s.at("to");
        let plan = plan(&[from.clone()], &to, Way::Copy).unwrap();
        run(&[from.clone()], &to, &plan, 4).expect("copied");
        let before = all(from.as_ref());
        // Put in one of the new folders by something else, and one copy whose first is gone.
        let theirs = s.at("to\\Bilder æøå\\2\\theirs.txt");
        std::fs::write(&theirs, "theirs").unwrap();
        let only = plan.files.iter().find(|f| f.from.contains("\\5\\")).unwrap();
        std::fs::remove_file(&only.from).unwrap();
        take_back(&plan.folders, &plan.files.iter().collect::<Vec<_>>());
        let left: Vec<String> = all(to.as_ref()).into_iter().map(|(name, ..)| name).filter(|n| !n.ends_with('\\')).collect();
        assert_eq!(left, ["Bilder æøå\\2\\theirs.txt".to_string(), only.to[to.len() + 1..].to_string()]);
        assert_eq!(before.len(), all(from.as_ref()).len() + 1, "what was to be copied is untouched");
        read_only(&s.0.join("Bilder æøå\\nothing.txt"), false);
    }

    #[test]
    fn a_file_with_a_mark_the_drive_cant_hold_is_left_for_windows() {
        let s = Scratch::new("streams");
        let from = filled(&s, 60);
        // (The drive the tests run on has streams: NTFS.)
        let marked = join(&from, "4\\inner\\file 4 \u{1f600}.txt");
        std::fs::write(format!("{marked}:Zone.Identifier"), "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
        assert!(has_streams(&marked) && !has_streams(&join(&from, "nothing.txt")) && !has_streams(&from));
        assert!(has_streams(&join(&from, "not there")), "can't say: Windows' engine");
        let to = s.at("to");
        let out = run(&[from.clone()], &to, &plan(&[from.clone()], &to, Way::CopyPlain).unwrap(), threads()).expect("copied");
        assert_eq!(out.left, [(marked, join(&to, "Bilder æøå\\4\\inner"))]);
        // A drive that can: it all goes, marks too.
        std::fs::remove_dir_all(&out.made[0]).unwrap();
        let out = run(&[from.clone()], &to, &plan(&[from.clone()], &to, Way::Copy).unwrap(), threads()).expect("copied");
        assert!(out.left.is_empty() && has_streams(&join(&to, "Bilder æøå\\4\\inner\\file 4 \u{1f600}.txt")));
        // A folder with one: Windows does it all.
        std::fs::write(format!("{from}\\2:note"), "x").unwrap();
        assert!(plan(&[from], &s.at("to2"), Way::CopyPlain).is_none());
    }

    #[test]
    fn only_trouble_with_the_drive_stops_everything() {
        for full_or_gone in [112, 39, 21, 1167] {
            assert!(drive_trouble(full_or_gone));
        }
        for one_file in [5, 32, 33, 80, 183, 2, 3, 23, 206, 0] {
            assert!(!drive_trouble(one_file));
        }
    }

    #[test]
    fn two_items_of_one_name_go_through_windows() {
        let s = Scratch::new("twins");
        for dir in ["a", "b"] {
            std::fs::create_dir(s.0.join(dir)).unwrap();
        }
        std::fs::write(s.0.join("a\\Same.txt"), "a").unwrap();
        std::fs::write(s.0.join("b\\same.TXT"), "b").unwrap();
        assert!(plan(&[s.at("a\\Same.txt"), s.at("b\\same.TXT")], &s.at("to"), Way::Copy).is_none());
    }

    /// When a file or folder was made and last changed.
    fn dates(path: &str) -> (SystemTime, SystemTime) {
        let about = std::fs::metadata(path).unwrap();
        (about.created().unwrap(), about.modified().unwrap())
    }

    fn some_day(days: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000 + days * 86_400)
    }

    fn put_dates(path: &str, made: u64, changed: u64) {
        let item = open_itself(path, FILE_WRITE_ATTRIBUTES.0, SHARE_ALL).unwrap();
        item.set_times(std::fs::FileTimes::new().set_created(some_day(made)).set_modified(some_day(changed))).unwrap();
    }

    #[test]
    fn a_move_takes_everything_along_and_leaves_nothing() {
        let s = Scratch::new("move");
        let from = filled(&s, 300);
        let loose = s.at("loose.txt");
        std::fs::write(&loose, "loose").unwrap();
        std::fs::write(format!("{loose}:Zone.Identifier"), "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
        read_only(loose.as_ref(), true);
        let inner = join(&from, "3\\inner");
        put_dates(&join(&inner, "file 3 \u{1f600}.txt"), 5, 3);
        put_dates(&inner, 10, 20);
        put_dates(&from, 30, 40);
        let before = all(from.as_ref());
        let to = s.at("to");
        let sources = [from.clone(), loose.clone()];
        let out = anywhere(&sources, &to, true).expect("moved");
        assert!(!out.cancelled && out.left.is_empty(), "{:?}", out.left);
        assert_eq!(out.made, [join(&to, "Bilder æøå"), join(&to, "loose.txt")]);
        assert!(exists(&from) && all(from.as_ref()).iter().all(|(name, ..)| name.ends_with('\\')), "only folders are left");
        finish_move(&out);
        assert!(!exists(&from) && !exists(&loose));
        assert!(before == all(out.made[0].as_ref()), "the same files, contents and dates");
        assert_eq!(std::fs::read_to_string(&out.made[1]).unwrap(), "loose");
        assert!(has_streams(&out.made[1]) && std::fs::metadata(&out.made[1]).unwrap().permissions().readonly());
        assert_eq!(dates(&out.made[0]), (some_day(30), some_day(40)));
        assert_eq!(dates(&join(&out.made[0], "3\\inner")), (some_day(10), some_day(20)));
        assert_eq!(dates(&join(&out.made[0], "3\\inner\\file 3 \u{1f600}.txt")), (some_day(5), some_day(3)));
        read_only(out.made[1].as_ref(), false);
    }

    #[test]
    fn a_file_that_cant_be_taken_away_stays_and_isnt_there_twice() {
        use std::os::windows::fs::OpenOptionsExt;
        let s = Scratch::new("move-held");
        let from = filled(&s, 60);
        let to = s.at("to");
        let held_name = "4\\inner\\file 4 \u{1f600}.txt";
        // It can be read, so it's copied; but not deleted.
        let held = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).open(join(&from, held_name)).unwrap();
        let out = anywhere(&[from.clone()], &to, true).expect("moved");
        finish_move(&out);
        assert_eq!(out.left, [(join(&from, held_name), join(&to, "Bilder æøå\\4\\inner"))]);
        assert!(exists(&join(&from, held_name)) && !exists(&join(&out.made[0], held_name)));
        // Its folders stay with it, the empty others are gone.
        assert!(!exists(&join(&from, "5")) && !exists(&join(&from, "empty")));
        assert_eq!(all(out.made[0].as_ref()).iter().filter(|(n, ..)| !n.ends_with('\\')).count(), 60);
        drop(held);
    }

    #[test]
    fn only_a_file_whose_copy_is_the_same_is_taken_away() {
        let s = Scratch::new("move-check");
        let f = Item { from: s.at("a.txt"), to: s.at("to\\a.txt"), size: 3, turn: 0, times: None };
        let fresh = || {
            std::fs::write(&f.from, "one").unwrap();
            let _ = std::fs::remove_file(&f.to);
            assert_eq!(copy_file(&f, &AtomicU64::new(0), &AtomicBool::new(false)), Ok(()));
        };
        fresh();
        // Changed since (as long as before).
        std::fs::write(&f.from, "two").unwrap();
        put_dates(&f.from, 1, 1);
        assert!(!take_away(&f));
        assert_eq!((std::fs::read_to_string(&f.from).unwrap(), std::fs::read_to_string(&f.to).unwrap()), ("two".into(), "one".into()), "both stay");
        // Longer, with the same date.
        fresh();
        let (made, changed) = dates(&f.from);
        std::fs::write(&f.from, "three").unwrap();
        open_itself(&f.from, FILE_WRITE_ATTRIBUTES.0, SHARE_ALL).unwrap().set_times(std::fs::FileTimes::new().set_created(made).set_modified(changed)).unwrap();
        assert!(!take_away(&f));
        assert!(exists(&f.from) && exists(&f.to));
        // No copy.
        fresh();
        std::fs::remove_file(&f.to).unwrap();
        assert!(!take_away(&f));
        assert!(exists(&f.from));
        // Something is writing to it.
        fresh();
        let writing = std::fs::OpenOptions::new().append(true).open(&f.from).unwrap();
        assert!(!take_away(&f));
        assert!(exists(&f.from) && !exists(&f.to), "it didn't move");
        drop(writing);
        // Gone by itself: the copy is all there is, and stays.
        fresh();
        std::fs::remove_file(&f.from).unwrap();
        assert!(take_away(&f));
        assert!(exists(&f.to));
        // And as it should be.
        fresh();
        assert!(take_away(&f));
        assert!(!exists(&f.from) && exists(&f.to));
    }

    #[test]
    fn a_folder_that_got_a_file_meanwhile_stays_with_it() {
        let s = Scratch::new("move-late");
        let from = filled(&s, 60);
        let out = anywhere(&[from.clone()], &s.at("to"), true).expect("moved");
        std::fs::write(join(&from, "2\\late.txt"), "late").unwrap();
        finish_move(&out);
        let left: Vec<String> = all(from.as_ref()).into_iter().map(|(name, ..)| name).collect();
        assert_eq!(left, ["2\\", "2\\late.txt"]);
    }

    #[test]
    fn a_cancelled_move_loses_nothing() {
        let s = Scratch::new("move-cancel");
        let from = filled(&s, 2000);
        let before = all(from.as_ref());
        let (sources, to) = (vec![from.clone()], s.at("to"));
        // Cancelled while it's still copying (or, on a very fast drive, just after): all is moved, or
        // nothing is.
        let ready = plan(&sources, &to, Way::Move).unwrap();
        let (id, job) = queued("fast move test: cancel", {
            let (sources, to) = (sources.clone(), to.clone());
            move || run_move(&sources, &to, ready, 2).expect("no trouble")
        });
        let first = join(&to, "Bilder æøå\\0\\inner");
        while !job.is_finished() && std::fs::read_dir(&first).map_or(0, |d| d.count()) < 5 {
            std::thread::yield_now();
        }
        copyqueue::cancel(id);
        let out = job.join().unwrap();
        finish_move(&out);
        let files = |dir: &str| all(dir.as_ref()).into_iter().filter(|(n, ..)| !n.ends_with('\\')).collect::<Vec<_>>();
        if out.made.is_empty() {
            assert!(out.cancelled && before == all(from.as_ref()));
            assert_eq!(std::fs::read_dir(&to).unwrap().count(), 0, "no copies are left either");
        } else {
            assert!(files(&out.made[0]).len() == 2001, "once all is copied, all of it is there");
            return;
        }
        // Cancelled once all is copied: it's all in the new place, and nothing more is taken away.
        let ((copied, is_copied), (go, wait)) = (std::sync::mpsc::channel::<()>(), std::sync::mpsc::channel::<()>());
        let (id, job) = queued("fast move test: cancel late", {
            let (sources, to) = (sources.clone(), to.clone());
            move || {
                let plan = plan(&sources, &to, Way::Move).unwrap();
                let ran = copy_all(&plan, 4).expect("copied");
                copied.send(()).unwrap();
                wait.recv().unwrap();
                take_all_away(&plan, ran, 4)
            }
        });
        is_copied.recv().unwrap();
        copyqueue::cancel(id);
        go.send(()).unwrap();
        let (left, cancelled) = job.join().unwrap();
        assert!(left.is_empty() && cancelled);
        assert!(before == all(from.as_ref()));
        assert!(files(&from) == files(&join(&to, "Bilder æøå")));
    }

    /// Makes `link` a junction to the folder `to`.
    pub(crate) fn junction(link: &str, to: &str) {
        use std::os::windows::process::CommandExt;
        let made = std::process::Command::new("cmd").raw_arg(format!("/C mklink /J \"{link}\" \"{to}\"")).creation_flags(0x0800_0000).output().unwrap();
        assert!(made.status.success() && exists(link), "{made:?}");
    }

    #[test]
    fn a_folder_with_a_link_in_it_goes_through_windows() {
        let s = Scratch::new("move-link");
        for dir in ["from", "elsewhere"] {
            std::fs::create_dir(s.0.join(dir)).unwrap();
        }
        std::fs::write(s.0.join("elsewhere\\a.txt"), "a").unwrap();
        junction(&s.at("from\\link"), &s.at("elsewhere"));
        for way in [Way::Copy, Way::Move] {
            assert!(plan(&[s.at("from")], &s.at("to"), way).is_none());
            assert!(plan(&[s.at("from\\link")], &s.at("to"), way).is_none());
        }
        // Never removed as if it were an empty folder, and nothing behind it is touched.
        assert!(!remove_empty(&s.at("from\\link")));
        let behind = Item { from: s.at("from\\link"), to: s.at("elsewhere\\a.txt"), size: 1, turn: 0, times: None };
        assert!(!take_away(&behind));
        assert!(exists(&s.at("from\\link")) && exists(&s.at("elsewhere\\a.txt")));
        std::fs::remove_dir(s.at("from\\link")).unwrap();
    }

    #[test]
    fn a_move_works_past_260_characters() {
        let s = Scratch::new("move-long");
        let top = s.at("top");
        let mut deep = top.clone();
        while deep.len() < 300 {
            deep = join(&deep, "a folder with a long name");
        }
        let std = crate::fileops::std_path;
        std::fs::create_dir_all(std(&deep)).unwrap();
        std::fs::write(std(&join(&deep, "a.txt")), "deep").unwrap();
        let out = anywhere(&[top.clone()], &s.at("to"), true).expect("moved");
        finish_move(&out);
        assert!(out.left.is_empty() && !exists(&top));
        assert_eq!(std::fs::read_to_string(std(&join(&deep.replace("\\top\\", "\\to\\top\\"), "a.txt"))).unwrap(), "deep");
        let _ = std::fs::remove_dir_all(std(&s.at("to\\top")));
    }

    #[test]
    fn it_never_writes_over_anything() {
        let s = Scratch::new("over");
        let from = filled(&s, 300);
        let there = s.0.join("to\\Bilder æøå");
        let ready = plan(&[from.clone()], &s.at("to"), Way::Copy).unwrap();
        std::fs::create_dir(&there).unwrap();
        std::fs::write(there.join("nothing.txt"), "already here").unwrap();
        assert!(plan(&[from.clone()], &s.at("to"), Way::Copy).is_none(), "seen before it starts");
        // And when it came after the look: the folder isn't new, so nothing is done or taken away.
        assert!(run(&[from], &s.at("to"), &ready, threads()).is_none());
        assert_eq!(std::fs::read_to_string(there.join("nothing.txt")).unwrap(), "already here");
        assert_eq!(std::fs::read_dir(&there).unwrap().count(), 1);
    }

    /// Made-up files of these sizes.
    fn sizes(sizes: &[u64]) -> Plan {
        let mut files: Vec<Item> = sizes.iter().map(|&size| Item { from: String::new(), to: String::new(), size, turn: 0, times: None }).collect();
        files.sort_by_key(|f| std::cmp::Reverse(f.size));
        let big = files.partition_point(|f| f.size > SMALL);
        Plan { files, big, ..Default::default() }
    }

    #[test]
    fn how_many_files_there_are_decides_not_their_average_size() {
        const MB: u64 = 1024 * 1024;
        let small = vec![4096; 5000];
        assert!(sizes(&small).worth_it());
        let with_a_huge_one = [small.as_slice(), &[40_000 * MB]].concat();
        assert!(sizes(&with_a_huge_one).worth_it(), "8 MB on average, and still thousands of small ones");
        assert!(sizes(&[22 * MB; 150]).worth_it(), "medium files");
        assert!(!sizes(&[22 * MB; 19]).worth_it());
        assert!(!sizes(&[3000 * MB; 100]).worth_it(), "big ones alone are as quick one by one");
        assert!(!sizes(&[4096; FEW - 1]).worth_it());
        assert!(!sizes(&[]).worth_it());
    }

    /// Runs `f` as a job of the copy queue, on a thread of its own; its id there.
    fn queued<T: Send + 'static>(label: &str, f: impl FnOnce() -> T + Send + 'static) -> (u64, std::thread::JoinHandle<T>) {
        let label = format!("{label} {}", std::process::id());
        let ticket = copyqueue::Ticket::join(label.clone());
        let id = copyqueue::shown().into_iter().find(|t| t.label == label).expect("listed").id;
        let job = std::thread::spawn(move || {
            assert!(ticket.wait_turn());
            f()
        });
        (id, job)
    }

    #[test]
    fn a_big_file_can_be_held_and_cancelled_in_the_middle() {
        let s = Scratch::new("hold");
        let from = s.0.join("big");
        std::fs::create_dir(&from).unwrap();
        for i in 0..4 {
            std::fs::write(from.join(format!("{i}.bin")), vec![i as u8; 64 * 1024 * 1024]).unwrap();
        }
        let (sources, to) = (vec![from.to_string_lossy().into_owned()], s.at("to"));
        let plan = plan(&sources, &to, Way::Copy).unwrap();
        assert_eq!((plan.big, plan.files.len()), (4, 4));
        // The first report about the file finds the copy paused.
        assert!(make_folder(&plan.folders[0]));
        let bytes = AtomicU64::new(0);
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let (id, job) = queued("fast copy test: hold", move || {
            wait.recv().unwrap();
            let stop = AtomicBool::new(false);
            let copied = copy_file(&plan.files[0], &bytes, &stop);
            (copied, bytes.load(Ordering::SeqCst))
        });
        copyqueue::toggle_pause(id);
        go.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        assert!(!job.is_finished(), "held");
        copyqueue::cancel(id);
        assert_eq!(job.join().unwrap(), (Err(1235), 0), "cancelled, and nothing of it counted");
        assert_eq!(std::fs::read_dir(join(&to, "big")).unwrap().count(), 0, "no half file is left");
        std::fs::remove_dir(join(&to, "big")).unwrap();
        // On again after a pause, it's all there.
        let again = super::plan(&sources, &to, Way::Copy).unwrap();
        let (id, job) = queued("fast copy test: on again", {
            let (sources, to) = (sources.clone(), to.clone());
            move || run(&sources, &to, &again, 4)
        });
        copyqueue::toggle_pause(id);
        std::thread::sleep(Duration::from_millis(200));
        copyqueue::toggle_pause(id);
        let out = job.join().unwrap().expect("copied");
        assert!(!out.cancelled);
        assert!(all(from.as_ref()) == all(out.made[0].as_ref()));
    }

    #[test]
    fn a_big_files_parts_are_counted_and_a_problem_elsewhere_stops_it() {
        let (bytes, stop) = (AtomicU64::new(7), AtomicBool::new(false));
        let watch = Watch { bytes: &bytes, stop: &stop, size: 100, counted: Cell::new(0) };
        // SAFETY: `watch` is what `on_part` expects, and outlives the calls.
        let part = |so_far| unsafe { on_part(100, so_far, 0, 0, 1, Default::default(), Default::default(), Default::default(), (&raw const watch).cast()) };
        assert_eq!(part(0), PROGRESS_CONTINUE);
        assert_eq!((part(40), bytes.load(Ordering::SeqCst)), (PROGRESS_CONTINUE, 47));
        assert_eq!((part(40), bytes.load(Ordering::SeqCst)), (PROGRESS_CONTINUE, 47));
        // (It grew meanwhile, or has extra streams: never more than its size.)
        assert_eq!((part(250), bytes.load(Ordering::SeqCst)), (PROGRESS_CONTINUE, 107));
        stop.store(true, Ordering::SeqCst);
        assert_eq!((part(100), bytes.load(Ordering::SeqCst)), (PROGRESS_CANCEL, 107));
    }

    #[test]
    fn big_and_small_files_arrive_together() {
        let s = Scratch::new("mixed");
        let from = filled(&s, 300);
        for (name, mb) in [("a.bin", 3), ("b.bin", 40), ("c.bin", 9)] {
            std::fs::write(join(&from, name), (0..mb * 1024 * 1024u32).map(|i| (i % 251) as u8).collect::<Vec<_>>()).unwrap();
        }
        let plan = plan(&[from.clone()], &s.at("to"), Way::Copy).unwrap();
        assert_eq!(plan.files[..plan.big].iter().map(|f| file_name(&f.from)).collect::<Vec<_>>(), ["b.bin", "c.bin", "a.bin"], "biggest first");
        for threads in [1, 3, 16] {
            let out = run(&[from.clone()], &s.at("to"), &plan, threads).expect("copied");
            assert!(!out.cancelled);
            assert!(all(from.as_ref()) == all(out.made[0].as_ref()), "{threads} at once");
            std::fs::remove_dir_all(&out.made[0]).unwrap();
        }
    }

    #[test]
    fn few_big_or_nested_copies_go_through_windows() {
        let s = Scratch::new("few");
        let from = filled(&s, 20);
        assert!(copy(&[from.clone()], &s.at("to")).is_none(), "too few");
        assert!(copy(&[from.clone()], &join(&from, "empty")).is_none(), "into itself");
        assert!(copy(&["\\\\server\\share\\x".into()], &s.at("to")).is_none(), "a network folder");
        assert_eq!(std::fs::read_dir(s.0.join("to")).unwrap().count(), 0);
    }

    #[test]
    fn files_come_from_each_folder_in_turn() {
        let s = Scratch::new("turn");
        let from = filled(&s, 70);
        let plan = plan(&[from], &s.at("to"), Way::Copy).unwrap();
        let folder = |i: usize| crate::folder::parent(&plan.files[i].to);
        // Seven folders of ten files, and the one file at the top: the first eight are all from
        // different folders.
        let first: std::collections::HashSet<_> = (0..8).map(folder).collect();
        assert_eq!(first.len(), 8);
        assert_eq!(plan.files.len(), 71);
    }

    /// How long copying takes, with different numbers of files at once. Only when asked for:
    /// GLINT_COPY_FROM is the folder to copy, GLINT_COPY_TO an empty folder for the copies (each
    /// is taken away again), GLINT_COPY_THREADS the numbers to try ("4,8,16").
    #[test]
    #[ignore]
    fn speed_check() {
        let asked = |name| std::env::var(name).unwrap_or_else(|_| panic!("{name} isn't set"));
        let (from, to) = (asked("GLINT_COPY_FROM"), asked("GLINT_COPY_TO"));
        let counts: Vec<usize> = asked("GLINT_COPY_THREADS").split(',').map(|n| n.trim().parse().unwrap()).collect();
        for round in 0..3 {
            for i in 0..counts.len() {
                let n = counts[(i + round) % counts.len()];
                let start = std::time::Instant::now();
                let plan = plan(&[from.clone()], &to, Way::Copy).expect("plain files, and nothing there yet");
                let listed = start.elapsed();
                let out = run(&[from.clone()], &to, &plan, n).expect("copied");
                println!("{n:>2} at once: {:>5} ms, of which listing {} ms ({} files)", start.elapsed().as_millis(), listed.as_millis(), plan.files.len());
                std::fs::remove_dir_all(&out.made[0]).unwrap();
                std::thread::sleep(Duration::from_secs(2));
            }
        }
    }
}
