//! Right-click > Convert and the middle-click ring: what can be made of the chosen pictures, and
//! the job that makes it, in the copy queue. The converting itself is vendor/convert, run in a
//! process of its own (Glint started again, see `main`), so that a picture that crashes an encoder
//! doesn't take Glint with it and Cancel stops it at once.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;

use convert::{Error, Format, Helper, Options};

use super::{copyqueue, items_text, undo, Outcome};
use crate::folder::{file_name, format_count, parent};

/// One thing Convert offers to make.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub format: Format,
    pub pdf: Pdf,
}

/// What a PDF of several pictures holds. `Single` for one picture, and for every other format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pdf {
    Single,
    OneFile,
    Each,
}

impl Target {
    fn of(format: Format) -> Target {
        Target { format, pdf: Pdf::Single }
    }

    /// Its place in the menus' numbering: the formats in `Format::ALL`'s order, then the two PDFs
    /// of several pictures.
    pub fn number(self) -> u32 {
        match self.pdf {
            Pdf::Single => Format::ALL.iter().position(|&f| f == self.format).unwrap_or(0) as u32,
            Pdf::OneFile => Format::ALL.len() as u32,
            Pdf::Each => Format::ALL.len() as u32 + 1,
        }
    }

    pub fn numbered(n: u32) -> Option<Target> {
        let formats = Format::ALL.len() as u32;
        match n {
            _ if n < formats => Some(Target::of(Format::ALL[n as usize])),
            _ if n == formats => Some(Target { format: Format::Pdf, pdf: Pdf::OneFile }),
            _ if n == formats + 1 => Some(Target { format: Format::Pdf, pdf: Pdf::Each }),
            _ => None,
        }
    }

    /// Its words in the menu.
    pub fn menu_name(self) -> &'static str {
        match self.pdf {
            Pdf::Single => self.format.label(),
            Pdf::OneFile => "PDF, one file",
            Pdf::Each => "PDF, one each",
        }
    }
}

/// What to offer for pictures of these names: every format, the one they all are already last,
/// and for several of them a PDF of all or a PDF each. Empty when one is no picture.
pub fn targets<'a>(names: impl Iterator<Item = &'a str> + Clone) -> Vec<Target> {
    let several = names.clone().nth(1).is_some();
    let extensions = names.map(|n| n.rsplit_once('.').map_or("", |(_, e)| e));
    convert::menu_formats(extensions)
        .into_iter()
        .flat_map(|format| match format {
            Format::Pdf if several => vec![Target { format, pdf: Pdf::OneFile }, Target { format, pdf: Pdf::Each }],
            _ => vec![Target::of(format)],
        })
        .collect()
}

/// A picture that didn't become a file, by name, and why.
struct Failure {
    name: String,
    why: String,
}

impl Failure {
    fn new(path: &Path, error: &Error) -> Failure {
        Failure { name: file_name(&path.to_string_lossy()).to_string(), why: why(path, error) }
    }
}

/// The reason, in words that go after "Failed to convert “x.png”: ".
fn why(path: &Path, error: &Error) -> String {
    match error {
        Error::OnlineOnly { .. } => "it's only online, and Glint doesn't download files by itself. Download it first".into(),
        Error::Unreadable { why, .. } => {
            let extension = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
            // (Windows reads these with an extension from the Store, which may not be there)
            let store = match extension.as_str() {
                "heic" | "heif" => " (Windows may need the HEIF Image Extensions from the Microsoft Store)",
                "avif" => " (Windows may need the AV1 Video Extension from the Microsoft Store)",
                "webp" => " (Windows may need the Webp Image Extensions from the Microsoft Store)",
                "jxl" => " (Windows may need the JPEG XL Image Extension from the Microsoft Store)",
                _ => "",
            };
            // (Windows doesn't always say what was wrong)
            let said = why.trim_end_matches(['.', ' ', '\r', '\n']);
            let said = if said.is_empty() { String::new() } else { format!(": {said}") };
            format!("it can't be read as a picture{store}{said}")
        }
        Error::TooLarge { width, height, .. } => format!("it's too large ({width} \u{d7} {height})"),
        Error::TooBigForFormat { format, width, height } => format!("{width} \u{d7} {height} is too large for {}", format.label()),
        Error::OutOfMemory => "there isn't enough memory".into(),
        Error::Encode { format, why } => format!("making the {} file failed: {why}", format.label()),
        Error::Write { error, .. } if error.kind() == std::io::ErrorKind::PermissionDenied => "you can't save files in its folder".into(),
        Error::Write { error, .. } => format!("saving the new file failed: {error}"),
        Error::Stopped { .. } => "the conversion stopped unexpectedly".into(),
        Error::Cancelled | Error::NoSources => error.to_string(),
    }
}

/// "“a.png”: why (and 2 more)".
fn first_of(failures: &[Failure]) -> String {
    let Some(first) = failures.first() else { return String::new() };
    let more = failures.len() - 1;
    let rest = if more > 0 { format!(" (and {} more)", format_count(more)) } else { String::new() };
    format!("\u{201c}{}\u{201d}: {}{rest}", first.name, first.why)
}

/// What the status bar says after a job that wasn't cancelled. `made`: the new files' paths.
fn note(paths: &[String], to: Target, made: &[String], failures: &[Failure]) -> String {
    let label = to.format.label();
    if to.pdf == Pdf::OneFile {
        return match made.first() {
            Some(pdf) if failures.is_empty() => format!("Converted {} to \u{201c}{}\u{201d}", items_text(paths), file_name(pdf)),
            Some(pdf) => format!("Made \u{201c}{}\u{201d} without {}.", file_name(pdf), first_of(failures)),
            None => format!("Failed to make the PDF. {}.", first_of(failures)),
        };
    }
    match (made, failures) {
        ([one], []) if paths.len() == 1 => format!("Converted {} to \u{201c}{}\u{201d}", items_text(paths), file_name(one)),
        (_, []) => format!("Converted {} to {label}", items_text(paths)),
        ([], _) => format!("Failed to convert {}.", first_of(failures)),
        _ => format!("Converted {} of {} to {label}. Failed to convert {}.", format_count(made.len()), format_count(paths.len()), first_of(failures)),
    }
}

/// How far the whole job is (in 10,000ths) when each picture, of `sizes` bytes, is `percent` done.
fn so_far(sizes: &[u64], percent: &[u32]) -> u32 {
    let all: u128 = sizes.iter().map(|&size| size as u128).sum();
    let at: u128 = sizes.iter().zip(percent).map(|(&size, &p)| size as u128 * p.min(100) as u128).sum();
    (at * 100 / all.max(1)).min(10_000) as u32
}

/// How many pictures are converted side by side, each in a helper of its own: by the processor's
/// cores, the free memory and how many there are. The AVIF and JPEG XL encoders use several cores
/// and much memory (about 50 bytes a pixel); the others use one core.
fn side_by_side(format: Format, cores: usize, free: u64, count: usize) -> usize {
    const GB: u64 = 1 << 30;
    // (what one picture of 24 megapixels takes, and some over)
    let (by_cores, each) = match format {
        Format::Avif => ((cores / 2).min(4), 3 * GB / 2),
        Format::Jxl => ((cores / 2).min(4), 2 * GB),
        // (one core left for everything else)
        _ => (cores.saturating_sub(1).min(8), GB / 2),
    };
    let by_memory = usize::try_from(free / 4 * 3 / each).unwrap_or(usize::MAX);
    by_cores.min(by_memory).min(count).max(1)
}

/// The memory that can be had now, in bytes (0 when Windows won't say).
fn free_memory() -> u64 {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: a properly sized struct, filled by Windows.
    match unsafe { GlobalMemoryStatusEx(&mut status) } {
        Ok(()) => status.ullAvailPhys.min(status.ullAvailPageFile),
        Err(_) => 0,
    }
}

/// The pictures that would want the same new name (same folder, same name before the extension),
/// together and in their order, so that they get their numbers in that order.
fn same_name_together(paths: &[String]) -> Vec<Vec<usize>> {
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut of_name = std::collections::HashMap::new();
    for (i, path) in paths.iter().enumerate() {
        let name = path.rsplit_once('.').map_or(path.as_str(), |(stem, _)| stem).to_lowercase();
        let group = *of_name.entry(name).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[group].push(i);
    }
    groups
}

/// Converts every picture of `paths` with `convert`, `workers` of them at a time, and gives each
/// one's result in the order of `paths` (none for one that a cancel left out). `go_on` is asked
/// before each picture (it waits while paused; false: cancelled), and `tell` hears how far the
/// whole job is, on this thread, each picture weighing its size.
fn convert_all(
    paths: &[String],
    sizes: &[u64],
    workers: usize,
    go_on: impl Fn() -> bool + Sync,
    convert: impl Fn(&Path, &mut dyn FnMut(u32)) -> Result<PathBuf, Error> + Sync,
    mut tell: impl FnMut(u32),
) -> Vec<Option<Result<PathBuf, Error>>> {
    enum News {
        At(usize, u32),
        Done(usize, Result<PathBuf, Error>),
    }
    let groups = same_name_together(paths);
    let next = AtomicUsize::new(0);
    let mut results: Vec<Option<Result<PathBuf, Error>>> = paths.iter().map(|_| None).collect();
    // each picture's own percent, 100 once it is done with
    let mut percent = vec![0u32; paths.len()];
    std::thread::scope(|scope| {
        let (send, news) = mpsc::channel();
        for _ in 0..workers {
            let send = send.clone();
            let (groups, next, go_on, convert) = (&groups, &next, &go_on, &convert);
            scope.spawn(move || {
                while let Some(group) = groups.get(next.fetch_add(1, Ordering::SeqCst)) {
                    for &i in group {
                        if !go_on() {
                            return;
                        }
                        let result = convert(Path::new(&paths[i]), &mut |p| {
                            let _ = send.send(News::At(i, p));
                        });
                        let cancelled = matches!(result, Err(Error::Cancelled));
                        let _ = send.send(News::Done(i, result));
                        if cancelled {
                            return;
                        }
                    }
                }
            });
        }
        drop(send);
        for news in news {
            match news {
                News::At(i, p) => percent[i] = p,
                News::Done(i, result) => {
                    percent[i] = 100;
                    results[i] = Some(result);
                }
            }
            tell(so_far(sizes, &percent));
        }
    });
    results
}

/// See `Job::Convert`. Each new file goes next to its picture (one PDF of several: next to the
/// first, named after their folder); a name that's taken gets a number. CANCEL takes what was made
/// with it, as Compress's does.
pub(super) fn run(paths: &[String], to: Target) -> Outcome {
    let what = items_text(paths);
    let cancelled_note = format!("Cancelled: {what} {} converted.", if paths.len() == 1 { "wasn't" } else { "weren't" });
    let ticket = copyqueue::Ticket::join(format!("Converting {what} to {}", to.format.label()));
    // (Each file's size weighs its part of the bar.)
    let sizes: Vec<u64> = paths.iter().map(|p| std::fs::metadata(p).map_or(0, |m| m.len()).max(1)).collect();
    let all: u64 = sizes.iter().sum();
    ticket.set_total(all);
    if !ticket.wait_turn() {
        return Outcome::note(cancelled_note);
    }
    let mut helper = match Helper::this_program() {
        Ok(helper) => helper,
        Err(e) => return Outcome::note(format!("Failed to convert {what}: {e}")),
    };
    helper.hold = Some(copyqueue::is_paused);
    let options = Options::default();
    let cancel = ticket.cancel_flag();
    let mut made: Vec<String> = Vec::new();
    let mut failures: Vec<Failure> = Vec::new();
    let mut failed = |path: &Path, error: Error| {
        crate::log::line(&format!("convert {} to {}: {error}", path.display(), to.format.label()));
        failures.push(Failure::new(path, &error));
    };
    let text = |path: PathBuf| path.to_string_lossy().into_owned();
    // (Not while paused: `progress` would wait right there, and the helper would run on. `hold`
    // stops it.)
    let report = |so_far: u32| {
        if !copyqueue::is_paused() {
            copyqueue::progress(10_000, so_far);
        }
    };
    if to.pdf == Pdf::OneFile {
        let mut skipped = Vec::new();
        let result = helper.images_to_pdf(paths, &options, cancel, &mut |p| report(so_far(&[all], &[p])), &mut skipped);
        match result {
            Ok(path) => made.push(text(path)),
            Err(Error::Cancelled) => {}
            Err(e) => {
                let about = match &e {
                    Error::Unreadable { path, .. } | Error::OnlineOnly { path } | Error::TooLarge { path, .. } => path.clone(),
                    _ => PathBuf::from(&paths[0]),
                };
                failed(&about, e);
            }
        }
        for e in skipped {
            if let Error::Unreadable { path, .. } | Error::OnlineOnly { path } | Error::TooLarge { path, .. } = &e {
                failed(&path.clone(), e);
            }
        }
    } else {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        let workers = side_by_side(to.format, cores, free_memory(), paths.len());
        let share = copyqueue::share();
        // (the helpers' threads ask the queue too: whether it's paused, or cancelled)
        let go_on = || {
            share.enter();
            copyqueue::between_items()
        };
        let one = |source: &Path, progress: &mut dyn FnMut(u32)| helper.convert(source, to.format, &options, cancel, progress);
        let mut results = convert_all(paths, &sizes, workers, go_on, one, report);
        // Side by side they may have had too little memory together: alone, one can still work.
        if workers > 1 {
            for (path, result) in paths.iter().zip(&mut results) {
                if matches!(result, Some(Err(Error::OutOfMemory))) && copyqueue::between_items() {
                    *result = Some(one(Path::new(path), &mut |_| {}));
                }
            }
        }
        for (path, result) in paths.iter().zip(results) {
            match result {
                Some(Ok(new)) => made.push(text(new)),
                Some(Err(Error::Cancelled)) | None => {}
                Some(Err(e)) => failed(Path::new(path), e),
            }
        }
    }
    let cancelled = cancel.load(Ordering::SeqCst);
    drop(ticket);
    let mut changed: Vec<String> = paths.iter().filter_map(|p| parent(p)).collect();
    changed.sort();
    changed.dedup();
    if cancelled {
        for path in &made {
            let _ = std::fs::remove_file(path);
        }
        return Outcome { changed, note: Some(cancelled_note), ..Default::default() };
    }
    let note = note(paths, to, &made, &failures);
    // (What's selected: the new files in the first one's folder, which is the folder on screen
    // unless they came from all over.)
    let created = made.first().and_then(|first| parent(first)).map(|dir| {
        let names = made.iter().filter(|p| parent(p).as_ref() == Some(&dir)).map(|p| file_name(p).to_string()).collect();
        (dir, names)
    });
    let undo = (!made.is_empty()).then(|| undo::Step::Made { paths: made.clone(), what: "converted picture" });
    Outcome { ok: failures.is_empty(), changed, created, undo, note: Some(note), ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offered(names: &[&str]) -> Vec<&'static str> {
        targets(names.iter().copied()).into_iter().map(Target::menu_name).collect()
    }

    #[test]
    fn several_pictures_get_one_pdf_or_one_each() {
        assert_eq!(offered(&["a.jpg"]).iter().filter(|n| n.starts_with("PDF")).count(), 1);
        assert_eq!(offered(&["a.jpg"]).last(), Some(&"JPEG"));
        let two = offered(&["a.jpg", "b.JPEG"]);
        assert_eq!(&two[two.len() - 3..], ["PDF, one file", "PDF, one each", "JPEG"]);
        assert!(offered(&["a.jpg", "b"]).is_empty());
        assert!(offered(&[]).is_empty());
        for n in 0..20 {
            assert_eq!(Target::numbered(n).map(Target::number), (n < 13).then_some(n));
        }
    }

    #[test]
    fn the_note_names_what_failed_and_why() {
        let paths = ["C:\\p\\a.png".to_string(), "C:\\p\\b.png".into(), "C:\\p\\c.png".into()];
        let jpeg = Target::of(Format::Jpeg);
        let made = ["C:\\p\\a.jpg".to_string()];
        let bad = |name: &str, error: Error| Failure::new(Path::new(name), &error);
        let online = || bad("b.png", Error::OnlineOnly { path: "b.png".into() });
        assert_eq!(note(&paths[..1], jpeg, &made, &[]), "Converted \u{201c}a.png\u{201d} to \u{201c}a.jpg\u{201d}");
        assert_eq!(note(&paths, jpeg, &made, &[]), "Converted 3 items to JPEG");
        let two = [online(), bad("c.png", Error::OutOfMemory)];
        assert_eq!(
            note(&paths, jpeg, &made, &two),
            "Converted 1 of 3 to JPEG. Failed to convert \u{201c}b.png\u{201d}: it's only online, and Glint doesn't download files by itself. Download it first (and 1 more)."
        );
        let denied = bad("a.png", Error::Write { folder: "C:\\p".into(), error: std::io::ErrorKind::PermissionDenied.into() });
        assert_eq!(note(&paths[..1], jpeg, &[], &[denied]), "Failed to convert \u{201c}a.png\u{201d}: you can't save files in its folder.");
        let pdf = Target { format: Format::Pdf, pdf: Pdf::OneFile };
        assert!(note(&paths, pdf, &["C:\\p\\p.pdf".into()], &[online()]).starts_with("Made \u{201c}p.pdf\u{201d} without \u{201c}b.png\u{201d}: "));
        let heic = why(Path::new("x.HEIC"), &Error::Unreadable { path: "x.HEIC".into(), why: "no codec.\r\n".into() });
        assert!(heic.contains("HEIF Image Extensions") && heic.ends_with(": no codec"), "{heic}");
        assert_eq!(why(Path::new("x.png"), &Error::Unreadable { path: "x.png".into(), why: "\r\n".into() }), "it can't be read as a picture");
    }

    #[test]
    fn the_bar_goes_by_the_pictures_sizes() {
        assert_eq!(so_far(&[25, 75], &[0, 0]), 0);
        assert_eq!(so_far(&[25, 75], &[100, 0]), 2_500);
        assert_eq!(so_far(&[25, 75], &[100, 50]), 6_250);
        assert_eq!(so_far(&[25, 75], &[100, 100]), 10_000);
    }

    #[test]
    fn as_many_at_once_as_cores_and_memory_allow() {
        const GB: u64 = 1 << 30;
        assert_eq!(side_by_side(Format::Avif, 4, 16 * GB, 10), 2);
        assert_eq!(side_by_side(Format::Avif, 16, 64 * GB, 10), 4);
        assert_eq!(side_by_side(Format::Avif, 16, 3 * GB, 10), 1);
        assert_eq!(side_by_side(Format::Png, 8, 16 * GB, 100), 7);
        assert_eq!(side_by_side(Format::Png, 8, 16 * GB, 2), 2);
        assert_eq!(side_by_side(Format::Png, 1, 0, 5), 1);
    }

    #[test]
    fn side_by_side_keeps_the_order_and_the_names() {
        let paths: Vec<String> = ["C:\\p\\a.png", "C:\\p\\b.png", "C:\\p\\A.jpg", "C:\\q\\a.png"].map(String::from).to_vec();
        assert_eq!(same_name_together(&paths), [vec![0, 2], vec![1], vec![3]]);
        let order = std::sync::Mutex::new(Vec::new());
        let mut told = Vec::new();
        let results = convert_all(
            &paths,
            &[1, 1, 1, 1],
            3,
            || true,
            |source, progress| {
                // the first takes the longest, and still comes first in the results
                let first = source == Path::new(&paths[0]);
                std::thread::sleep(std::time::Duration::from_millis(if first { 60 } else { 5 }));
                order.lock().unwrap().push(source.to_path_buf());
                progress(50);
                Ok(source.with_extension("out"))
            },
            |p| told.push(p),
        );
        let made: Vec<PathBuf> = results.into_iter().map(|r| r.unwrap().unwrap()).collect();
        assert_eq!(made, paths.iter().map(|p| Path::new(p).with_extension("out")).collect::<Vec<_>>());
        // the two that want the same name went one after the other
        let order = order.into_inner().unwrap();
        let at = |i: usize| order.iter().position(|p| p == Path::new(&paths[i])).unwrap();
        assert!(at(0) < at(2));
        assert!(told.is_sorted() && told.last() == Some(&10_000), "{told:?}");
    }

    #[test]
    fn a_cancel_stops_every_worker() {
        let paths: Vec<String> = (0..20).map(|i| format!("{i}.png")).collect();
        let stop = std::sync::atomic::AtomicBool::new(false);
        let results = convert_all(
            &paths,
            &[1; 20],
            4,
            || !stop.load(Ordering::SeqCst),
            |_, _| {
                stop.store(true, Ordering::SeqCst);
                Err(Error::Cancelled)
            },
            |_| {},
        );
        assert!(results.iter().filter(|r| r.is_some()).count() <= 4);
    }
}
