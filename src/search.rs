//! Searching subfolders: the "Subfolders" switch next to the search bar (Ctrl+Shift+F). With it on,
//! what is typed in the search bar is looked for in the folder on screen and everything below it:
//! - the same rules as the filter (several words, or a pattern like `*.pdf`; folder.rs `NameFilter`);
//! - hidden items only when hidden files are shown, and nothing inside hidden folders then either;
//! - junctions and symbolic links are never followed (they can loop, or lead to the same files
//!   twice);
//! - in This PC (a root of ""), every ready local and removable drive is searched;
//! - at most [`LIMIT`] results, so a search of a whole drive can't eat the memory (and the list
//!   of folders still to go through is kept small too);
//! - folders that can't be read (no permission) are skipped without a word;
//! - words in quotes are looked for inside files (`"hello world"`, or `"hello world" *.md` for
//!   only those kinds; folder.rs `NameFilter`): text files by their name unless kinds are given,
//!   never files that are only in the cloud (reading would download them), capitals don't matter.
//!   With quotes this works without Subfolders too, in the folder on screen only.
//!
//! The search runs on threads of its own: a few list folders at the same time (up to 8 on a
//! solid-state drive, which answers several at once faster than one by one, and 2 on any other),
//! and one gathers what they find. Results go to the window in batches a few times a second
//! (app.rs takes them in, the list shows them with a Folder column), so the window never waits and
//! isn't flooded either. Each search has a cancel flag: typing something else, switching Subfolders
//! off, leaving the folder or closing the tab stops it at once (dropping the [`Search`] does it).
//! Typing more of the same words ("rep", then "report") doesn't start over: the search goes on (or
//! is done already), and the list only shows fewer of its results ([`Search::narrow`]).
//!
//! A search of a whole drive (from its root, or This PC) answers from the drive's index first
//! (searchindex.rs), at once, and the walk then runs as usual: what it finds again replaces the
//! index's answer, what it finds new is added, and what the index gave but the walk didn't find
//! goes (after a walk that stopped at LIMIT: what isn't on the disk any more). A walk that got
//! everywhere leaves a new index for next time.
//!
//! The results are ordinary entries whose `target` is their full path (folder.rs), so opening,
//! copying, deleting and the right-click menus act on the very file found, wherever it is.

pub mod dupes;
pub mod searchindex;

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::{
    FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW, GetDriveTypeW, FIND_FIRST_EX_LARGE_FETCH, WIN32_FIND_DATAW,
};

use crate::folder::{self, Entry, Folder, NameFilter};
use searchindex::Tap;
use crate::shell::{self, ComGuard};

/// The most results one search shows.
pub const LIMIT: usize = 20_000;
/// Folders waiting to be searched, at most (about 150 bytes each), before the search goes deep
/// first instead of near first.
const MAX_WAITING_FOLDERS: usize = 50_000;
/// Threads that go through the folders of a solid-state drive together, at most (more mostly just
/// queue up at the disk).
const MAX_QUICK_THREADS: usize = 8;
/// Threads one search lists the folders of any other drive with.
const SLOW_THREADS: usize = 2;
/// Results go to the window at most this often while a search runs.
const BATCH_EVERY: Duration = Duration::from_millis(100);
/// How long after it was asked for a search's results are still filtered further, before the disk is
/// gone through again: files change meanwhile.
const GOOD_FOR: Duration = Duration::from_secs(30);
/// A search started by typing waits this long first, so each key doesn't start a new walk through
/// the disk.
pub const TYPING_PAUSE: Duration = Duration::from_millis(250);

const ATTR_DIRECTORY: u32 = 0x10;
const ATTR_REPARSE_POINT: u32 = 0x400;
/// The bit of a reparse point's tag that says it only stands for another place (a junction,
/// symbolic link or mount point).
const TAG_NAME_SURROGATE: u32 = 0x2000_0000;

/// A tab's search (app.rs keeps it in `Tab::search`). Dropping it stops its thread.
pub struct Search {
    /// The folder searched (the tab's folder).
    pub root: String,
    /// What it looks for (the filter text).
    pub query: String,
    /// What the walk itself goes by: `query`, or an earlier, wider text that `query` only narrows
    /// (`narrow`). The list then shows just those of its results that the filter keeps.
    pub walked: String,
    /// Hidden items too, and protected operating-system files.
    show: (bool, bool),
    /// The wait for a pause in the typing is over, and the walk has begun.
    begun: Arc<AtomicBool>,
    /// Tells this search's results from an older one's.
    pub generation: u64,
    cancel: Arc<AtomicBool>,
    /// Results of this search have come in (until then the list keeps showing the previous
    /// search's, narrowed down by the filter, so typing doesn't make it flash empty).
    pub fresh: bool,
    /// The whole folder tree has been searched (or LIMIT reached).
    pub done: bool,
    /// Stopped at LIMIT results.
    pub capped: bool,
    /// When it was asked for (for the log).
    pub started: Instant,
    /// The folder's own listing, put aside while the results are shown (it comes back when the
    /// search ends).
    pub listing: Folder,
    /// A search for duplicate files (dupes.rs), not for names: what it found, once it's done.
    pub dupes: Option<dupes::Summary>,
    /// Subfolders too (off: words in quotes looked for in the folder on screen only).
    pub deep: bool,
    /// Run again quietly after a file job changed something under it (app.rs `refresh_search`):
    /// the results on screen stay, the new ones update them in place, and once it's done the
    /// ones it didn't find again (these are the paths it did find) leave the list.
    pub refresh: Option<HashSet<String>>,
}

impl Search {
    /// It looks for duplicate files ("Find duplicates"), not for names.
    pub fn is_dupes(&self) -> bool {
        self.dupes.is_some()
    }
}

impl Search {
    /// Stops the thread (it notices before its next item).
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    /// The filter text is `query` now. True when this search has (or will have) everything that
    /// finds, so that the list only needs to be filtered: the text narrows down the one it walks
    /// by, and it is a search of the same place (`root`, `deep`) with the same items shown (`show`:
    /// hidden ones, protected ones). Not when it stopped at LIMIT (what it left out may be just what is looked
    /// for now), still waits for the typing to pause (nothing is lost by starting over), was stopped,
    /// or is too old to go by.
    pub fn narrow(&mut self, query: &str, root: &str, deep: bool, show: (bool, bool)) -> bool {
        let same = !self.is_dupes() && self.root == root && self.deep == deep && self.show == show;
        let good = self.begun.load(Ordering::SeqCst) && !self.capped && !self.cancel.load(Ordering::SeqCst) && self.started.elapsed() < GOOD_FOR;
        let keeps = same && good && narrows(&self.walked, query);
        if keeps {
            self.query = query.trim().to_string();
        }
        keeps
    }
}

/// Whether every name that `new` finds is one that `old` finds too: both are plain words, and each
/// word of `old` is part of one of `new`'s. Not said of texts with quotes, patterns (`*`, `?`),
/// words left out (`-draft`) or words with a colon (`size:`, `tag:`, `regex:`...).
fn narrows(old: &str, new: &str) -> bool {
    // (In lower case, the way names are compared: folder.rs `NameFilter`.)
    let (old, new) = (old.to_lowercase(), new.to_lowercase());
    let plain = |text: &str| !text.contains(['"', '*', '?', ':']) && !text.split_whitespace().any(|w| w.starts_with('-'));
    !old.trim().is_empty() && plain(&old) && plain(&new) && old.split_whitespace().all(|o| new.split_whitespace().any(|n| n.contains(o)))
}

impl Drop for Search {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// A search with no thread behind it, for tests elsewhere.
#[cfg(test)]
pub fn test_search(root: &str) -> Search {
    Search {
        root: root.to_string(),
        query: String::new(),
        walked: String::new(),
        show: (false, false),
        begun: Arc::new(AtomicBool::new(true)),
        generation: 1,
        cancel: Arc::new(AtomicBool::new(false)),
        fresh: false,
        done: false,
        capped: false,
        started: Instant::now(),
        listing: Folder::default(),
        dupes: None,
        deep: true,
        refresh: None,
    }
}

/// Whether files with names beyond plain ASCII (accents, emoji) can be made in `dir`, for tests
/// elsewhere: always on Windows, but not under Wine run without a UTF-8 locale.
#[cfg(test)]
pub fn odd_names_work(dir: &std::path::Path) -> bool {
    let probe = dir.join("caf\u{e9} \u{1f600}.probe");
    let made = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(&probe);
    made
}

/// Results the search thread found since the last batch.
#[derive(Default)]
pub struct Batch {
    pub entries: Vec<Entry>,
    /// Results the index gave (searchindex.rs) as the walk found them again: each takes the place
    /// of the one with the same path.
    pub changed: Vec<Entry>,
    /// The paths of results the index gave that the walk didn't find: gone since.
    pub gone: Vec<String>,
    /// The search is over (everything searched, or LIMIT reached).
    pub done: bool,
    pub capped: bool,
    /// The duplicate finder's last batch: what it found in all (None when it stopped at LIMIT).
    pub summary: Option<dupes::Summary>,
}

/// What the duplicate finder's thread hands the thread that sends its batches.
enum Found {
    /// A set of files with the same content.
    Set(Vec<Entry>),
    /// All looked through: what it found in all.
    End(dupes::Summary),
}

/// What to search for, and how.
pub struct Ask {
    /// The folder to search (and everything below it).
    pub root: String,
    /// The filter text.
    pub query: String,
    pub generation: u64,
    /// Hidden items too (and protected operating-system files), as the list shows them.
    pub show_hidden: bool,
    pub show_system: bool,
    /// Wait TYPING_PAUSE first (the filter is being typed).
    pub pause: bool,
    /// Look for duplicate files instead of names (dupes.rs; `query` isn't used).
    pub dupes: bool,
    /// Subfolders too (otherwise only the folder itself: a look inside its files).
    pub deep: bool,
}

/// Starts a search on a new thread. `send` gets the batches on that thread; when it returns false
/// (the window is gone) the search stops. `listing` (the folder's own) is kept in the search.
/// A `root` of "" (This PC) searches every ready local and removable drive.
/// Returns the search to keep - or, if no thread could be had, the listing back.
#[allow(clippy::result_large_err)] // (the listing back, rarely: no thread could be had)
pub fn start(ask: Ask, listing: Folder, mut send: impl FnMut(Batch) -> bool + Send + 'static) -> Result<Search, Folder> {
    let Ask { root, query, generation, show_hidden, show_system, pause, dupes, deep } = ask;
    let cancel = Arc::new(AtomicBool::new(false));
    let begun = Arc::new(AtomicBool::new(false));
    let (flag, dir, text) = (cancel.clone(), root.clone(), query.clone());
    let show = (show_hidden, show_system);
    // (The search to keep, once its threads are started.)
    let search = |listing: Folder, begun: Arc<AtomicBool>, dupes: Option<dupes::Summary>| Search {
        root,
        walked: query.clone(),
        query,
        show,
        begun,
        generation,
        cancel: cancel.clone(),
        fresh: false,
        done: false,
        capped: false,
        started: Instant::now(),
        listing,
        dupes,
        deep,
        refresh: None,
    };
    if dupes {
        // One thread looks for the sets, and another sends them to the window at most every
        // BATCH_EVERY, like a name search's results: each batch has the window rebuild its whole
        // list, so thousands of sets sent one by one would freeze it.
        let (tx, rx) = channel::<Found>();
        let stop = cancel.clone();
        let gathering = shell::quiet_background("find duplicates", move || {
            // Each set's files carry the set's number in `free` (folder.rs), which the list draws
            // them by. At most LIMIT files, as in a search (the set that gets there is shown whole).
            let (mut set, mut found, mut files, mut last_sent) = (0u64, Vec::new(), 0, Instant::now());
            loop {
                let next = rx.recv_timeout(BATCH_EVERY);
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                let summary = match next {
                    Ok(Found::Set(mut group)) => {
                        set += 1;
                        files += group.len();
                        group.iter_mut().for_each(|e| e.set_free(set));
                        found.append(&mut group);
                        None
                    }
                    Ok(Found::End(summary)) => Some(summary),
                    Err(RecvTimeoutError::Timeout) => None,
                    // Stopped (or the finder couldn't start): nothing more comes.
                    Err(RecvTimeoutError::Disconnected) => return,
                };
                let capped = files > LIMIT; // exactly LIMIT is everything, unless another set follows
                if summary.is_some() || capped {
                    if capped {
                        stop.store(true, Ordering::SeqCst); // the rest isn't looked for
                    }
                    send(Batch { entries: found, done: true, capped, summary, ..Default::default() });
                    return;
                }
                if !found.is_empty() && last_sent.elapsed() >= BATCH_EVERY {
                    last_sent = Instant::now();
                    if !send(Batch { entries: std::mem::take(&mut found), ..Default::default() }) {
                        stop.store(true, Ordering::SeqCst);
                        return;
                    }
                }
            }
        });
        let started = gathering
            && shell::quiet_background("find duplicates", move || {
                let _com = ComGuard::init();
                if let Some(summary) = dupes::find(&dir, show_hidden, show_system, &flag, &mut |group| tx.send(Found::Set(group)).is_ok()) {
                    let _ = tx.send(Found::End(summary));
                }
            });
        if !started {
            return Err(listing);
        }
        return Ok(search(listing, begun, Some(dupes::Summary::default())));
    }
    let walking = begun.clone();
    let started = shell::steady_background("search subfolders", move || {
        if pause && !wait(&flag, TYPING_PAUSE) {
            return;
        }
        walking.store(true, Ordering::SeqCst);
        let roots = if dir.is_empty() { drive_roots() } else { vec![dir] };
        let filter = NameFilter::new(&text);
        // A whole drive (or This PC): its index answers first (not for words in quotes, which are
        // looked for in the files themselves), and the walk then brings it up to date.
        let places: Vec<searchindex::Place> = if deep { roots.iter().filter_map(|r| searchindex::place_for(r)).collect() } else { Vec::new() };
        let mut earlier: HashSet<String> = HashSet::new();
        if filter.inside().is_empty() && !places.is_empty() {
            let mut first: Vec<Entry> = Vec::new();
            for p in &places {
                let room = LIMIT - first.len();
                first.extend(searchindex::answer(p, &filter, show_hidden, show_system, &flag, room).unwrap_or_default());
            }
            if flag.load(Ordering::SeqCst) {
                return;
            }
            earlier = first.iter().filter_map(|e| e.target().map(str::to_string)).collect();
            if !first.is_empty() && !send(Batch { entries: first, ..Default::default() }) {
                return;
            }
        }
        let recorder = searchindex::Recorder::start(places);
        let mut shown = earlier.len();
        // New finds while the list is full of the index's answer: kept, since some of that answer
        // may be gone (the walk itself stops at LIMIT, so this stays below it).
        let mut held: Vec<Entry> = Vec::new();
        let (mut found, mut changed) = (Vec::new(), Vec::new());
        let mut last_sent = Instant::now();
        let outcome = walk(groups_of(roots), &filter, show_hidden, show_system, deep, recorder.as_ref().map(|r| r.tap()), &flag, &mut |e| {
            if let Some(e) = e {
                if e.target().is_some_and(|t| earlier.remove(t)) {
                    changed.push(e);
                } else if shown < LIMIT {
                    shown += 1;
                    found.push(e);
                } else {
                    held.push(e);
                }
            }
            if (!found.is_empty() || !changed.is_empty()) && last_sent.elapsed() >= BATCH_EVERY {
                last_sent = Instant::now();
                return send(Batch { entries: std::mem::take(&mut found), changed: std::mem::take(&mut changed), ..Default::default() });
            }
            true
        });
        // Only a walk that went everywhere makes the new index.
        if let Some(r) = recorder {
            r.finish(outcome == Some(false));
        }
        if let Some(capped) = outcome {
            let gone = gone_since(earlier, capped, &flag);
            // Room left once those are gone: the new finds held back fill it (all of them when the
            // walk got everywhere, as it found at most LIMIT).
            let room = LIMIT.saturating_sub(shown - gone.len());
            found.extend(held.into_iter().take(room));
            send(Batch { entries: found, changed, gone, done: true, capped, summary: None });
        }
    });
    if !started {
        return Err(listing);
    }
    Ok(search(listing, begun, None))
}

/// What the index gave that the walk didn't find again (`left`): gone since. When the walk
/// stopped at LIMIT before it got everywhere, only those that aren't on the disk any more (the
/// rest may be in what it didn't get to).
fn gone_since(left: HashSet<String>, capped: bool, cancel: &AtomicBool) -> Vec<String> {
    if !capped {
        return left.into_iter().collect();
    }
    left.into_iter().take_while(|_| !cancel.load(Ordering::SeqCst)).filter(|p| crate::fileops::attributes(p).is_none()).collect()
}

/// The drives a search of This PC goes through: the local and removable ones that are ready (not
/// network drives, which would be slow, nor an empty DVD drive).
fn drive_roots() -> Vec<String> {
    folder::read_drives()
        .into_iter()
        .filter(|d| d.ready && matches!(d.kind_name, "Local Disk" | "Removable Disk" | "RAM Disk"))
        .map(|d| d.root)
        .collect()
}

/// Sleeps `time` unless cancelled first. True if not cancelled.
fn wait(cancel: &AtomicBool, time: Duration) -> bool {
    let end = Instant::now() + time;
    while Instant::now() < end {
        if cancel.load(Ordering::SeqCst) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    !cancel.load(Ordering::SeqCst)
}

/// Folders to search, and how many threads go through them (and what is in them) together.
type Group = (Vec<String>, usize);

/// A search's roots in the groups that are gone through side by side: all the solid-state drives
/// together, and each other drive on its own, so a slow one never keeps the quick ones waiting.
fn groups_of(roots: Vec<String>) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    let (mut quick, mut threads) = (Vec::new(), 0);
    for root in roots {
        match threads_for(&root, 0) {
            0 => groups.push((vec![root], SLOW_THREADS)),
            n => {
                quick.push(root);
                threads = n;
            }
        }
    }
    if !quick.is_empty() {
        groups.push((quick, threads));
    }
    groups
}

/// The folders of one [`Group`] still to be searched, shared by its threads.
struct Work {
    waiting: Mutex<Waiting>,
    /// Folders that may wait here at most.
    most: usize,
    /// Rung when folders are added, or when the last busy thread runs out of work.
    ring: Condvar,
    all: Arc<Tally>,
}

/// What all the threads of one search share.
#[derive(Default)]
struct Tally {
    /// Results handed out so far (never more than LIMIT).
    count: AtomicUsize,
    /// Set to stop every thread: LIMIT reached, or the results aren't wanted any more.
    halt: AtomicBool,
}

struct Waiting {
    folders: VecDeque<String>,
    /// Threads going through a folder (or folders of their own); while any is, more may come.
    busy: usize,
}

impl Work {
    /// The next folder to go through, waiting for one if other threads may still find some. None
    /// when the whole tree is done, or the search was stopped.
    fn take(&self, cancel: &AtomicBool) -> Option<String> {
        let mut w = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if cancel.load(Ordering::SeqCst) || self.all.halt.load(Ordering::SeqCst) {
                return None;
            }
            if let Some(dir) = w.folders.pop_front() {
                w.busy += 1;
                return Some(dir);
            }
            if w.busy == 0 {
                return None;
            }
            // Woken when there is work or all is done; the time limit is only so cancelling is
            // noticed by a thread with nothing to do.
            w = self.ring.wait_timeout(w, Duration::from_millis(30)).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// Hands folders found to the other threads, as long as the shared list has room; the rest
    /// stay in `own` for this thread to go through itself (deep first), which keeps the memory
    /// small in a very wide tree.
    fn share(&self, own: &mut Vec<String>) {
        if own.is_empty() {
            return;
        }
        let mut w = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
        let room = self.most.saturating_sub(w.folders.len());
        let moved = own.len().min(room);
        let from = own.len() - moved;
        w.folders.extend(own.drain(from..));
        if moved > 0 {
            self.ring.notify_all();
        }
    }

    /// This thread has nothing of its own left to do.
    fn idle(&self) {
        let mut w = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
        w.busy = w.busy.saturating_sub(1);
        if w.busy == 0 && w.folders.is_empty() {
            self.ring.notify_all();
        }
    }
}

/// Goes through the folders of `groups` and their subfolders, each group with a few threads at once
/// (listing folders is mostly waiting for the disk, and a disk answers several questions at a time
/// faster than one by one), nearest first more or less. Each match goes to `found` on this thread; `found` is also called
/// with None every BATCH_EVERY while nothing new turns up, and returns false to stop. Returns
/// None when stopped (cancelled, or `found` said so), otherwise whether LIMIT was reached.
fn walk(
    groups: Vec<Group>,
    filter: &NameFilter,
    show_hidden: bool,
    show_system: bool,
    deep: bool,
    tap: Option<&Tap>,
    cancel: &Arc<AtomicBool>,
    found: &mut dyn FnMut(Option<Entry>) -> bool,
) -> Option<bool> {
    let all = Arc::new(Tally::default());
    let most = MAX_WAITING_FOLDERS / groups.len().max(1);
    let (tx, rx) = channel::<Entry>();
    let mut left = Vec::new();
    for (roots, threads) in groups {
        let work = Arc::new(Work { waiting: Mutex::new(Waiting { folders: roots.into(), busy: 0 }), most, ring: Condvar::new(), all: all.clone() });
        let mut running = 0;
        for _ in 0..threads {
            let (work, cancel, tx, filter, tap) = (work.clone(), cancel.clone(), tx.clone(), filter.clone(), tap.cloned());
            if shell::steady_background("search subfolders", move || search_folders(&work, &filter, show_hidden, show_system, deep, tap.as_ref(), &cancel, &tx)) {
                running += 1;
            }
        }
        if running == 0 {
            left.push(work);
        }
    }
    for work in left {
        // No thread could be had: this one goes through the folders itself.
        search_folders(&work, filter, show_hidden, show_system, deep, tap, cancel, &tx);
    }
    drop(tx);
    loop {
        let next = match rx.recv_timeout(BATCH_EVERY) {
            Ok(e) => Some(e),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        if cancel.load(Ordering::SeqCst) || !found(next) {
            all.halt.store(true, Ordering::SeqCst);
            return None;
        }
    }
    if cancel.load(Ordering::SeqCst) {
        return None;
    }
    // The count only goes past LIMIT when one more match turned up: exactly LIMIT isn't capped.
    Some(all.count.load(Ordering::SeqCst) > LIMIT)
}

/// One of a search's threads: takes folders from `work` until there are none left, sending each
/// match to `tx`.
#[allow(clippy::too_many_arguments)]
fn search_folders(work: &Work, filter: &NameFilter, show_hidden: bool, show_system: bool, deep: bool, tap: Option<&Tap>, cancel: &AtomicBool, tx: &Sender<Entry>) {
    // Type names ("Text Document") come from the shell, which needs COM.
    let _com = ComGuard::init();
    let mut types = folder::Types::default();
    let mut own: Vec<String> = Vec::new();
    while let Some(first) = work.take(cancel) {
        let mut next = Some(first);
        while let Some(dir) = next {
            let mut subs = Vec::new();
            // Everything in the folder, hidden or not, for the drive's new index (searchindex.rs).
            let record = tap.filter(|t| t.wants(&dir));
            let mut items = Vec::new();
            let go_on = list(&dir, cancel, &mut |data: &WIN32_FIND_DATAW| {
                if work.all.halt.load(Ordering::Relaxed) {
                    return false;
                }
                let attrs = data.dwFileAttributes;
                let len = data.cFileName.iter().position(|&c| c == 0).unwrap_or(data.cFileName.len());
                let name = String::from_utf16_lossy(&data.cFileName[..len]);
                if name == "." || name == ".." {
                    return true;
                }
                if record.is_some() {
                    let size = if attrs & ATTR_DIRECTORY != 0 { 0 } else { ((data.nFileSizeHigh as u64) << 32) | data.nFileSizeLow as u64 };
                    let modified = ((data.ftLastWriteTime.dwHighDateTime as u64) << 32) | data.ftLastWriteTime.dwLowDateTime as u64;
                    items.push(searchindex::Item { name: name.clone(), attributes: attrs, size, modified });
                }
                if !folder::visible(attrs, show_hidden, show_system) {
                    return true;
                }
                if deep && attrs & ATTR_DIRECTORY != 0 && !is_link(data) {
                    subs.push(folder::join(&dir, &name));
                }
                let lower = name.to_lowercase();
                if !filter.keeps(&lower, || folder::join(&dir, &name)) {
                    return true;
                }
                let Some(mut e) = folder::entry_from(data, &mut types) else { return true };
                // `size:` and `date:` words (before reading inside, which takes longer).
                if !filter.fits(&e) {
                    return true;
                }
                // Words in quotes: only files that have them inside.
                if !filter.inside().is_empty()
                    && (attrs & ATTR_DIRECTORY != 0
                        || attrs & crate::preview::peek::NOT_HERE != 0
                        || !filter.reads(&lower)
                        || !has_inside(&folder::join(&dir, &name), filter.inside(), filter.reads_any(), cancel))
                {
                    return true;
                }
                e.set_target(folder::join(&dir, &name));
                // Several threads find things at once; the count makes sure no more than LIMIT go out.
                if work.all.count.fetch_add(1, Ordering::SeqCst) >= LIMIT {
                    work.all.halt.store(true, Ordering::SeqCst);
                    return false;
                }
                if tx.send(e).is_err() {
                    work.all.halt.store(true, Ordering::SeqCst);
                    return false;
                }
                true
            });
            if !go_on || work.all.halt.load(Ordering::SeqCst) {
                work.all.halt.store(true, Ordering::SeqCst);
                work.idle();
                return;
            }
            // Before its subfolders are handed on, so a folder always comes before the ones in it.
            if let Some(t) = record {
                t.send(searchindex::Block { dir: dir.clone(), items: std::mem::take(&mut items) });
            }
            // Nearer folders first: the new ones go to the back of the shared list, and only what
            // doesn't fit there is gone through by this thread before it takes the next.
            own.append(&mut subs);
            work.share(&mut own);
            next = own.pop();
        }
        work.idle();
    }
}

/// The PC's own old ("ANSI") code page, as Notepad means it: 1252 on a Western PC. Not CP_ACP:
/// Glint's manifest makes that UTF-8 for its own process (an é as one byte would come out as
/// "\u{fffd}"). 1252 when the PC's is UTF-8 too, or can't be told.
pub(crate) fn ansi_code_page() -> u32 {
    use windows::Win32::Globalization::{GetLocaleInfoEx, CP_UTF8, LOCALE_IDEFAULTANSICODEPAGE, LOCALE_NAME_SYSTEM_DEFAULT, LOCALE_RETURN_NUMBER};
    static PAGE: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *PAGE.get_or_init(|| {
        // (LOCALE_RETURN_NUMBER: the answer is a number filling two of the buffer's units.)
        let mut buf = [0u16; 2];
        // SAFETY: a constant locale name and a buffer of the length given.
        let got = unsafe { GetLocaleInfoEx(LOCALE_NAME_SYSTEM_DEFAULT, LOCALE_IDEFAULTANSICODEPAGE | LOCALE_RETURN_NUMBER, Some(&mut buf)) };
        let page = u32::from(buf[0]) | (u32::from(buf[1]) << 16);
        if got > 0 && page != 0 && page != CP_UTF8 { page } else { 1252 }
    })
}

/// Bytes in the PC's own ("ANSI") code page as text ([`ansi_code_page`]).
fn ansi_text(raw: &[u8]) -> String {
    use windows::Win32::Globalization::{MultiByteToWideChar, MULTI_BYTE_TO_WIDE_CHAR_FLAGS};
    if raw.is_empty() {
        return String::new();
    }
    let page = ansi_code_page();
    // SAFETY: both buffers are slices the call only reads and writes within.
    let len = unsafe { MultiByteToWideChar(page, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), raw, None) };
    let mut wide = vec![0u16; len.max(0) as usize];
    // SAFETY: as above.
    let len = unsafe { MultiByteToWideChar(page, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), raw, Some(&mut wide)) };
    wide.truncate(len.max(0) as usize);
    String::from_utf16_lossy(&wide)
}

/// How much of a file is read at a time when looking inside it.
const CHUNK: usize = 256 * 1024;

/// Whether the file has every one of `words` (lower case) in it, capitals not mattering. Read a
/// piece at a time (so a big log file takes no more memory than a small one), as UTF-8, or as
/// UTF-16 when it starts with that mark (Notepad's "Unicode"); a piece that isn't UTF-8 after all
/// (Notepad's "ANSI", older .txt, .csv and .ini files) in the PC's own code page. A
/// file with NUL bytes near its
/// start is taken for a program or picture and skipped - unless `any_kind` (the kinds were
/// named, as in `*.pdf`: then it's read whatever is in it). Stops when cancelled.
pub fn has_inside(path: &str, words: &[String], any_kind: bool, cancel: &AtomicBool) -> bool {
    use std::io::Read;
    if words.is_empty() {
        return true;
    }
    // (By the path Glint's own calls use: a name ending in a dot or a space is found too.)
    let Ok(mut file) = std::fs::File::open(crate::fileops::std_path(path)) else { return false };
    let longest = words.iter().map(|w| w.chars().count()).max().unwrap_or(0);
    let mut left: Vec<bool> = vec![true; words.len()];
    let mut buf = vec![0u8; CHUNK];
    let mut pending: Vec<u8> = Vec::new();
    let mut carry = String::new();
    let mut first = true;
    let mut utf16: Option<bool> = None; // Some(little-endian?)
    loop {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        let n = match file.read(&mut buf) {
            Ok(n) => n,
            Err(_) => return false,
        };
        let end = n == 0;
        pending.extend_from_slice(&buf[..n]);
        if first {
            first = false;
            if pending.starts_with(&[0xFF, 0xFE]) {
                utf16 = Some(true);
                pending.drain(..2);
            } else if pending.starts_with(&[0xFE, 0xFF]) {
                utf16 = Some(false);
                pending.drain(..2);
            } else {
                if pending.starts_with(&[0xEF, 0xBB, 0xBF]) {
                    pending.drain(..3);
                }
                if !any_kind && pending.iter().take(8192).any(|&b| b == 0) {
                    return false;
                }
            }
        }
        let text = match utf16 {
            Some(le) => {
                let whole = if end { pending.len() } else { pending.len() & !1 };
                let units: Vec<u16> = pending[..whole & !1].chunks_exact(2).map(|c| if le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) }).collect();
                pending.drain(..whole);
                String::from_utf16_lossy(&units)
            }
            None => {
                // (Decided piece by piece: a UTF-8 log with one odd byte in it is UTF-8 again in
                // the next piece.)
                let mut ansi = false;
                let cut = match std::str::from_utf8(&pending) {
                    Ok(_) => pending.len(),
                    // A character cut in two at the end of the piece waits for the rest.
                    Err(e) if e.error_len().is_none() && !end => e.valid_up_to(),
                    // Not UTF-8: an ANSI file ("café" with é as one byte).
                    Err(_) => {
                        ansi = true;
                        0
                    }
                };
                if ansi {
                    let t = ansi_text(&pending);
                    pending.clear();
                    t
                } else {
                    let t = String::from_utf8_lossy(&pending[..cut]).into_owned();
                    pending.drain(..cut);
                    t
                }
            }
        };
        let hay = carry + &text.to_lowercase();
        for (i, w) in words.iter().enumerate() {
            if left[i] && hay.contains(w.as_str()) {
                left[i] = false;
            }
        }
        if !left.contains(&true) {
            return true;
        }
        if end {
            return false;
        }
        // The end of this piece goes in front of the next, so words cut in two are still found.
        let keep = hay.char_indices().rev().nth(longest.saturating_sub(1)).map_or(0, |(i, _)| i);
        carry = hay[keep..].to_string();
    }
}

/// How many threads should go through folders on the drive `path` is on: several on this PC's own
/// solid-state drives, which answer many questions at a time; `otherwise` on hard disks (whose arm
/// would only go back and forth between them), network and removable drives, and where Windows
/// can't say. May touch the drive: call it on a background thread.
pub(crate) fn threads_for(path: &str, otherwise: usize) -> usize {
    if quick_drive(path) {
        std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(2, MAX_QUICK_THREADS)
    } else {
        otherwise
    }
}

/// What Windows said about each drive letter: whether it is a solid-state drive (asked once).
static QUICK: Mutex<[Option<bool>; 26]> = Mutex::new([None; 26]);

fn quick_drive(path: &str) -> bool {
    /// Windows' `DRIVE_FIXED`.
    const FIXED: u32 = 3;
    let b = path.as_bytes();
    if b.len() < 2 || b[1] != b':' || !b[0].is_ascii_alphabetic() {
        return false;
    }
    let letter = b[0].to_ascii_uppercase();
    let at = usize::from(letter - b'A');
    if let Some(quick) = QUICK.lock().unwrap_or_else(|e| e.into_inner())[at] {
        return quick;
    }
    let root = format!("{}:\\", letter as char);
    let w = folder::wide(&root);
    // SAFETY: `w` is NUL-terminated and outlives the call.
    let quick = unsafe { GetDriveTypeW(PCWSTR(w.as_ptr())) } == FIXED && crate::fileops::fastcopy::solid_state(&root);
    QUICK.lock().unwrap_or_else(|e| e.into_inner())[at] = Some(quick);
    quick
}

/// Other drives may be on these letters now (one was plugged in or taken out): asked again.
pub(crate) fn forget_drives(letters: &[char]) {
    let mut known = QUICK.lock().unwrap_or_else(|e| e.into_inner());
    for c in letters.iter().map(|c| c.to_ascii_uppercase()).filter(|c| c.is_ascii_uppercase()) {
        known[c as usize - 'A' as usize] = None;
    }
}

/// Lists one folder, calling `each` for every item until it returns false. Returns false when
/// cancelled. A folder that can't be read is simply skipped.
pub(crate) fn list(dir: &str, cancel: &AtomicBool, each: &mut dyn FnMut(&WIN32_FIND_DATAW) -> bool) -> bool {
    let pattern = folder::wide_path(&folder::join(dir, "*"));
    let mut data = WIN32_FIND_DATAW::default();
    // SAFETY: `pattern` is NUL-terminated and outlives the call; `data` is a valid WIN32_FIND_DATAW.
    let handle = unsafe {
        FindFirstFileExW(PCWSTR(pattern.as_ptr()), FindExInfoBasic, &mut data as *mut _ as *mut _, FindExSearchNameMatch, None, FIND_FIRST_EX_LARGE_FETCH)
    };
    let Ok(handle) = handle else { return !cancel.load(Ordering::SeqCst) };
    let mut go_on = true;
    loop {
        if cancel.load(Ordering::SeqCst) {
            go_on = false;
            break;
        }
        if !each(&data) {
            go_on = false;
            break;
        }
        // SAFETY: `handle` is the live search handle from above; `data` is valid.
        if unsafe { FindNextFileW(handle, &mut data) }.is_err() {
            break;
        }
    }
    // SAFETY: closes the handle we opened; it is not used afterwards.
    unsafe {
        let _ = FindClose(handle);
    }
    go_on
}

/// Whether an item [`list`] found is a junction, symbolic link or mount point, which a walk through
/// subfolders doesn't go into (they can loop, or lead to the same files twice). Other reparse
/// points, like OneDrive and Dropbox folders whose files are partly in the cloud, hold files of
/// their own and are gone into.
pub(crate) fn is_link(data: &WIN32_FIND_DATAW) -> bool {
    // The tag (in dwReserved0) only means something on a reparse point.
    data.dwFileAttributes & ATTR_REPARSE_POINT != 0 && data.dwReserved0 & TAG_NAME_SURROGATE != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    /// A small tree under the temporary folder, removed afterwards.
    struct Tree(std::path::PathBuf);

    impl Tree {
        fn new(name: &str, files: &[&str]) -> Tree {
            let root = std::env::temp_dir().join(format!("glint-search-test-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            for f in files {
                let p = root.join(f);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                if !f.ends_with('/') {
                    std::fs::write(&p, b"x").unwrap();
                }
            }
            Tree(root)
        }
        fn path(&self) -> String {
            self.0.to_string_lossy().replace('/', "\\")
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn ask(root: &str, query: &str, pause: bool) -> Ask {
        Ask { root: root.to_string(), query: query.to_string(), generation: 1, show_hidden: false, show_system: false, pause, dupes: false, deep: true }
    }

    fn search(root: &str, query: &str) -> (Vec<String>, bool) {
        let (tx, rx) = channel();
        let s = start(ask(root, query, false), Folder::default(), move |b| tx.send(b).is_ok());
        assert!(s.is_ok());
        let mut names = Vec::new();
        loop {
            let b = rx.recv_timeout(Duration::from_secs(20)).expect("the search ends");
            names.extend(b.entries.iter().map(|e| e.target().map(str::to_string).unwrap_or_default()));
            if b.done {
                names.sort();
                return (names, b.capped);
            }
        }
    }

    /// Writes `text` into a file of the tree (made by Tree::new).
    fn write(t: &Tree, name: &str, bytes: &[u8]) {
        std::fs::write(t.0.join(name), bytes).unwrap();
    }

    fn search_in(root: &str, query: &str, deep: bool) -> Vec<String> {
        let (tx, rx) = channel();
        let s = start(Ask { deep, ..ask(root, query, false) }, Folder::default(), move |b| tx.send(b).is_ok());
        assert!(s.is_ok());
        let mut names = Vec::new();
        loop {
            let b = rx.recv_timeout(Duration::from_secs(20)).expect("the search ends");
            names.extend(b.entries.iter().map(|e| folder::file_name(e.target().unwrap_or_default()).to_string()));
            if b.done {
                names.sort();
                return names;
            }
        }
    }

    #[test]
    fn words_in_quotes_are_found_inside_text_files_of_the_kinds_asked_for() {
        let t = Tree::new("inside", &["sub/deep.md", "a.md", "b.txt", "c.md", "pic.png", "hello world.txt", "folder hello/"]);
        write(&t, "a.md", b"# Notes\nSay Hello World to everyone");
        write(&t, "b.txt", b"hello world, in a text file");
        write(&t, "c.md", b"hello, but not the other word");
        write(&t, "pic.png", b"\x89PNG\0\0hello world");
        write(&t, "sub/deep.md", b"hello world down here");
        let root = t.path();
        // In text files only (not the picture, not a file whose NAME has the words, not folders).
        assert_eq!(search_in(&root, "\"hello world\"", true), ["a.md", "b.txt", "deep.md"]);
        // Only .md files; capitals don't matter.
        assert_eq!(search_in(&root, "\"HELLO WORLD\" *.md", true), ["a.md", "deep.md"]);
        // Several kinds: any of them.
        assert_eq!(search_in(&root, "\"hello world\" *.md *.txt", true), ["a.md", "b.txt", "deep.md"]);
        // Without Subfolders: the folder itself only.
        assert_eq!(search_in(&root, "\"hello world\" *.md", false), ["a.md"]);
        // Two phrases: both must be in it.
        assert_eq!(search_in(&root, "\"hello\" \"everyone\"", true), ["a.md"]);
        // A word outside the quotes is for the name.
        assert_eq!(search_in(&root, "\"hello\" deep", true), ["deep.md"]);
        // Named kinds are read whatever is in them (the picture has NUL bytes).
        assert_eq!(search_in(&root, "\"hello world\" *.png", true), ["pic.png"]);
        // A quote still being typed already looks.
        assert_eq!(search_in(&root, "\"hello wor", true), ["a.md", "b.txt", "deep.md"]);
        // Nothing there.
        assert!(search_in(&root, "\"goodbye\"", true).is_empty());
    }

    #[test]
    fn inside_a_file_words_cut_between_pieces_odd_text_and_utf16_are_found() {
        let never = AtomicBool::new(false);
        let d = std::env::temp_dir().join(format!("glint-search-test-pieces-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let p = |n: &str| d.join(n).to_string_lossy().into_owned();
        let w = |s: &str| vec![s.to_string()];
        // The word right across the end of the first piece.
        let mut big = vec![b'a'; CHUNK - 3];
        big.extend_from_slice(b"needle");
        big.extend(vec![b'b'; 1000]);
        std::fs::write(p("big.txt"), &big).unwrap();
        assert!(has_inside(&p("big.txt"), &w("needle"), false, &never));
        assert!(!has_inside(&p("big.txt"), &w("needles"), false, &never));
        // A non-English letter cut in two between pieces.
        let mut uni = vec![b'a'; CHUNK - 1];
        uni.extend_from_slice("Ærlig talt".as_bytes());
        std::fs::write(p("uni.txt"), &uni).unwrap();
        assert!(has_inside(&p("uni.txt"), &w("ærlig talt"), false, &never));
        // Notepad's "Unicode" (UTF-16 with its mark), both byte orders.
        let mut le = vec![0xFF, 0xFE];
        le.extend("Hei Verden".encode_utf16().flat_map(|u| u.to_le_bytes()));
        std::fs::write(p("le.txt"), &le).unwrap();
        assert!(has_inside(&p("le.txt"), &w("hei verden"), false, &never));
        let mut be = vec![0xFE, 0xFF];
        be.extend("Hei Verden".encode_utf16().flat_map(|u| u.to_be_bytes()));
        std::fs::write(p("be.txt"), &be).unwrap();
        assert!(has_inside(&p("be.txt"), &w("verden"), false, &never));
        // UTF-8 with its mark; an empty file; a file that is gone; broken bytes.
        std::fs::write(p("bom.txt"), b"\xEF\xBB\xBFhello").unwrap();
        assert!(has_inside(&p("bom.txt"), &w("hello"), false, &never));
        std::fs::write(p("empty.txt"), b"").unwrap();
        assert!(!has_inside(&p("empty.txt"), &w("x"), false, &never));
        assert!(!has_inside(&p("gone.txt"), &w("x"), false, &never));
        std::fs::write(p("broken.txt"), b"ok \xFF\xFE\xFD then hello").unwrap();
        assert!(has_inside(&p("broken.txt"), &w("hello"), false, &never));
        // Notepad's "ANSI": "café au lait" with é as one byte (where Windows' code page has it so).
        std::fs::write(p("menu.txt"), b"caf\xE9 au lait").unwrap();
        // (Glint's manifest makes its own code page UTF-8: the PC's real one is asked for.)
        let western = ansi_code_page() == 1252;
        if western {
            assert_eq!(ansi_text(b"caf\xE9"), "caf\u{e9}");
            assert!(has_inside(&p("menu.txt"), &w("caf\u{e9}"), false, &never));
        }
        assert!(has_inside(&p("menu.txt"), &w("lait"), false, &never));
        // Even when the UTF-8 that came first was cut at a piece's end.
        let mut late = vec![b'a'; CHUNK + 10];
        late.extend_from_slice(b" caf\xE9");
        std::fs::write(p("late.txt"), &late).unwrap();
        if western {
            assert!(has_inside(&p("late.txt"), &w("caf\u{e9}"), false, &never));
        }
        // A UTF-8 file with one odd byte early on (a log): UTF-8 words further on are still found.
        let mut mixed = b"stray \xE9 byte\n".to_vec();
        mixed.extend(vec![b'a'; CHUNK]);
        mixed.extend_from_slice(" na\u{ef}ve".as_bytes());
        std::fs::write(p("mixed.txt"), &mixed).unwrap();
        assert!(has_inside(&p("mixed.txt"), &w("na\u{ef}ve"), false, &never));
        // A name ending in a dot (from a zip, say).
        std::fs::write(crate::fileops::std_path(&p("notes.")), b"hello").unwrap();
        assert!(has_inside(&p("notes."), &w("hello"), false, &never));
        let _ = std::fs::remove_file(crate::fileops::std_path(&p("notes.")));
        // Cancelled: no answer.
        assert!(!has_inside(&p("big.txt"), &w("needle"), false, &AtomicBool::new(true)));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn finds_matches_in_subfolders_with_their_full_paths() {
        let t = Tree::new("find", &["a/report-2024.pdf", "a/b/report-2023.pdf", "a/b/notes.txt", "top.pdf", "c/"]);
        let root = t.path();
        let (found, capped) = search(&root, "*.pdf");
        assert!(!capped);
        assert_eq!(found, vec![format!("{root}\\a\\b\\report-2023.pdf"), format!("{root}\\a\\report-2024.pdf"), format!("{root}\\top.pdf")]);
        // Several words, in any order; folders are found too.
        let (found, _) = search(&root, "2023 REPORT");
        assert_eq!(found, vec![format!("{root}\\a\\b\\report-2023.pdf")]);
        let (found, _) = search(&root, "b");
        assert_eq!(found, vec![format!("{root}\\a\\b")]);
    }

    #[test]
    fn size_date_minus_and_regex_words_work_in_subfolders() {
        let t = Tree::new("words", &["a/IMG_2024.jpg", "a/b/IMG_12.jpg", "a/b/draft İ 🌉 #1.txt", "a/b/big.bin", "a/cache.tmp"]);
        let root = t.path();
        std::fs::create_dir_all(t.0.join("big folder")).unwrap();
        write(&t, "a/b/big.bin", &vec![0; 3000]);
        write(&t, "a/b/draft İ 🌉 #1.txt", b"hello there");
        assert_eq!(search_in(&root, "size:>2kb", true), ["big.bin"], "files only, deep down too");
        assert_eq!(search_in(&root, "big size:<2kb", true), Vec::<String>::new(), "a folder has no size here");
        assert_eq!(search_in(&root, "BIG", true), ["big folder", "big.bin"]);
        assert_eq!(search_in(&root, "date:today *.jpg", true), ["IMG_12.jpg", "IMG_2024.jpg"]);
        assert_eq!(search_in(&root, "date:<2000", true), Vec::<String>::new());
        assert_eq!(search_in(&root, r"regex:^img_\d{4}\.jpe?g$", true), ["IMG_2024.jpg"]);
        assert_eq!(search_in(&root, "regex:[", true), Vec::<String>::new(), "a broken pattern finds nothing");
        assert_eq!(search_in(&root, "-*.jpg -big", true), ["a", "b", "cache.tmp", "draft İ 🌉 #1.txt"]);
        assert_eq!(search_in(&root, "\"hello\" -cache size:<1kb", true), ["draft İ 🌉 #1.txt"], "with words inside files");
        assert_eq!(search_in(&root, "\"hello\" size:>1kb", true), Vec::<String>::new());
    }

    /// Every batch of a search, until its last.
    fn batches(root: &str, query: &str, show_hidden: bool) -> Vec<Batch> {
        let (tx, rx) = channel();
        let s = start(Ask { show_hidden, ..ask(root, query, false) }, Folder::default(), move |b| tx.send(b).is_ok());
        assert!(s.is_ok());
        let mut all = Vec::new();
        loop {
            let b = rx.recv_timeout(Duration::from_secs(20)).expect("the search ends");
            let done = b.done;
            all.push(b);
            if done {
                return all;
            }
        }
    }

    /// The paths a batch brings, sorted.
    fn paths(entries: &[Entry]) -> Vec<String> {
        let mut v: Vec<String> = entries.iter().map(|e| e.target().map(str::to_string).unwrap_or_default()).collect();
        v.sort();
        v
    }

    /// The results as the list ends up with them (app.rs `take_results`): new ones added, changed
    /// ones put in place of the old, gone ones taken away.
    fn shown_after(batches: &[Batch]) -> Vec<String> {
        let mut shown: Vec<String> = Vec::new();
        for b in batches {
            for e in &b.changed {
                assert!(shown.iter().any(|s| Some(s.as_str()) == e.target()), "changed is only for what is shown");
            }
            shown.retain(|p| !b.gone.contains(p));
            shown.extend(b.entries.iter().map(|e| e.target().map(str::to_string).unwrap()));
        }
        shown.sort();
        shown
    }

    /// A tree of its own with an index of its own (in a cache folder beside it), as a drive has.
    fn indexed_tree(name: &str, files: &[&str]) -> (Tree, searchindex::Place) {
        let t = Tree::new(name, files);
        let cache = std::env::temp_dir().join(format!("glint-search-test-{name}-{}-cache", std::process::id()));
        let _ = std::fs::remove_dir_all(&cache);
        let place = searchindex::Place { root: t.path(), volume: 42, file: crate::settings::search_index_file(&cache, 'T') };
        searchindex::TEST_PLACES.lock().unwrap().push(place.clone());
        (t, place)
    }

    /// Waits for the index file to be there and different from `old` (it is written once the walk's
    /// threads have all stopped, a moment after the last batch).
    fn new_index(place: &searchindex::Place, old: &Option<Vec<u8>>) -> Vec<u8> {
        let start = Instant::now();
        loop {
            let now = std::fs::read(&place.file).ok();
            if now.is_some() && now != *old {
                return now.unwrap();
            }
            assert!(start.elapsed() < Duration::from_secs(10), "the index is written");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Whether the index has an item of that name.
    fn index_has(place: &searchindex::Place, name: &str) -> bool {
        let mut has = false;
        let _ = searchindex::read(place, &AtomicBool::new(false), &mut |_, items| has |= items.iter().any(|it| it.name == name));
        has
    }

    #[test]
    fn a_drive_search_answers_from_its_index_and_then_brings_it_up_to_date() {
        let (t, place) = indexed_tree("index", &["a/report 1.txt", "a/b/report 2.txt", "a/b/c/notes.txt", "report 3.md", "x/İstanbul 🌉 #1 report.txt"]);
        let root = t.path();
        // The first search walks, as before, and leaves an index.
        let first = batches(&root, "report", false);
        assert!(first.iter().all(|b| b.changed.is_empty() && b.gone.is_empty()));
        let walked = shown_after(&first);
        assert_eq!(walked.len(), 4);
        let index = new_index(&place, &None);
        // The next answers from the index at once (its first batch), and the walk finds the same.
        let again = batches(&root, "report", false);
        assert_eq!(paths(&again[0].entries), walked, "the index's answer is what a walk finds");
        assert!(again.iter().skip(1).all(|b| b.entries.is_empty() && b.gone.is_empty()), "nothing new, nothing gone");
        assert_eq!(paths(&again.iter().flat_map(|b| b.changed.clone()).collect::<Vec<_>>()), walked, "each one as the walk saw it");
        assert_eq!(shown_after(&again), walked);
        // Other words from the same index: the same as a walk.
        for query in ["*.txt", "notes", "size:<1kb -notes", "regex:^report\\s\\d"] {
            let b = batches(&root, query, false);
            assert_eq!(paths(&b[0].entries), shown_after(&b), "{query}");
        }
        // A file deleted and one made since: the index's answer has the old state, the walk fixes it.
        std::fs::remove_file(t.0.join("a/b/report 2.txt")).unwrap();
        std::fs::write(t.0.join("a/b/c/report 4.txt"), b"x").unwrap();
        let later = batches(&root, "report", false);
        assert_eq!(paths(&later[0].entries), walked, "the old state first");
        let now = shown_after(&later);
        assert!(!now.contains(&format!("{root}\\a\\b\\report 2.txt")), "deleted: gone");
        assert!(now.contains(&format!("{root}\\a\\b\\c\\report 4.txt")), "new: there");
        assert_eq!(now.len(), 4);
        assert_eq!(later.last().unwrap().gone, [format!("{root}\\a\\b\\report 2.txt")]);
        // And the index has caught up: the next answer is right at once.
        let start = Instant::now();
        while !index_has(&place, "report 4.txt") {
            assert!(start.elapsed() < Duration::from_secs(10), "the index is written");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_ne!(std::fs::read(&place.file).ok(), Some(index));
        let next = batches(&root, "report", false);
        assert_eq!(paths(&next[0].entries), now);
        assert!(next.iter().all(|b| b.entries.is_empty() || std::ptr::eq(b, &next[0])) && next.iter().all(|b| b.gone.is_empty()));
        // Words in quotes read the files themselves: no answer from the index.
        let inside = batches(&root, "\"x\" report", false);
        assert!(inside.iter().all(|b| b.changed.is_empty()));
        assert_eq!(shown_after(&inside).len(), 4);
        let _ = std::fs::remove_dir_all(place.file.parent().unwrap());
    }

    /// What the index gave and the walk didn't find: all gone after a walk that got everywhere;
    /// after one that stopped at LIMIT, only what isn't on the disk any more.
    #[test]
    fn index_results_not_found_again_go_when_they_are_gone() {
        let t = Tree::new("gone-since", &["a/still.txt"]);
        let root = t.path();
        let (still, deleted) = (format!("{root}\\a\\still.txt"), format!("{root}\\a\\deleted.txt"));
        let left: HashSet<String> = [still.clone(), deleted.clone()].into();
        let mut all = gone_since(left.clone(), false, &AtomicBool::new(false));
        all.sort();
        assert_eq!(all, [deleted.clone(), still.clone()]);
        assert_eq!(gone_since(left.clone(), true, &AtomicBool::new(false)), [deleted.clone()]);
        // Stopped (the search isn't wanted any more): nothing is looked at.
        assert!(gone_since(left, true, &AtomicBool::new(true)).is_empty());
    }

    #[test]
    fn a_search_stopped_halfway_leaves_the_old_index() {
        let (t, place) = indexed_tree("index-stop", &["a/1.txt", "a/2.txt", "b/3.txt"]);
        let root = t.path();
        batches(&root, "txt", false);
        let index = new_index(&place, &None);
        std::fs::write(t.0.join("b/4.txt"), b"x").unwrap();
        // The window takes nothing more after the index's answer: the walk stops.
        let s = start(ask(&root, "txt", false), Folder::default(), |_| false);
        assert!(s.is_ok());
        // Cancelled at once (typing more, leaving the folder).
        drop(start(ask(&root, "1", false), Folder::default(), |_| true).ok());
        // Cancelled once the walk is under way and its new index has started: the index's answer
        // comes, the search is dropped, and only then does the walk go on (and stop).
        let (tx, rx) = channel();
        let (go, wait_go) = channel::<()>();
        let mut answered = false;
        let s = start(ask(&root, "txt", false), Folder::default(), move |b| {
            let sent = tx.send(b).is_ok();
            if !answered {
                answered = true;
                let _ = wait_go.recv_timeout(Duration::from_secs(5));
            }
            sent
        });
        let answer = rx.recv_timeout(Duration::from_secs(10)).expect("the index answers");
        assert_eq!(answer.entries.len(), 3, "the index's answer");
        drop(s);
        let _ = go.send(());
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(std::fs::read(&place.file).unwrap(), index, "the old index is still there, whole");
        let names = || -> Vec<String> { std::fs::read_dir(place.file.parent().unwrap()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect() };
        // On a busy PC the walk may take longer to stop and clear up.
        let until = Instant::now() + Duration::from_secs(10);
        while names() != ["search-index-T.dat"] && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(names(), ["search-index-T.dat"], "no half-written file left");
        let _ = std::fs::remove_dir_all(place.file.parent().unwrap());
    }

    #[test]
    fn hidden_items_from_the_index_only_when_hidden_files_show() {
        let (t, place) = indexed_tree("index-hidden", &["Secret/report a.txt", "report b.txt"]);
        let root = t.path();
        let hide = |p: &std::path::Path| {
            let w = folder::wide_path(&p.to_string_lossy().replace('/', "\\"));
            // SAFETY: `w` is NUL-terminated and outlives the call.
            unsafe { windows::Win32::Storage::FileSystem::SetFileAttributesW(PCWSTR(w.as_ptr()), windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN) }.unwrap();
        };
        hide(&t.0.join("Secret"));
        // Indexed with hidden files shown: the hidden folder's items are in it.
        batches(&root, "report", true);
        new_index(&place, &None);
        let hidden_off = batches(&root, "report", false);
        assert_eq!(paths(&hidden_off[0].entries), [format!("{root}\\report b.txt")], "nothing from inside a hidden folder");
        assert_eq!(shown_after(&hidden_off), [format!("{root}\\report b.txt")]);
        let _ = std::fs::remove_dir_all(place.file.parent().unwrap());
    }

    #[test]
    fn a_cancelled_search_stops() {
        let t = Tree::new("cancel", &["x/1.txt", "x/2.txt"]);
        let (tx, rx) = channel();
        let s = start(ask(&t.path(), "txt", true), Folder::default(), move |b| tx.send(b).is_ok()).ok().unwrap();
        drop(s); // cancelled while it waits for typing to pause
        assert!(rx.recv_timeout(Duration::from_secs(2)).is_err(), "nothing comes after cancelling");
    }

    #[test]
    fn finds_everything_in_many_folders_once() {
        let mut files = Vec::new();
        for a in 0..12 {
            for b in 0..6 {
                for c in 0..5 {
                    files.push(format!("d{a}/e{b}/hit-{c}.log"));
                }
                files.push(format!("d{a}/e{b}/miss.txt"));
            }
        }
        let refs: Vec<&str> = files.iter().map(String::as_str).collect();
        let t = Tree::new("many", &refs);
        let root = t.path();
        let (found, capped) = search(&root, "*.log");
        assert!(!capped);
        let mut want: Vec<String> = files.iter().filter(|f| f.ends_with(".log")).map(|f| format!("{root}\\{}", f.replace('/', "\\"))).collect();
        want.sort();
        assert_eq!(found, want);
    }

    /// Which texts only narrow an earlier one down, so its results have all of theirs.
    #[test]
    fn a_text_narrows_another_when_it_has_all_its_words_in_it() {
        for (old, new) in [("rep", "report"), ("rep", "rep"), ("rep", " REPORT "), ("a", "b a"), ("rep 20", "2024 report"), ("port", "report"), ("a a", "a"), ("\u{c6}r", "\u{e6}rlig"), ("a", "a-b"), ("-", "x")] {
            let is = !old.starts_with('-');
            assert_eq!(narrows(old, new), is, "{old:?}, then {new:?}");
            // And it is so: every name the new text finds, the old one finds.
            let (old_rule, new_rule) = (NameFilter::new(old), NameFilter::new(new));
            for name in ["report 2024.txt", "a-b.txt", "\u{e6}rlig talt", "b", "rep", "2024", "ba", "airport"] {
                assert!(!is || !new_rule.keeps(name, String::new) || old_rule.keeps(name, String::new), "{name}: {old:?}, then {new:?}");
            }
        }
        for (old, new) in [
            ("report", "rep"),
            ("rep", "re port"),
            ("rep", "xyz"),
            ("", "a"),
            ("rep", ""),
            ("rep", "rep*"),
            ("*rep", "*rep"),
            ("rep", "report?"),
            ("rep", "rep -draft"),
            ("rep -dra", "rep -draft"),
            ("rep", "rep size:>1mb"),
            ("tag:re", "tag:red"),
            ("rep", "regex:rep"),
            ("rep", "\"rep\""),
            ("\"rep", "\"report"),
        ] {
            assert!(!narrows(old, new), "{old:?}, then {new:?}");
        }
    }

    /// When a search can go on with a narrower text, and when the disk has to be gone through again.
    #[test]
    fn a_search_is_only_narrowed_while_it_is_good() {
        let with = |change: &dyn Fn(&mut Search)| {
            let mut s = test_search("C:\\x");
            (s.query, s.walked) = ("rep".into(), "rep".into());
            change(&mut s);
            s
        };
        let narrow = |s: &mut Search| s.narrow("report", "C:\\x", true, (false, false));
        let mut s = with(&|_| {});
        assert!(narrow(&mut s));
        assert_eq!((s.query.as_str(), s.walked.as_str()), ("report", "rep"), "the list says what is typed now");
        assert!(s.narrow("rep", "C:\\x", true, (false, false)), "back to the text it walks by");
        assert_eq!(s.query, "rep");
        assert!(!s.narrow("re", "C:\\x", true, (false, false)), "wider than that");
        assert_eq!(s.query, "rep");
        assert!(narrow(&mut with(&|s| s.done = true)), "done: its results are all there");
        assert!(!narrow(&mut with(&|s| s.capped = true)));
        assert!(!narrow(&mut with(&|s| s.begun.store(false, Ordering::SeqCst))), "still waits for the typing to pause");
        assert!(!narrow(&mut with(&|s| s.cancel())));
        assert!(!narrow(&mut with(&|s| s.started = Instant::now().checked_sub(GOOD_FOR).unwrap())), "too old");
        assert!(!narrow(&mut with(&|s| s.dupes = Some(Default::default()))));
        // Asked elsewhere, or otherwise.
        assert!(!s.narrow("report", "C:\\y", true, (false, false)));
        assert!(!s.narrow("report", "C:\\x", false, (false, false)));
        assert!(!s.narrow("report", "C:\\x", true, (true, false)));
        assert!(!s.narrow("report", "C:\\x", true, (false, true)));
    }

    /// Any number of threads, on one drive or several, finds each item once: exactly those that going
    /// through the folders one by one finds.
    #[test]
    fn any_number_of_threads_finds_the_same() {
        let mut files: Vec<String> = (0..400).map(|i| format!("a/{}/{}/{}/hit {i}.log", i % 3, i % 11, i % 37)).collect();
        files.extend((0..40).map(|i| format!("b/{}hit {i}.txt", "deeper/".repeat(i % 20))));
        files.extend((0..40).map(|i| format!("c/miss {i}.txt")));
        let t = Tree::new("threads", &files.iter().map(String::as_str).collect::<Vec<_>>());
        fn plainly(dir: &std::path::Path, found: &mut Vec<String>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                if e.file_name().to_string_lossy().contains("hit") {
                    found.push(e.path().to_string_lossy().into_owned());
                }
                if e.file_type().unwrap().is_dir() {
                    plainly(&e.path(), found);
                }
            }
        }
        let mut want = Vec::new();
        plainly(&t.0, &mut want);
        want.sort();
        assert_eq!(want.len(), 440);
        let root = t.path();
        let apart = |n: usize| ["a", "b", "c"].iter().map(|d| (vec![format!("{root}\\{d}")], n)).collect::<Vec<Group>>();
        for groups in [vec![(vec![root.clone()], 1)], vec![(vec![root.clone()], 2)], vec![(vec![root.clone()], 8)], vec![(vec![root.clone()], 8)], apart(1), apart(2), apart(8)] {
            let said = format!("{groups:?}");
            let mut got = Vec::new();
            let end = walk(groups, &NameFilter::new("hit"), false, false, true, None, &Arc::default(), &mut |e| {
                got.extend(e.and_then(|e| e.target().map(str::to_string)));
                true
            });
            got.sort();
            assert_eq!(end, Some(false), "{said}");
            assert!(got == want, "{said}: {} found, not {}", got.len(), want.len());
        }
        // Not wanted any more: it stops, whichever group is at work.
        assert_eq!(walk(apart(4), &NameFilter::new("hit"), false, false, true, None, &Arc::default(), &mut |_| false), None);
        assert_eq!(walk(apart(4), &NameFilter::new("hit"), false, false, true, None, &Arc::new(AtomicBool::new(true)), &mut |_| true), None);
    }

    /// Network paths and letters without a drive count as slow, whatever was known about a letter.
    #[test]
    fn a_drive_nobody_knows_gets_few_threads() {
        assert_eq!(threads_for("\\\\server\\share\\x", 1), 1);
        assert_eq!(threads_for("", 2), 2);
        assert_eq!(groups_of(vec!["\\\\a\\b".into(), "\\\\c\\d".into()]), [(vec!["\\\\a\\b".to_string()], SLOW_THREADS), (vec!["\\\\c\\d".to_string()], SLOW_THREADS)]);
        QUICK.lock().unwrap()[25] = Some(true);
        assert!((2..=MAX_QUICK_THREADS).contains(&threads_for("z:\\x", 1)));
        forget_drives(&['z', '?']);
        assert_eq!(QUICK.lock().unwrap()[25], None);
    }

    /// How long a search of a big tree takes (not run by default): GLINT_SEARCH_BENCH=folder.
    #[test]
    #[ignore]
    fn timing_of_a_big_tree() {
        let Ok(root) = std::env::var("GLINT_SEARCH_BENCH") else { return };
        // (The first round may have to read the disk; the later ones find the folders in memory.)
        for round in 1..=4 {
            for query in ["*.txt", "zzz-nothing"] {
                let t = Instant::now();
                let (found, capped) = search(&root, query);
                eprintln!("round {round}: search {query:?}: {} found (capped {capped}) in {:?}", found.len(), t.elapsed());
            }
        }
    }

    #[test]
    fn capitals_accents_and_wildcards_find_the_same_names() {
        if !odd_names_work(&std::env::temp_dir()) {
            return;
        }
        let t = Tree::new("odd", &["\u{c9}T\u{c9} Photo.JPG", "sub/\u{e9}t\u{e9}2.jpg", "sub/[1] draft.txt", "sub/a+b.txt", "sub/emoji \u{1f600}.txt", "sub/x.TXT"]);
        let root = t.path();
        let names = |q: &str| search(&root, q).0.into_iter().map(|p| p[root.len() + 1..].to_string()).collect::<Vec<_>>();
        // Capitals and accents: the same letter in either case, but an accent is not left out.
        assert_eq!(names("\u{e9}t\u{e9}").len(), 2);
        assert_eq!(names("\u{c9}T\u{c9}*.jpg").len(), 2);
        assert!(names("ete").is_empty());
        // `?` is one character, an emoji too; [ ] and + are plain letters.
        assert_eq!(names("emoji ?.txt"), ["sub\\emoji \u{1f600}.txt"]);
        assert_eq!(names("[1]*"), ["sub\\[1] draft.txt"]);
        assert_eq!(names("[1"), ["sub\\[1] draft.txt"]);
        assert_eq!(names("a+b"), ["sub\\a+b.txt"]);
        assert_eq!(names("*.TXT").len(), 4);
        // Everything, and nothing.
        assert_eq!(names("*").len(), 7, "files and the folder");
        assert!(names("*.nothing").is_empty());
        assert!(names("?????????????????????????????????????????").is_empty());
    }

    #[test]
    fn a_missing_root_ends_the_search_with_nothing() {
        let t = Tree::new("noroot", &["a.txt"]);
        let (found, capped) = search(&format!("{}\\nope", t.path()), "*");
        assert!(found.is_empty() && !capped);
        // A file as the root too.
        let (found, _) = search(&format!("{}\\a.txt", t.path()), "*");
        assert!(found.is_empty());
        // The duplicate finder on a missing folder ends with an empty summary.
        let (tx, rx) = channel();
        let ask = Ask { dupes: true, ..ask(&format!("{}\\nope", t.path()), "", false) };
        let _s = start(ask, Folder::default(), move |b| tx.send(b).is_ok()).ok().unwrap();
        let b = rx.recv_timeout(Duration::from_secs(20)).expect("it ends");
        assert!(b.done && b.entries.is_empty() && !b.capped);
        assert_eq!(b.summary.map(|s| s.groups), Some(0));
    }

    #[test]
    fn a_search_cancelled_in_the_middle_sends_no_more() {
        let files: Vec<String> = (0..60).map(|i| format!("d{}/hit{i}.log", i % 20)).collect();
        let refs: Vec<&str> = files.iter().map(String::as_str).collect();
        let t = Tree::new("cancelmid", &refs);
        let (tx, rx) = channel();
        let s = start(ask(&t.path(), "*.log", false), Folder::default(), move |b| tx.send(b).is_ok()).ok().unwrap();
        s.cancel();
        // Whatever was in flight arrives; then it ends without ever saying "done" twice.
        let mut dones = 0;
        while let Ok(b) = rx.recv_timeout(Duration::from_millis(300)) {
            dones += usize::from(b.done);
        }
        assert!(dones <= 1);
        // Cancelling twice, and dropping, is fine.
        s.cancel();
        drop(s);
    }

    #[test]
    fn files_deleted_while_it_searches_are_not_a_problem() {
        let files: Vec<String> = (0..40).map(|i| format!("d{}/e{}/hit{i}.log", i % 8, i % 5)).collect();
        let refs: Vec<&str> = files.iter().map(String::as_str).collect();
        let t = Tree::new("deleted", &refs);
        let root = t.0.clone();
        let (tx, rx) = channel();
        let mut first = true;
        let s = start(ask(&t.path(), "*.log", false), Folder::default(), move |b| {
            // The first news arrives: half the tree goes away under the search.
            if std::mem::take(&mut first) {
                for i in 0..4 {
                    let _ = std::fs::remove_dir_all(root.join(format!("d{i}")));
                }
            }
            tx.send(b).is_ok()
        });
        assert!(s.is_ok());
        let mut done = false;
        while !done {
            let b = rx.recv_timeout(Duration::from_secs(20)).expect("the search ends");
            done = b.done;
        }
    }

    #[test]
    fn the_duplicate_search_sends_numbered_sets_and_a_summary() {
        let t = Tree::new("dupset", &["a/1.txt", "b/2.txt", "c/3.txt"]);
        let (tx, rx) = channel();
        let ask = Ask { dupes: true, ..ask(&t.path(), "", false) };
        let s = start(ask, Folder::default(), move |b| tx.send(b).is_ok()).ok().unwrap();
        assert!(s.is_dupes());
        let mut entries = Vec::new();
        let summary;
        loop {
            let b = rx.recv_timeout(Duration::from_secs(20)).expect("it ends");
            entries.extend(b.entries);
            if b.done {
                assert!(!b.capped, "three files are not a cap");
                summary = b.summary;
                break;
            }
        }
        // (Every test file holds the same "x".)
        let summary = summary.expect("a summary at the end");
        assert_eq!((summary.groups, summary.files, summary.smallest_compared), (1, 3, 0));
        assert_eq!(entries.len(), 3);
        assert!(entries.iter().all(|e| e.free() == 1), "numbered by set");
    }
}
