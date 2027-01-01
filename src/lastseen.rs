//! Last seen files: what a network folder held the last time Glint read it, for when the server
//! is off or slow. Each network folder Glint reads is kept as a small file in the cache folder
//! (`last-seen-<number>.dat`, so Settings > About > Clear cache takes them too). When the server
//! doesn't answer within a second, or answers that it can't be reached, the folder shows those
//! files at once, marked offline and read only; the real listing takes their place as soon as it
//! comes. (A server that is only slow shows its first rows instead, as a slow drive does.)
//!
//! Only network folders (\\server\share, and drives mapped to one): local drives answer at once.

use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::GetDriveTypeW;

use crate::folder::{self, Entry, EntryKind, Folder, Sorting};

/// How long a network folder gets to answer before its last seen files show.
pub const WAIT: std::time::Duration = std::time::Duration::from_secs(1);
/// At most this many folders are kept; the oldest go first.
const KEPT: usize = 300;
/// A folder with more items than this isn't kept (the file would be big, and slow to write).
const MOST_ITEMS: usize = 50_000;
const PREFIX: &str = "last-seen-";
const HEADER: &str = "glint last seen 1";

/// Whether `path` is on a network: \\server\share\..., or a drive letter mapped to one. (Not
/// \\?\ and \\.\ paths, which are this PC's own.)
pub fn is_network(path: &str) -> bool {
    if path.starts_with("\\\\") {
        return !(path.starts_with("\\\\?\\") || path.starts_with("\\\\.\\"));
    }
    let b = path.as_bytes();
    if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
        let root: Vec<u16> = format!("{}:\\\0", b[0] as char).encode_utf16().collect();
        // SAFETY: `root` is NUL-terminated and outlives the call. (Answers from the drive table at
        // once, without asking the server.)
        return unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) } == 4; // DRIVE_REMOTE
    }
    false
}

/// Whether a read failed because the server can't be reached (not, say, "no permission").
pub fn unreachable(f: &Folder) -> bool {
    f.error.as_deref() == Some(folder::NETWORK_GONE)
}

/// Whether the real answer, come late, takes the place of the last seen files shown meanwhile:
/// the listing, or an error that says what's wrong there ("Access is denied", the folder is gone).
/// Not when the server still can't be reached: the last seen files stay.
fn replaces_last_seen(f: &Folder) -> bool {
    !unreachable(f)
}

/// Forgets the files last seen in `path` (it's gone, or can't be opened any more). Touches the disk.
fn forget(path: &str) {
    let _ = std::fs::remove_file(file_for(&crate::settings::folders().cache, path));
}

/// The file `path`'s listing is kept in.
fn file_for(cache: &std::path::Path, path: &str) -> PathBuf {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.to_lowercase().hash(&mut h);
    cache.join(format!("{PREFIX}{:016x}.dat", h.finish()))
}

/// Keeps what a network folder holds now (a listing read without errors). Touches the disk: call
/// it on a background thread.
pub fn keep(f: &Folder) {
    if f.error.is_some() || f.last_seen.is_some() || f.entries.len() > MOST_ITEMS || !is_network(&f.path) {
        return;
    }
    keep_in(&crate::settings::folders().cache, f);
}

fn keep_in(cache: &std::path::Path, f: &Folder) {
    if std::fs::create_dir_all(&cache).is_err() {
        return;
    }
    let mut text = String::with_capacity(64 + f.entries.len() * 48);
    text.push_str(&format!("{HEADER}\t{}\t{}\n", crate::folder::now_filetime(), f.path));
    for e in &f.entries {
        let kind = if e.kind == EntryKind::Folder { 'd' } else { 'f' };
        text.push_str(&format!("{kind}\t{}\t{}\t{}\t{}\t{}\n", e.size, e.modified, e.created, e.attributes, e.name));
    }
    let file = file_for(cache, &f.path);
    let fresh = !file.exists();
    let _ = std::fs::write(&file, text);
    if fresh {
        prune(cache);
    }
}

/// The last seen files of `path`, as a folder marked with when they were seen (None if it was
/// never read here, or the file is unreadable).
pub fn load(path: &str) -> Option<Folder> {
    load_from(&crate::settings::folders().cache, path)
}

fn load_from(cache: &std::path::Path, path: &str) -> Option<Folder> {
    let text = std::fs::read_to_string(file_for(cache, path)).ok()?;
    let mut lines = text.lines();
    let mut head = lines.next()?.splitn(3, '\t');
    if head.next()? != HEADER {
        return None;
    }
    let seen: u64 = head.next()?.parse().ok()?;
    // (Two paths with the same number: not this one's.)
    if !head.next()?.eq_ignore_ascii_case(path) {
        return None;
    }
    let mut types = folder::Types::default();
    let mut entries = Vec::new();
    for line in lines {
        let mut p = line.splitn(6, '\t');
        let (Some(kind), Some(size), Some(modified), Some(created), Some(attrs), Some(name)) = (p.next(), p.next(), p.next(), p.next(), p.next(), p.next()) else {
            continue;
        };
        let dir = kind == "d";
        let name: Arc<str> = name.into();
        let lower = folder::lower_of(&name);
        let about = types.of(&lower, dir);
        entries.push(Entry {
            lower,
            name,
            kind: if dir { EntryKind::Folder } else { EntryKind::File },
            size: size.parse().unwrap_or(0),
            modified: modified.parse().unwrap_or(0),
            created: created.parse().unwrap_or(0),
            attributes: attrs.parse().unwrap_or(0),
            about,
            rare: None,
        });
    }
    Some(Folder { path: path.to_string(), entries, last_seen: Some(seen), ..Default::default() })
}

/// Reads network folder `path`: what's there now if the server answers within WAIT, else its last
/// seen files (`early` gets them at once), then what's there once the server answers (`late`
/// gets that, unless it still can't be reached). Returns the listing for the tab. A folder that
/// takes long to read gives what it has so far to `rows`, a few times on the way
/// (folder::read_sorted, which sorts it all by `by` too) - then its last seen files don't show.
pub fn read(path: &str, by: Option<Sorting>, rows: impl FnMut(Folder) + Send + 'static, early: impl FnOnce(Folder), late: impl FnOnce(Folder)) {
    let p = path.to_string();
    let ask = move |rows: Option<&mut dyn FnMut(Folder)>| {
        let _com = crate::shell::ComGuard::init();
        folder::read_sorted(&p, by, rows)
    };
    let late = |f: Folder| {
        if f.error.is_some() {
            forget(path);
        }
        late(f)
    };
    read_with(WAIT, ask, || load(path), keep, rows, early, late)
}

/// Nothing of the folder shows yet; its first rows do; its last seen files do.
const NOTHING: u8 = 0;
const ROWS: u8 = 1;
const SEEN: u8 = 2;

/// [`read`], with where the listing (`ask`) and the last seen files (`seen`) come from, and what
/// keeps them.
fn read_with(
    wait: std::time::Duration,
    ask: impl FnOnce(Option<&mut dyn FnMut(Folder)>) -> Folder + Clone + Send + 'static,
    seen: impl Fn() -> Option<Folder>,
    keep: impl Fn(&Folder),
    mut rows: impl FnMut(Folder) + Send + 'static,
    early: impl FnOnce(Folder),
    late: impl FnOnce(Folder),
) {
    // The first rows and the last seen files never both show: whichever comes first.
    let shows = Arc::new(AtomicU8::new(NOTHING));
    let (tx, rx) = std::sync::mpsc::channel();
    let (ask_there, shows_there) = (ask.clone(), shows.clone());
    let started = crate::shell::background("read network folder", move || {
        let _ = tx.send(ask_there(Some(&mut |f| {
            if shows_there.compare_exchange(NOTHING, ROWS, Ordering::SeqCst, Ordering::SeqCst) != Err(SEEN) {
                rows(f);
            }
        })));
    });
    if !started {
        return early(ask(None));
    }
    let answer = match rx.recv_timeout(wait) {
        Ok(f) => f,
        Err(_) => {
            let last = seen().filter(|_| shows.compare_exchange(NOTHING, SEEN, Ordering::SeqCst, Ordering::SeqCst).is_ok());
            if let Some(last) = last {
                early(last);
                if let Ok(f) = rx.recv() {
                    if replaces_last_seen(&f) {
                        keep(&f);
                        late(f);
                    }
                }
                return;
            }
            let Ok(f) = rx.recv() else { return };
            f
        }
    };
    if unreachable(&answer) {
        return early(seen().unwrap_or(answer));
    }
    keep(&answer);
    early(answer)
}

/// Keeps at most KEPT last-seen files: the ones written longest ago go.
fn prune(cache: &std::path::Path) {
    let Ok(dir) = std::fs::read_dir(cache) else { return };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = dir
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(PREFIX))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    if files.len() <= KEPT {
        return;
    }
    files.sort();
    for (_, f) in &files[..files.len() - KEPT] {
        let _ = std::fs::remove_file(f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{mpsc, Mutex};
    use std::time::Duration;

    /// What a tab is given, in order, for a server that shows rows and answers after so many
    /// milliseconds each (`rows_at`, `answers_at`), with (`seen`) or without last seen files.
    fn given(rows_at: Option<u64>, answers_at: u64, error: Option<&str>, seen: bool) -> Vec<String> {
        let folder = |name: &str| Folder { path: name.into(), ..Default::default() };
        let answer = Folder { error: error.map(str::to_string), ..folder("answer") };
        let (tx, rx) = mpsc::channel();
        let (rows_tx, early_tx, late_tx, keep_tx) = (tx.clone(), tx.clone(), tx.clone(), tx);
        let ask = move |rows: Option<&mut dyn FnMut(Folder)>| {
            if let (Some(at), Some(rows)) = (rows_at, rows) {
                std::thread::sleep(Duration::from_millis(at));
                rows(Folder { path: "rows".into(), ..Default::default() });
                rows(Folder { path: "more".into(), ..Default::default() });
            }
            std::thread::sleep(Duration::from_millis(answers_at));
            answer
        };
        let looked = Mutex::new(0);
        read_with(
            Duration::from_millis(400),
            ask,
            || {
                *looked.lock().unwrap() += 1;
                seen.then(|| Folder { last_seen: Some(1), ..folder("seen") })
            },
            move |f| keep_tx.send(format!("keep {}", f.path)).unwrap(),
            move |f| rows_tx.send(f.path).unwrap(),
            move |f| early_tx.send(f.path).unwrap(),
            move |f| late_tx.send(format!("late {}", f.path)).unwrap(),
        );
        assert!(*looked.lock().unwrap() <= 2);
        rx.into_iter().collect()
    }

    /// A slow server shows its first rows, a silent one its last seen files - never both, and the
    /// real listing comes last either way.
    #[test]
    fn a_slow_server_shows_rows_and_a_silent_one_what_was_last_seen() {
        assert_eq!(given(None, 0, None, true), ["keep answer", "answer"], "a quick answer");
        assert_eq!(given(Some(0), 900, None, true), ["rows", "more", "keep answer", "answer"], "rows showing: no last seen files");
        assert_eq!(given(Some(900), 0, None, true), ["seen", "keep answer", "late answer"], "rows after the last seen files don't show");
        assert_eq!(given(Some(900), 0, None, false), ["rows", "more", "keep answer", "answer"], "never seen before: rows whenever they come");
        // Out of reach: at once, after a while, and after its first rows.
        assert_eq!(given(None, 0, Some(folder::NETWORK_GONE), true), ["seen"]);
        assert_eq!(given(None, 0, Some(folder::NETWORK_GONE), false), ["answer"]);
        assert_eq!(given(None, 900, Some(folder::NETWORK_GONE), true), ["seen"]);
        assert_eq!(given(Some(0), 900, Some(folder::NETWORK_GONE), true), ["rows", "more", "seen"]);
    }

    /// A late answer that is an error (no permission, folder gone) replaces the last seen files;
    /// a server that still can't be reached doesn't.
    #[test]
    fn a_late_error_replaces_the_last_seen_files() {
        let with = |error: Option<&str>| Folder { path: "\\\\nas\\x".into(), error: error.map(str::to_string), ..Default::default() };
        assert!(replaces_last_seen(&with(None)));
        assert!(replaces_last_seen(&with(Some("Access is denied."))));
        assert!(!replaces_last_seen(&with(Some(folder::NETWORK_GONE))));
    }

    #[test]
    fn only_network_paths_count() {
        assert!(is_network("\\\\nas\\photos"));
        assert!(!is_network("\\\\?\\C:\\x"));
        assert!(!is_network("\\\\.\\pipe\\x"));
        assert!(!is_network(""));
        assert!(!is_network("relative"));
    }

    #[test]
    fn a_kept_listing_comes_back_as_last_seen() {
        let dir = std::env::temp_dir().join(format!("glint-lastseen-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = "\\\\nas\\Photos \u{1F600} #1";
        let e = |name: &str, dir: bool| Entry {
            lower: name.to_lowercase().into(),
            name: name.into(),
            kind: if dir { EntryKind::Folder } else { EntryKind::File },
            size: if dir { 0 } else { 12 },
            modified: 133_000_000_000_000_000,
            created: 1,
            attributes: if dir { 16 } else { 32 },
            about: folder::FileType::new(String::new(), Arc::from("")),
            rare: None,
        };
        let f = Folder { path: path.into(), entries: vec![e("Holiday 2026.jpg", false), e("Old", true)], ..Default::default() };
        keep_in(&dir, &f);
        let back = load_from(&dir, path).expect("kept");
        assert!(back.last_seen.is_some());
        assert_eq!(back.entries.iter().map(|e| (&*e.name, e.kind, e.size)).collect::<Vec<_>>(), [("Holiday 2026.jpg", EntryKind::File, 12), ("Old", EntryKind::Folder, 0)]);
        assert_eq!(back.entries[0].ext(), "jpg");
        // Another path is never read from this one's file.
        assert!(load_from(&dir, "\\\\nas\\other").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
