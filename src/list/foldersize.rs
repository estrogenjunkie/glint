//! Folder sizes, worked out in the background: the Size column of a folder shows the total of
//! everything inside it, like the Properties window does, instead of nothing.
//! - Every file counts, hidden or not (it takes up the disk all the same).
//! - Junctions and symbolic links are never followed (they can loop, or count the same files
//!   twice).
//! - Folders that can't be read (no permission) count as empty.
//!
//! A [`Sizer`] works through the folders on screen and sends each total as soon as it has it. On a
//! solid-state drive several threads do it together, also on one big folder; on a spinning disk (or
//! when Windows can't say) it is one, as more would only make its arm go back and forth. The
//! folders take turns, so a huge one doesn't hold up the small ones after it. The threads end with
//! the work. Totals are remembered for a minute, those of the folders right inside a sized one too,
//! so going into it, or back to it, shows its sizes at once; a file job that changes a folder makes
//! it forget that folder (and the ones above it, which hold it).

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows::Win32::Storage::FileSystem::WIN32_FIND_DATAW;

use crate::{folder, search, shell};

/// How long a total is trusted. Files change behind Glint's back too, so not forever.
const KEEP_FOR: Duration = Duration::from_secs(60);
/// Totals remembered at most (about 100 bytes each).
const MAX_KEPT: usize = 4_096;
/// A folder on screen has this many folders in it listed before it is the next one's turn.
const TURN: usize = 64;
/// Folders waiting to be listed, at most (about 150 bytes each), before the one whose turn it is
/// keeps its turn until it is done.
const MAX_WAITING: usize = 20_000;
/// How long a drive being ejected waits for the threads to let go of it.
const EJECT_WAIT: Duration = Duration::from_millis(500);

const ATTR_DIRECTORY: u32 = 0x10;

/// The total size of everything inside `dir` (all subfolders; junctions and symbolic links not
/// followed; every file counted, hidden or not), or None if cancelled.
pub fn size_of(dir: &str, cancel: &AtomicBool) -> Option<u64> {
    // Deep first, so only the folders beside the ones on the way down wait in the list.
    let mut folders = vec![dir.to_string()];
    let mut total = 0u64;
    while let Some(dir) = folders.pop() {
        total = total.saturating_add(files_in(&dir, &mut folders, cancel)?);
    }
    Some(total)
}

/// The size of the files right in `dir`, whose folders go to `folders` (full paths; no junctions or
/// symbolic links). None if cancelled.
fn files_in(dir: &str, folders: &mut Vec<String>, cancel: &AtomicBool) -> Option<u64> {
    let mut total = 0u64;
    let listed = search::list(dir, cancel, &mut |data: &WIN32_FIND_DATAW| {
        let attrs = data.dwFileAttributes;
        if attrs & ATTR_DIRECTORY == 0 {
            total = total.saturating_add(((data.nFileSizeHigh as u64) << 32) | data.nFileSizeLow as u64);
            return true;
        }
        if search::is_link(data) {
            return true;
        }
        let len = data.cFileName.iter().position(|&c| c == 0).unwrap_or(data.cFileName.len());
        let name = &data.cFileName[..len];
        if name != [b'.' as u16] && name != [b'.' as u16, b'.' as u16] {
            folders.push(folder::join(dir, &String::from_utf16_lossy(name)));
        }
        true
    });
    listed.then_some(total)
}

/// Where a result goes: (the asker's key, the folder, its total). Returns false when the results
/// aren't wanted any more.
type Results = Box<dyn FnMut(u64, String, u64) -> bool + Send>;

/// One ask: the folders to size, and where the totals go.
struct Job {
    key: u64,
    dirs: Vec<String>,
    send: Results,
    cancel: Arc<AtomicBool>,
}

/// A remembered total.
struct Total {
    bytes: u64,
    at: Instant,
    /// Nobody asked for it: it came along with the folder it is in, and is the first to go when
    /// there are too many.
    along: bool,
}

/// Totals already worked out, by lower-case path.
#[derive(Default)]
struct Kept {
    totals: HashMap<String, Total>,
    /// When the ones too old were last taken out to make room for some that came along.
    tidied: Option<Instant>,
}

impl Kept {
    fn get(&self, key: &str) -> Option<u64> {
        self.totals.get(key).filter(|t| t.at.elapsed() < KEEP_FOR).map(|t| t.bytes)
    }

    fn put(&mut self, key: String, bytes: u64) {
        if self.totals.len() >= MAX_KEPT && !self.totals.contains_key(&key) {
            self.totals.retain(|_, t| t.at.elapsed() < KEEP_FOR);
            // Still full: the oldest goes. (A walk through 4,096 items, only now and then.)
            if self.totals.len() >= MAX_KEPT {
                if let Some(oldest) = self.totals.iter().min_by_key(|(_, t)| (!t.along, t.at)).map(|(k, _)| k.clone()) {
                    self.totals.remove(&oldest);
                }
            }
        }
        self.totals.insert(key, Total { bytes, at: Instant::now(), along: false });
    }

    /// The totals of the folders right inside one that was sized: as many as there is room for.
    fn put_along(&mut self, inside: Vec<(String, u64)>) {
        let now = Instant::now();
        // (Not each time, as it goes through all of them.)
        if self.totals.len() + inside.len() > MAX_KEPT && self.tidied.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
            self.totals.retain(|_, t| t.at.elapsed() < KEEP_FOR);
            self.tidied = Some(now);
        }
        for (key, bytes) in inside {
            if let Some(t) = self.totals.get_mut(&key) {
                (t.bytes, t.at) = (bytes, now);
            } else if self.totals.len() < MAX_KEPT {
                self.totals.insert(key, Total { bytes, at: now, along: true });
            }
        }
    }
}

/// What the Sizer and its threads share.
#[derive(Default)]
struct Shared {
    kept: Mutex<Kept>,
    /// Goes up with every `forget`, so a total worked out while a folder changed isn't kept.
    changes: AtomicU64,
}

impl Shared {
    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The ask under way.
struct Running {
    cancel: Arc<AtomicBool>,
    /// Its threads have ended (and let go of the drive).
    ended: Arc<AtomicBool>,
}

/// Sets a flag when dropped (the thread has ended, however it ended).
struct SetOnDrop(Arc<AtomicBool>);

impl Drop for SetOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Works out folder sizes in the background (see the top of this file). Dropping it stops the work.
#[derive(Default)]
pub struct Sizer {
    shared: Arc<Shared>,
    /// The last ask, to cancel it when a new one comes.
    current: Option<Running>,
}

impl Sizer {
    /// Sizes `dirs`, sending each total to `send` (on a thread of the Sizer's, one at a time) as
    /// it's done; totals remembered from earlier come first, at once. Replaces (cancels) any earlier
    /// ask. `key` comes back with every result, to tell them from an older ask's.
    pub fn ask(&mut self, key: u64, dirs: Vec<String>, send: impl FnMut(u64, String, u64) -> bool + Send + 'static) {
        self.cancel();
        let running = Running { cancel: Arc::default(), ended: Arc::default() };
        let job = Job { key, dirs, send: Box::new(send), cancel: running.cancel.clone() };
        let (shared, ended) = (self.shared.clone(), SetOnDrop(running.ended.clone()));
        // (No thread to be had: folders just show no size.)
        if shell::quiet_background("folder sizes", move || {
            let _ended = ended;
            work(&shared, job, |dir| search::threads_for(dir, 1));
        }) {
            self.current = Some(running);
        }
    }

    /// A remembered total for `dir`, if there is one still fresh.
    pub fn known(&self, dir: &str) -> Option<u64> {
        self.shared.kept().get(&dir.to_lowercase())
    }

    /// Forgets the totals of `path`, everything under it and everything above it (a file job
    /// changed something there, and a folder's total holds its subfolders').
    pub fn forget(&self, path: &str) {
        let path = path.trim_end_matches('\\').to_lowercase();
        self.shared.changes.fetch_add(1, Ordering::SeqCst);
        let inside = |outer: &str, inner: &str| {
            let outer = outer.trim_end_matches('\\');
            inner.len() > outer.len() && inner.starts_with(outer) && inner.as_bytes()[outer.len()] == b'\\'
        };
        self.shared.kept().totals.retain(|k, _| {
            let k = k.trim_end_matches('\\');
            !(k == path || inside(&path, k) || inside(k, &path))
        });
    }

    /// Stops the ask under way (its threads notice before their next item).
    pub fn cancel(&mut self) {
        if let Some(r) = &self.current {
            r.cancel.store(true, Ordering::SeqCst);
        }
    }

    /// Stops the ask under way and waits a moment for its threads to let go of the drive, which is
    /// about to be ejected (Windows says it is in use otherwise).
    pub fn let_go(&mut self) {
        self.cancel();
        let until = Instant::now() + EJECT_WAIT;
        while self.current.as_ref().is_some_and(|r| !r.ended.load(Ordering::SeqCst)) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

impl Drop for Sizer {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Goes through one ask: remembered totals first, then the rest, with as many threads as `threads`
/// says for the first folder left (they are all on one drive). Returns when all of them have ended.
fn work(shared: &Shared, mut job: Job, threads: impl FnOnce(&str) -> usize) {
    let mut left = Vec::new();
    for dir in std::mem::take(&mut job.dirs) {
        let known = shared.kept().get(&dir.to_lowercase());
        match known {
            Some(bytes) => {
                if job.cancel.load(Ordering::SeqCst) || !(job.send)(job.key, dir, bytes) {
                    return;
                }
            }
            None => left.push(dir),
        }
    }
    let threads = match left.first() {
        Some(first) if !job.cancel.load(Ordering::SeqCst) => threads(first),
        _ => return,
    };
    let walk = Walk {
        shared,
        key: job.key,
        cancel: &job.cancel,
        send: Mutex::new(job.send),
        todo: Mutex::new(Todo { fresh: left.into_iter(), begun: 0, open: HashMap::new(), now: VecDeque::new(), later: VecDeque::new(), waiting: 0 }),
        ring: Condvar::new(),
    };
    std::thread::scope(|s| {
        for _ in 1..threads {
            // (One that can't be had: the others do its part.)
            let _ = std::thread::Builder::new().name("folder sizes".into()).spawn_scoped(s, || {
                shell::quiet_thread();
                walk.work();
            });
        }
        walk.work();
    });
}

/// One of the folders asked for, while it is being added up.
struct Sizing {
    dir: String,
    total: u64,
    /// The folders in it still to be listed: their paths, and which of `inside` each is (in).
    waiting: Vec<(String, Option<usize>)>,
    /// How many of its folders are being listed right now.
    listing: usize,
    /// How many were listed since its turn began.
    turn: usize,
    /// Its own listing has come in.
    begun: bool,
    /// The folders right inside it, with their totals so far.
    inside: Vec<(String, u64)>,
    /// `Shared::changes` when it was begun.
    changes: u64,
}

/// What is still to do.
struct Todo {
    /// The folders asked for that nobody has begun with.
    fresh: std::vec::IntoIter<String>,
    /// How many were begun (the number the next one gets).
    begun: usize,
    /// The ones begun and not done, by their number.
    open: HashMap<usize, Sizing>,
    /// Those whose turn it is, and those that had one: they go on after the fresh ones.
    now: VecDeque<usize>,
    later: VecDeque<usize>,
    /// Folders waiting in all the open ones.
    waiting: usize,
}

impl Todo {
    fn has_waiting(&self, id: &usize) -> bool {
        self.open.get(id).is_some_and(|f| !f.waiting.is_empty())
    }

    /// The next folder to list: the number of the one asked for that it belongs to, its path, and
    /// which of that one's `inside` it is (in). None when there is nothing to list right now.
    fn next(&mut self, changes: &AtomicU64) -> Option<(usize, String, Option<usize>)> {
        loop {
            // (Those without anything waiting have a folder being listed, so there are no more of
            // them to skip than there are threads.)
            if let Some(at) = self.now.iter().position(|id| self.has_waiting(id)) {
                let id = self.now[at];
                let others = self.fresh.len() > 0 || !self.later.is_empty();
                let room = self.waiting < MAX_WAITING;
                let f = self.open.get_mut(&id)?;
                if f.turn >= TURN && others && room {
                    f.turn = 0;
                    self.now.remove(at);
                    self.later.push_back(id);
                } else {
                    let (dir, part) = f.waiting.pop()?;
                    f.turn += 1;
                    f.listing += 1;
                    self.waiting -= 1;
                    return Some((id, dir, part));
                }
            }
            if self.now.iter().any(|id| self.has_waiting(id)) {
                continue;
            }
            if let Some(dir) = self.fresh.next() {
                let waiting = vec![(dir.clone(), None)];
                self.open.insert(self.begun, Sizing { dir, total: 0, waiting, listing: 0, turn: 0, begun: false, inside: Vec::new(), changes: changes.load(Ordering::SeqCst) });
                self.now.push_back(self.begun);
                self.begun += 1;
                self.waiting += 1;
                continue;
            }
            let at = self.later.iter().position(|id| self.has_waiting(id))?;
            let id = self.later.remove(at)?;
            self.now.push_back(id);
        }
    }

    /// A folder of `id` was listed: `bytes` in its files, and `folders`. Gives the folder asked for
    /// back when that was the last of it.
    fn listed(&mut self, id: usize, part: Option<usize>, bytes: u64, folders: Vec<String>) -> Option<Sizing> {
        let f = self.open.get_mut(&id)?;
        f.listing -= 1;
        f.total = f.total.saturating_add(bytes);
        if let Some((_, total)) = part.and_then(|p| f.inside.get_mut(p)) {
            *total = total.saturating_add(bytes);
        }
        self.waiting += folders.len();
        let itself = !std::mem::replace(&mut f.begun, true);
        if itself && folders.len() <= MAX_KEPT {
            f.inside = folders.iter().map(|d| (d.clone(), 0)).collect();
            f.waiting.extend(folders.into_iter().enumerate().map(|(i, d)| (d, Some(i))));
        } else {
            f.waiting.extend(folders.into_iter().map(|d| (d, part)));
        }
        if f.listing > 0 || !f.waiting.is_empty() {
            return None;
        }
        self.now.retain(|n| *n != id);
        self.later.retain(|n| *n != id);
        self.open.remove(&id)
    }
}

/// One ask as its threads go through it.
struct Walk<'a> {
    shared: &'a Shared,
    key: u64,
    cancel: &'a AtomicBool,
    send: Mutex<Results>,
    todo: Mutex<Todo>,
    /// Rung when there are more folders to list, and when all is done.
    ring: Condvar,
}

impl Walk<'_> {
    /// One thread's part: lists folders until there are none left, or it is cancelled.
    fn work(&self) {
        while let Some((id, dir, part)) = self.take() {
            let mut folders = Vec::new();
            let Some(bytes) = files_in(&dir, &mut folders, self.cancel) else { return };
            let more = folders.len();
            let mut todo = self.todo.lock().unwrap_or_else(|e| e.into_inner());
            let done = todo.listed(id, part, bytes, folders);
            let over = todo.open.is_empty() && todo.fresh.len() == 0;
            drop(todo);
            // (This thread takes one of them itself.)
            if more > 1 || over {
                self.ring.notify_all();
            }
            if let Some(f) = done {
                self.finish(f);
            }
        }
    }

    /// The next folder to list, waiting for one while other threads may still find some. None when
    /// everything is done, or it was cancelled.
    fn take(&self) -> Option<(usize, String, Option<usize>)> {
        let mut todo = self.todo.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if self.cancel.load(Ordering::SeqCst) {
                return None;
            }
            if let Some(next) = todo.next(&self.shared.changes) {
                return Some(next);
            }
            if todo.open.is_empty() {
                return None;
            }
            // (The time limit is only so that a thread with nothing to do notices cancelling.)
            todo = self.ring.wait_timeout(todo, Duration::from_millis(30)).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// One of the folders asked for is added up: remembered (unless something changed meanwhile),
    /// and sent.
    fn finish(&self, f: Sizing) {
        let key = f.dir.to_lowercase();
        let inside: Vec<(String, u64)> = f.inside.into_iter().map(|(d, bytes)| (d.to_lowercase(), bytes)).collect();
        {
            // (Looked at with the lock held: a `forget` from now on finds what is put here.)
            let mut kept = self.shared.kept();
            if self.shared.changes.load(Ordering::SeqCst) == f.changes {
                kept.put(key, f.total);
                kept.put_along(inside);
            }
        }
        let mut send = self.send.lock().unwrap_or_else(|e| e.into_inner());
        if self.cancel.load(Ordering::SeqCst) || !send(self.key, f.dir, f.total) {
            self.cancel.store(true, Ordering::SeqCst); // not wanted any more: the other threads stop too
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    /// A small tree under the temporary folder, removed afterwards: (path, bytes) pairs.
    struct Tree(std::path::PathBuf);

    impl Tree {
        fn new(name: &str, files: &[(&str, usize)]) -> Tree {
            let root = std::env::temp_dir().join(format!("glint-size-test-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            for (f, n) in files {
                let p = root.join(f);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(&p, vec![7u8; *n]).unwrap();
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

    #[test]
    fn counts_everything_in_all_subfolders() {
        let t = Tree::new("sum", &[("a.bin", 100), ("x/b.bin", 2_000), ("x/y/z/c.bin", 30_000), ("w/empty.bin", 0)]);
        let never = AtomicBool::new(false);
        assert_eq!(size_of(&t.path(), &never), Some(32_100));
        assert_eq!(size_of(&format!("{}\\x", t.path()), &never), Some(32_000));
        // A folder that isn't there is just empty.
        assert_eq!(size_of(&format!("{}\\nope", t.path()), &never), Some(0));
        let cancelled = AtomicBool::new(true);
        assert_eq!(size_of(&t.path(), &cancelled), None);
    }

    #[test]
    fn the_sizer_sends_each_total_and_remembers_them() {
        let t = Tree::new("sizer", &[("a/1.bin", 10), ("b/2.bin", 20), ("b/c/3.bin", 5)]);
        let (a, b) = (format!("{}\\a", t.path()), format!("{}\\b", t.path()));
        let mut sizer = Sizer::default();
        let (tx, rx) = channel();
        sizer.ask(7, vec![a.clone(), b.clone()], move |key, dir, bytes| tx.send((key, dir, bytes)).is_ok());
        let mut got: Vec<(u64, String, u64)> = (0..2).map(|_| rx.recv_timeout(Duration::from_secs(10)).unwrap()).collect();
        got.sort();
        assert_eq!(got, vec![(7, a.clone(), 10), (7, b.clone(), 25)]);
        assert_eq!(sizer.known(&a.to_uppercase()), Some(10));

        // Remembered: still the old total even though the folder grew (until forgotten).
        std::fs::write(t.0.join("b/more.bin"), [1u8; 75]).unwrap();
        let (tx, rx) = channel();
        sizer.ask(8, vec![b.clone()], move |key, dir, bytes| tx.send((key, dir, bytes)).is_ok());
        assert_eq!(rx.recv_timeout(Duration::from_secs(10)).unwrap(), (8, b.clone(), 25));

        // Forgetting something inside `b` forgets `b` (and the tree above it), not `a`.
        sizer.forget(&format!("{b}\\more.bin"));
        assert_eq!(sizer.known(&b), None);
        assert_eq!(sizer.known(&a), Some(10));
        let (tx, rx) = channel();
        sizer.ask(9, vec![b.clone()], move |key, dir, bytes| tx.send((key, dir, bytes)).is_ok());
        assert_eq!(rx.recv_timeout(Duration::from_secs(10)).unwrap(), (9, b.clone(), 100));
        sizer.forget(&t.path());
        assert_eq!(sizer.known(&a), None);
    }

    #[test]
    fn a_new_ask_or_a_cancel_stops_the_old_one() {
        let t = Tree::new("stop", &[("a/1.bin", 1)]);
        let mut sizer = Sizer::default();
        let (tx, rx) = channel();
        let dirs = vec![format!("{}\\a", t.path()); 50];
        sizer.ask(1, dirs, move |key, _, _| {
            std::thread::sleep(Duration::from_millis(20));
            tx.send(key).is_ok()
        });
        sizer.cancel();
        let mut after = 0;
        while rx.recv_timeout(Duration::from_millis(300)).is_ok() {
            after += 1;
        }
        assert!(after <= 1, "at most the one under way finishes, got {after}");
        drop(sizer);
    }

    fn ask_and_wait(sizer: &mut Sizer, key: u64, dirs: Vec<String>) -> Vec<(u64, String, u64)> {
        let n = dirs.len();
        let (tx, rx) = channel();
        sizer.ask(key, dirs, move |key, dir, bytes| tx.send((key, dir, bytes)).is_ok());
        let mut got: Vec<_> = (0..n).map(|_| rx.recv_timeout(Duration::from_secs(10)).expect("a total")).collect();
        got.sort();
        got
    }

    #[test]
    fn empty_folders_and_files_of_no_size_total_nothing() {
        let t = Tree::new("empty", &[("zero.bin", 0), ("a/b/c/zero2.bin", 0)]);
        std::fs::create_dir_all(t.0.join("nothing/at/all")).unwrap();
        let never = AtomicBool::new(false);
        assert_eq!(size_of(&t.path(), &never), Some(0));
        assert_eq!(size_of(&format!("{}\\nothing", t.path()), &never), Some(0));
        // A file named as the folder is not a folder: nothing in it.
        assert_eq!(size_of(&format!("{}\\zero.bin", t.path()), &never), Some(0));
        let mut sizer = Sizer::default();
        let got = ask_and_wait(&mut sizer, 1, vec![format!("{}\\nothing", t.path())]);
        assert_eq!(got[0].2, 0);
        // An empty list of folders asks nothing and ends well.
        sizer.ask(2, Vec::new(), |_, _, _| true);
    }

    #[test]
    fn a_very_deep_tree_is_counted_without_running_out_of_stack() {
        let mut deep = std::path::PathBuf::new();
        for i in 0..120 {
            deep.push(format!("level-{i:03}-with-a-longish-name"));
        }
        // (Far over 260 characters.)
        let t = Tree::new("deep", &[("top.bin", 10)]);
        let bottom = t.0.join(&deep);
        if std::fs::create_dir_all(&bottom).is_err() || std::fs::write(bottom.join("bottom.bin"), vec![1u8; 100]).is_err() {
            return; // (this system can't make paths this long)
        }
        assert!(bottom.to_string_lossy().len() > 260);
        let never = AtomicBool::new(false);
        assert_eq!(size_of(&t.path(), &never), Some(110));
        // Removing it takes the long way too, so the test leaves nothing behind.
        let _ = std::fs::remove_dir_all(&t.0);
    }

    #[test]
    fn odd_folder_names_are_sized_and_remembered_by_any_capitals() {
        if !crate::search::odd_names_work(&std::env::temp_dir()) {
            return;
        }
        let t = Tree::new("oddnames", &[("caf\u{e9} \u{1f600}/a.bin", 7), ("#1 100%/b.bin", 9), ("dots. here/c.bin", 11), ("x y/z/d.bin", 13)]);
        let dirs: Vec<String> = ["caf\u{e9} \u{1f600}", "#1 100%", "dots. here", "x y"].iter().map(|d| format!("{}\\{d}", t.path())).collect();
        let mut sizer = Sizer::default();
        let got = ask_and_wait(&mut sizer, 5, dirs.clone());
        let mut sizes: Vec<u64> = got.iter().map(|g| g.2).collect();
        sizes.sort();
        assert_eq!(sizes, [7, 9, 11, 13]);
        assert_eq!(sizer.known(&dirs[0].to_uppercase()), Some(7));
    }

    #[test]
    fn a_parent_and_a_namesake_folder_are_forgotten_only_when_they_should() {
        let t = Tree::new("namesake", &[("x/a.bin", 1), ("xy/b.bin", 2), ("x y/c.bin", 4), ("x/sub/d.bin", 8)]);
        let p = t.path();
        let dirs: Vec<String> = ["x", "xy", "x y", "x\\sub"].iter().map(|d| format!("{p}\\{d}")).collect();
        let mut sizer = Sizer::default();
        let sizes = |sizer: &mut Sizer, key| ask_and_wait(sizer, key, dirs.clone()).into_iter().map(|g| g.2).collect::<Vec<_>>();
        assert_eq!(sizes(&mut sizer, 1).len(), 4);
        assert_eq!(sizer.known(&dirs[0]), Some(9));
        // Something changed in x\sub: x\sub and x (which holds it) are forgotten; xy and "x y" are not.
        sizer.forget(&format!("{p}\\X\\sub\\new.bin"));
        assert_eq!((sizer.known(&dirs[0]), sizer.known(&dirs[3])), (None, None));
        assert_eq!((sizer.known(&dirs[1]), sizer.known(&dirs[2])), (Some(2), Some(4)));
        // Something changed in x: x goes, x\sub (inside it) goes too, and the namesakes stay.
        ask_and_wait(&mut sizer, 2, dirs.clone());
        sizer.forget(&format!("{p}\\x"));
        assert_eq!((sizer.known(&dirs[0]), sizer.known(&dirs[3])), (None, None));
        assert_eq!((sizer.known(&dirs[1]), sizer.known(&dirs[2])), (Some(2), Some(4)));
        // A trailing backslash, a drive-sized name and an empty name forget what they should (or nothing).
        ask_and_wait(&mut sizer, 3, dirs.clone());
        sizer.forget(&format!("{p}\\xy\\"));
        assert_eq!((sizer.known(&dirs[1]), sizer.known(&dirs[0])), (None, Some(9)));
        sizer.forget("");
        sizer.forget("\\");
        sizer.forget("Z:\\");
        assert_eq!(sizer.known(&dirs[0]), Some(9), "unrelated paths forget nothing");
        // The parent of everything forgets everything.
        sizer.forget(&p);
        assert!(dirs.iter().all(|d| sizer.known(d).is_none()));
    }

    #[test]
    fn totals_are_remembered_at_most_so_many_and_the_oldest_goes_first() {
        let mut kept = Kept::default();
        for i in 0..MAX_KEPT {
            kept.put(format!("c:\\dir{i}"), i as u64);
        }
        assert_eq!(kept.totals.len(), MAX_KEPT);
        kept.put("c:\\new".into(), 1);
        assert_eq!(kept.totals.len(), MAX_KEPT, "one made room for the new one");
        assert_eq!(kept.get("c:\\new"), Some(1));
        // The same folder again is a replacement, not a second entry.
        kept.put("c:\\new".into(), 2);
        assert_eq!((kept.totals.len(), kept.get("c:\\new")), (MAX_KEPT, Some(2)));
        assert!(kept.get("c:\\dir0").is_none(), "the oldest went");
        assert!(kept.get("c:\\dir5").is_some());
        // A total that is too old is not trusted.
        kept.totals.insert("c:\\old".into(), Total { bytes: 5, at: Instant::now() - KEEP_FOR - Duration::from_secs(1), along: false });
        assert_eq!(kept.get("c:\\old"), None);
    }

    /// Totals that came along with the folder they are in never push out one that was asked for,
    /// and make room for those.
    #[test]
    fn totals_nobody_asked_for_go_first() {
        let mut kept = Kept::default();
        kept.put("c:\\a".into(), 1);
        kept.put_along((0..MAX_KEPT + 50).map(|i| (format!("c:\\a\\{i}"), i as u64)).collect());
        assert_eq!(kept.totals.len(), MAX_KEPT);
        assert_eq!((kept.get("c:\\a"), kept.get("c:\\a\\0"), kept.get("c:\\a\\7")), (Some(1), Some(0), Some(7)));
        for i in 0..10 {
            kept.put(format!("c:\\new{i}"), i);
        }
        assert_eq!(kept.totals.len(), MAX_KEPT);
        assert_eq!(kept.get("c:\\a"), Some(1), "older than the ones that came along, but asked for");
        assert!((0..10).all(|i| kept.get(&format!("c:\\new{i}")) == Some(i)));
        // One that was asked for stays one of those when it comes along later, with the new total.
        kept.put_along(vec![("c:\\a".into(), 9)]);
        assert_eq!(kept.get("c:\\a"), Some(9));
        assert!(!kept.totals["c:\\a"].along);
        // Full: nothing is pushed out for one that only comes along.
        kept.put_along(vec![("c:\\more".into(), 1)]);
        assert_eq!((kept.totals.len(), kept.get("c:\\more")), (MAX_KEPT, None));
    }

    /// What `dir` holds, added up the plainest way there is. (No links in the test trees.)
    fn plainly(dir: &std::path::Path) -> u64 {
        std::fs::read_dir(dir).unwrap().flatten().map(|e| if e.file_type().unwrap().is_dir() { plainly(&e.path()) } else { e.metadata().unwrap().len() }).sum()
    }

    /// A tree with a big folder first, small ones, a deep one, an empty one and files.
    fn uneven(name: &str) -> Tree {
        let mut files: Vec<(String, usize)> = Vec::new();
        for i in 0..300 {
            files.push((format!("a big/{}/{i}/file.bin", i % 13), i));
            files.push((format!("a big/{}/beside {i}.bin", i % 13), 3));
        }
        for i in 0..20 {
            files.push((format!("small {i:02}/one/two/f.bin"), 1_000 + i));
            files.push((format!("small {i:02}/g.bin"), 7));
        }
        files.push((format!("zz deep/{}/f.bin", ["d"; 40].join("/")), 77));
        let refs: Vec<(&str, usize)> = files.iter().map(|(n, s)| (n.as_str(), *s)).collect();
        let t = Tree::new(name, &refs);
        std::fs::create_dir_all(t.0.join("empty/er")).unwrap();
        t
    }

    fn folders_of(t: &Tree) -> Vec<String> {
        let mut dirs: Vec<String> = std::fs::read_dir(&t.0).unwrap().flatten().map(|e| folder::join(&t.path(), &e.file_name().to_string_lossy())).collect();
        dirs.sort();
        dirs
    }

    /// Runs an ask with this many threads, to its end: the totals in the order they came.
    fn run(shared: &Shared, dirs: &[String], threads: usize) -> Vec<(String, u64)> {
        let (tx, rx) = channel();
        let send = Box::new(move |_: u64, dir: String, bytes: u64| tx.send((dir, bytes)).is_ok());
        work(shared, Job { key: 1, dirs: dirs.to_vec(), send, cancel: Arc::default() }, |_| threads);
        rx.try_iter().collect()
    }

    #[test]
    fn any_number_of_threads_gives_the_same_totals() {
        let t = uneven("threads");
        let dirs = folders_of(&t);
        let mut want: Vec<(String, u64)> = dirs.iter().map(|d| (d.clone(), plainly(d.as_ref()))).collect();
        want.sort();
        for threads in [1, 2, 8, 8, 8] {
            let shared = Shared::default();
            let mut got = run(&shared, &dirs, threads);
            got.sort();
            assert_eq!(got, want, "{threads} threads");
            // The folders right inside each are remembered too, with their own totals; the ones
            // further in aren't.
            let kept = shared.kept();
            for d in &dirs {
                for e in std::fs::read_dir(d).unwrap().flatten().filter(|e| e.path().is_dir()) {
                    assert_eq!(kept.get(&e.path().to_string_lossy().to_lowercase()), Some(plainly(&e.path())), "{:?}", e.path());
                }
            }
            assert_eq!(kept.get(&format!("{}\\small 01\\one\\two", t.path()).to_lowercase()), None);
        }
        // One big folder on its own, on several threads.
        assert_eq!(run(&Shared::default(), &[t.path()], 8), [(t.path(), plainly(&t.0))]);
    }

    /// The big folder comes first in the list, and still the small ones are done before it.
    #[test]
    fn a_big_folder_doesnt_hold_up_the_small_ones() {
        let t = uneven("turns");
        let dirs = folders_of(&t);
        assert!(dirs[0].ends_with("a big"));
        let got = run(&Shared::default(), &dirs, 1);
        assert_eq!(got.len(), dirs.len());
        assert!(got.last().unwrap().0.ends_with("a big"), "{:?}", got.iter().map(|g| &g.0).collect::<Vec<_>>());
        assert_eq!(got[0].0, dirs[1], "the others in the order they were asked for");
    }

    /// A junction to another folder counts for nothing in the folder it is in, and isn't
    /// remembered as empty: going into the folder, it is asked for on its own.
    #[test]
    fn a_junction_is_not_gone_into_nor_remembered() {
        let t = Tree::new("junction", &[("in/plain/a.bin", 10), ("elsewhere/b.bin", 500)]);
        let link = format!("{}\\in\\link", t.path());
        let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J", &link, &format!("{}\\elsewhere", t.path())]).output().is_ok_and(|o| o.status.success());
        if !made {
            return;
        }
        let shared = Shared::default();
        let dir = format!("{}\\in", t.path());
        assert_eq!(run(&shared, &[dir.clone()], 4), [(dir.clone(), 10)]);
        assert_eq!(shared.kept().get(&format!("{dir}\\plain").to_lowercase()), Some(10));
        assert_eq!(shared.kept().get(&link.to_lowercase()), None);
        let _ = std::fs::remove_dir(&link);
    }

    /// The threads end when all is done, and soon after a cancel (a drive that is ejected).
    #[test]
    fn the_threads_end_with_the_work() {
        let t = uneven("ends");
        let ended = |sizer: &Sizer| sizer.current.as_ref().unwrap().ended.load(Ordering::SeqCst);
        let mut sizer = Sizer::default();
        ask_and_wait(&mut sizer, 1, folders_of(&t));
        let until = Instant::now() + Duration::from_secs(5);
        while !ended(&sizer) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(ended(&sizer), "nothing left to do");
        // Stopped at once.
        let mut sizer = Sizer::default();
        sizer.ask(2, vec![t.path(); 200], |_, _, _| true);
        std::thread::sleep(Duration::from_millis(5));
        sizer.let_go();
        // Longer than an eject waits: a busy PC may not give the threads their turn in time.
        let until = Instant::now() + Duration::from_secs(5);
        while !ended(&sizer) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(ended(&sizer), "stopped after a cancel");
        // The next ask works as ever.
        let got = ask_and_wait(&mut sizer, 3, vec![t.path()]);
        assert_eq!(got[0].2, plainly(&t.0));
    }

    #[test]
    fn a_total_worked_out_while_the_folder_changed_is_not_remembered() {
        let t = Tree::new("changed", &[("a/1.bin", 5), ("b/2.bin", 6)]);
        let (a, b) = (format!("{}\\a", t.path()), format!("{}\\b", t.path()));
        let shared = Arc::new(Shared::default());
        // The first folder's total goes out and, as it does, a file job changes the second one's
        // folder: the second is sized after, so its total is kept; a change *during* the sizing
        // bumps the counter and is not.
        let sizer_ref = shared.clone();
        let (tx, rx) = channel();
        let job = Job {
            key: 1,
            dirs: vec![a.clone(), b.clone()],
            send: Box::new(move |key, dir, bytes| {
                sizer_ref.changes.fetch_add(1, Ordering::SeqCst);
                tx.send((key, dir, bytes)).is_ok()
            }),
            cancel: Arc::new(AtomicBool::new(false)),
        };
        work(&shared, job, |_| 1);
        let got: Vec<_> = rx.try_iter().collect();
        assert_eq!(got.len(), 2);
        let kept = shared.kept.lock().unwrap();
        assert_eq!(kept.get(&a.to_lowercase()), Some(5));
        assert_eq!(kept.get(&b.to_lowercase()), Some(6));
        drop(kept);
        // The results aren't wanted any more (the window closed): the rest isn't sized.
        let shared = Arc::new(Shared::default());
        let job = Job { key: 2, dirs: vec![a.clone(), b.clone()], send: Box::new(|_, _, _| false), cancel: Arc::new(AtomicBool::new(false)) };
        work(&shared, job, |_| 1);
        let kept = shared.kept.lock().unwrap();
        assert_eq!(kept.totals.len(), 1, "only the first was sized");
        drop(kept);
        // Cancelled before it began: nothing sized, nothing sent.
        let shared = Arc::new(Shared::default());
        let job = Job { key: 3, dirs: vec![a, b], send: Box::new(|_, _, _| panic!("sent")), cancel: Arc::new(AtomicBool::new(true)) };
        work(&shared, job, |_| 1);
        assert!(shared.kept.lock().unwrap().totals.is_empty());
    }

    #[test]
    fn a_folder_deleted_while_it_is_sized_gives_a_total_not_a_crash() {
        let files: Vec<(String, usize)> = (0..30).map(|i| (format!("d{}/e{}/f{i}.bin", i % 6, i % 4), 100)).collect();
        let refs: Vec<(&str, usize)> = files.iter().map(|(n, s)| (n.as_str(), *s)).collect();
        let t = Tree::new("vanish", &refs);
        let root = t.0.clone();
        let mut sizer = Sizer::default();
        let (tx, rx) = channel();
        sizer.ask(1, vec![t.path(), format!("{}\\d3", t.path())], move |key, dir, bytes| {
            tx.send((key, dir, bytes)).is_ok()
        });
        // Gone while the sizer works (or before): whatever it counted is a total no bigger than the tree.
        let _ = std::fs::remove_dir_all(root.join("d3"));
        for _ in 0..2 {
            let (_, _, bytes) = rx.recv_timeout(Duration::from_secs(10)).expect("a total for each");
            assert!(bytes <= 3_000, "{bytes}");
        }
    }

    /// How long folder sizes take: one folder added up in one go, and a [`Sizer`] asked for all the
    /// folders in it (when the first and the last total come). Only when asked for:
    /// GLINT_SIZES_FOLDER is a folder with folders in it, only read; or GLINT_SIZES_MAKE_IN is a
    /// folder a made-up tree is made in (and taken away again).
    #[test]
    #[ignore]
    fn speed_check() {
        struct Made(std::path::PathBuf);
        impl Drop for Made {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let mut made = None;
        let root = std::env::var("GLINT_SIZES_FOLDER").unwrap_or_else(|_| {
            let within = std::env::var("GLINT_SIZES_MAKE_IN").expect("GLINT_SIZES_FOLDER or GLINT_SIZES_MAKE_IN isn't set");
            let top = std::path::Path::new(&within).join(format!("glint-speed-check-{}", std::process::id()));
            std::fs::create_dir(&top).expect("a new folder");
            made = Some(Made(top.clone()));
            // One big folder first, and fifty small ones.
            for (name, folders, files) in std::iter::once(("0 big".to_string(), 1_500, 12)).chain((0..50).map(|i| (format!("small {i}"), 4, 10))) {
                for d in 0..folders {
                    let dir = top.join(&name).join(format!("{}", d % 30)).join(format!("{d}"));
                    std::fs::create_dir_all(&dir).unwrap();
                    for f in 0..files {
                        std::fs::write(dir.join(format!("file {f}.txt")), [b'x'; 100]).unwrap();
                    }
                }
            }
            top.to_string_lossy().into_owned()
        });
        let dirs: Vec<String> = std::fs::read_dir(&root).unwrap().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| folder::join(&root, &e.file_name().to_string_lossy())).collect();
        assert!(!dirs.is_empty(), "no folders in {root}");
        for round in 1..=4 {
            let start = Instant::now();
            let total = size_of(&root, &AtomicBool::new(false)).unwrap();
            eprintln!("round {round}: one folder in one go {:>7.1} ms ({total} bytes)", start.elapsed().as_secs_f64() * 1000.0);
            let mut sizer = Sizer::default();
            let (tx, rx) = channel();
            let start = Instant::now();
            sizer.ask(1, dirs.clone(), move |_, _, bytes| tx.send((Instant::now(), bytes)).is_ok());
            let came: Vec<(Instant, u64)> = dirs.iter().map(|_| rx.recv_timeout(Duration::from_secs(3_600)).expect("a total for each")).collect();
            let after = |i: usize| (came[i].0 - start).as_secs_f64() * 1000.0;
            let sum: u64 = came.iter().map(|c| c.1).sum();
            eprintln!("round {round}: {} folders: first {:>7.1} ms, half {:>7.1} ms, last {:>7.1} ms ({sum} bytes)", dirs.len(), after(0), after(came.len() / 2), after(came.len() - 1));
            // Going into one of them: how many of the folders inside it show their size at once.
            let inside: Vec<String> = dirs.iter().flat_map(|d| std::fs::read_dir(d).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| folder::join(d, &e.file_name().to_string_lossy())).collect::<Vec<_>>()).collect();
            eprintln!("round {round}: known at once inside them: {} of {}", inside.iter().filter(|d| sizer.known(d).is_some()).count(), inside.len());
        }
        drop(made);
    }
}
