//! A fast way to copy many small files between folders on this PC's own solid-state drives.
//! Windows' copy engine does one file after another, with a good deal of work around each; for
//! thousands of small files that work takes far longer than the copying. Here several threads copy
//! files at the same time, each with Windows' own CopyFileEx, which takes a file's contents, its
//! dates, its attributes and its extra streams (the "came from the internet" mark) along.
//!
//! Only where nothing can go another way than with Windows' engine: every item is new in the
//! folder it goes to (so there is nothing to ask), there are enough small files to be worth it, and
//! nothing among them is special (links, files that are only online, encrypted files). It never
//! writes over anything. When something goes wrong on the way, all it made is taken away again and
//! Windows' engine does the whole copy, with its own questions and messages. So [`copy`] either
//! did everything, was cancelled, or did nothing.

use std::os::windows::fs::MetadataExt;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use windows::core::PCWSTR;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Storage::FileSystem::{
    CopyFileExW, CreateDirectoryExW, CreateFileW, DeleteFileW, GetDiskFreeSpaceExW, GetFileAttributesW, RemoveDirectoryW, SetFileAttributesW, COPY_FILE_FAIL_IF_EXISTS,
    FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, INVALID_FILE_ATTRIBUTES, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;

use crate::fileops::{exists, is_same_or_inside};
use crate::folder::{file_name, join, wide_path};
use crate::{copyqueue, fastbin, log, peek};

/// Fewer files than this: Windows' engine, which is quick enough then.
const FEW: usize = 200;
/// Files that are bigger than this on average take their time in the copying itself.
const SMALL: u64 = 2 * 1024 * 1024;
/// At most this many files at once.
const THREADS: usize = 16;
const DIRECTORY: u32 = 0x10;
/// Attributes of items that Windows' engine treats in a way of its own: encrypted, links and other
/// reparse points, offline.
const SPECIAL: u32 = 0x4000 | 0x400 | peek::NOT_HERE;

/// How a fast copy ended. (Something in the way: None from [`copy`], and nothing is left of it.)
pub struct Copied {
    /// The full path of each item in the folder it went to.
    pub made: Vec<String>,
    pub cancelled: bool,
}

/// One file or folder to make.
struct Item {
    from: String,
    to: String,
    size: u64,
    /// Its place among the files of its own folder.
    turn: usize,
}

/// Everything there is to copy: folders with the outer ones first, and files.
#[derive(Default)]
struct Plan {
    folders: Vec<Item>,
    files: Vec<Item>,
    bytes: u64,
}

/// Copies `sources` into the folder `dest`, if this way is right for them. None: Windows' engine
/// should do it; nothing has changed.
pub fn copy(sources: &[String], dest: &str) -> Option<Copied> {
    let drive = fastbin::ntfs_drive_of(&join(dest, "x"))?;
    if !sources.iter().all(|s| fastbin::ntfs_drive_of(s).is_some_and(|d| solid_state(&d)) && !is_same_or_inside(dest, s)) || !solid_state(&drive) {
        return None;
    }
    let plan = plan(sources, dest)?;
    if plan.files.len() < FEW || plan.bytes / plan.files.len() as u64 > SMALL || room(dest)? < plan.bytes.saturating_add(plan.bytes / 8) + 64 * 1024 * 1024 {
        return None;
    }
    run(sources, dest, &plan, threads())
}

/// How many files at once on this PC.
fn threads() -> usize {
    std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(2, THREADS)
}

/// Goes through `sources`. None when something among them isn't plain, can't be read, or is already
/// in `dest`.
fn plan(sources: &[String], dest: &str) -> Option<Plan> {
    let mut plan = Plan::default();
    let mut folders = Vec::new();
    for s in sources {
        let to = join(dest, file_name(s));
        let attrs = attributes(s)?;
        if exists(&to) || attrs & SPECIAL != 0 || !plain_name(file_name(s)) {
            return None;
        }
        if attrs & DIRECTORY != 0 {
            folders.push((s.clone(), to));
        } else {
            let size = std::fs::metadata(crate::fileops::std_path(s)).ok()?.len();
            plan.bytes += size;
            plan.files.push(Item { from: s.clone(), to, size, turn: plan.files.len() });
        }
    }
    while let Some((from, to)) = folders.pop() {
        let first = plan.files.len();
        // (A folder that can't be opened, or stops half-way, is never taken for an empty one.)
        for item in std::fs::read_dir(crate::fileops::std_path(&from)).ok()? {
            let item = item.ok()?;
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
                plan.bytes = plan.bytes.saturating_add(about.len());
                plan.files.push(Item { from, to, size: about.len(), turn: plan.files.len() - first });
            }
        }
        plan.folders.push(Item { from, to, size: 0, turn: 0 });
    }
    // One file from each folder in turn: threads that make files in the same folder wait for each
    // other, as Windows lets only one at a time change a folder.
    plan.files.sort_by_key(|f| f.turn);
    Some(plan)
}

/// Names Windows itself can't open the usual way go through its engine, which says so.
fn plain_name(name: &str) -> bool {
    !name.ends_with('.') && !name.ends_with(' ')
}

fn run(sources: &[String], dest: &str, plan: &Plan, threads: usize) -> Option<Copied> {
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
    let (next, bytes, stop) = (AtomicUsize::new(0), AtomicU64::new(0), AtomicBool::new(failed));
    let share = copyqueue::share();
    if whole {
        std::thread::scope(|s| {
            let work = || {
                share.enter();
                while !stop.load(Ordering::SeqCst) && copyqueue::between_items() {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    let Some(f) = plan.files.get(i) else { break };
                    if !copy_file(f) {
                        stop.store(true, Ordering::SeqCst);
                        break;
                    }
                    made[i].store(true, Ordering::SeqCst);
                    bytes.fetch_add(f.size.max(1), Ordering::SeqCst);
                }
            };
            let helpers: Vec<_> = (0..threads).filter_map(|_| std::thread::Builder::new().spawn_scoped(s, work).ok()).collect();
            if helpers.is_empty() {
                work();
            }
            let total = plan.files.iter().map(|f| f.size.max(1)).sum::<u64>().max(1);
            while helpers.iter().any(|h| !h.is_finished()) {
                std::thread::sleep(Duration::from_millis(15));
                let part = bytes.load(Ordering::SeqCst) as f64 / total as f64;
                copyqueue::progress(1_000_000, (part * 1_000_000.0) as u32);
            }
        });
    }
    failed |= stop.load(Ordering::SeqCst);
    let done = whole && !failed && made.iter().all(|m| m.load(Ordering::SeqCst));
    if !done && failed {
        for (f, _) in plan.files.iter().zip(&made).filter(|(_, m)| m.load(Ordering::SeqCst)) {
            remove_file(&f.to);
        }
        // (Inner folders first. One that something else has put a file in meanwhile isn't empty,
        // so Windows leaves it.)
        for f in plan.folders[..folders_made].iter().rev() {
            remove_folder(&f.to);
        }
        log::line("fast copy: something was in the way, Windows' copy engine does it");
        return None;
    }
    log::line(&format!("fast copy: {} files in {:.0} ms", plan.files.len(), started.elapsed().as_secs_f64() * 1000.0));
    let made = sources.iter().map(|s| join(dest, file_name(s))).filter(|p| exists(p)).collect();
    Some(Copied { made, cancelled: !done })
}

/// A new folder with the attributes of the one it is a copy of. False if it can't be made, or is
/// there already.
fn make_folder(f: &Item) -> bool {
    let (from, to) = (wide_path(&f.from), wide_path(&f.to));
    // SAFETY: NUL-terminated paths that outlive the call.
    unsafe { CreateDirectoryExW(PCWSTR(from.as_ptr()), PCWSTR(to.as_ptr()), None) }.is_ok()
}

/// False if the file couldn't be copied; nothing of it is left then (CopyFileEx takes a half-made
/// copy away itself).
fn copy_file(f: &Item) -> bool {
    let (from, to) = (wide_path(&f.from), wide_path(&f.to));
    // SAFETY: NUL-terminated paths that outlive the call; no callback.
    unsafe { CopyFileExW(PCWSTR(from.as_ptr()), PCWSTR(to.as_ptr()), None, None, None, COPY_FILE_FAIL_IF_EXISTS) }.is_ok()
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

fn attributes(path: &str) -> Option<u32> {
    let w = wide_path(path);
    // SAFETY: a NUL-terminated path that outlives the call.
    let attrs = unsafe { GetFileAttributesW(PCWSTR(w.as_ptr())) };
    (attrs != INVALID_FILE_ATTRIBUTES).then_some(attrs)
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
pub(crate) fn solid_state(root: &str) -> bool {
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
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Scratch(PathBuf);
    impl Scratch {
        fn new(name: &str) -> Scratch {
            let dir = std::env::temp_dir().join(format!("glint-fastcopy-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("to")).unwrap();
            Scratch(dir)
        }
        fn at(&self, name: &str) -> String {
            self.0.join(name).to_string_lossy().into_owned()
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A folder with `n` files, some in folders inside it, one empty folder and one empty file.
    fn filled(s: &Scratch, n: usize) -> String {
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
    fn all(dir: &std::path::Path) -> Vec<(String, Vec<u8>, std::time::SystemTime)> {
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
        let plan = plan(&[from.clone()], &s.at("to")).expect("plain files");
        assert_eq!(plan.files.len(), 501);
        let out = run(&[from.clone()], &s.at("to"), &plan, threads()).expect("copied");
        assert!(!out.cancelled);
        assert_eq!(out.made, [join(&s.at("to"), "Bilder æøå")]);
        assert!(all(from.as_ref()) == all(out.made[0].as_ref()), "the same files, contents and dates");
    }

    #[test]
    fn a_file_that_cant_be_copied_leaves_nothing_behind() {
        use std::os::windows::fs::OpenOptionsExt;
        let s = Scratch::new("locked");
        let from = filled(&s, 300);
        let mut read_only = std::fs::metadata(s.0.join("Bilder æøå\\nothing.txt")).unwrap().permissions();
        read_only.set_readonly(true);
        std::fs::set_permissions(s.0.join("Bilder æøå\\nothing.txt"), read_only).unwrap();
        let mine = s.0.join("to\\mine.txt");
        std::fs::write(&mine, "mine").unwrap();
        let plan = plan(&[from.clone()], &s.at("to")).unwrap();
        let before = all(from.as_ref());
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(s.0.join("Bilder æøå\\3\\inner\\file 150 \u{1f600}.txt"));
        let held = held.expect("held open");
        assert!(run(&[from.clone()], &s.at("to"), &plan, threads()).is_none());
        drop(held);
        let left: Vec<_> = std::fs::read_dir(s.0.join("to")).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left, ["mine.txt"], "only what was there before");
        assert!(before == all(from.as_ref()), "what was to be copied is untouched");
        #[allow(clippy::permissions_set_readonly_false)]
        {
            let nothing = s.0.join("Bilder æøå\\nothing.txt");
            let mut p = std::fs::metadata(&nothing).unwrap().permissions();
            p.set_readonly(false);
            let _ = std::fs::set_permissions(&nothing, p);
        }
    }

    #[test]
    fn it_never_writes_over_anything() {
        let s = Scratch::new("over");
        let from = filled(&s, 300);
        let there = s.0.join("to\\Bilder æøå");
        let ready = plan(&[from.clone()], &s.at("to")).unwrap();
        std::fs::create_dir(&there).unwrap();
        std::fs::write(there.join("nothing.txt"), "already here").unwrap();
        assert!(plan(&[from.clone()], &s.at("to")).is_none(), "seen before it starts");
        // And when it came after the look: the folder isn't new, so nothing is done or taken away.
        assert!(run(&[from], &s.at("to"), &ready, threads()).is_none());
        assert_eq!(std::fs::read_to_string(there.join("nothing.txt")).unwrap(), "already here");
        assert_eq!(std::fs::read_dir(&there).unwrap().count(), 1);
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
        let plan = plan(&[from], &s.at("to")).unwrap();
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
                let plan = plan(&[from.clone()], &to).expect("plain files, and nothing there yet");
                let listed = start.elapsed();
                let out = run(&[from.clone()], &to, &plan, n).expect("copied");
                println!("{n:>2} at once: {:>5} ms, of which listing {} ms ({} files)", start.elapsed().as_millis(), listed.as_millis(), plan.files.len());
                std::fs::remove_dir_all(&out.made[0]).unwrap();
                std::thread::sleep(Duration::from_secs(2));
            }
        }
    }
}
