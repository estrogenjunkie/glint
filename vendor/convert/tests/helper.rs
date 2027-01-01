//! The helper process. This test program is its own helper: started with the helper argument it
//! serves a job, with the reader below; started plainly it runs the tests.

mod common;
use common::*;
use convert::{Error, Format, Helper, Options, Picture, HELPER_ARG};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The reader inside the helper: some file names ask for trouble.
struct Troubled;

impl convert::Decoder for Troubled {
    fn decode(&self, path: &Path, max_pixels: u64, cancel: &AtomicBool) -> Result<Picture, Error> {
        match path.file_stem().and_then(|s| s.to_str()).unwrap_or("") {
            "panic" => panic!("forced"),
            // as a panic ends a program built with panic = "abort"
            "abort" => std::process::abort(),
            "memory" => {
                // (black_box: an optimised build would leave the unused memory out)
                let huge: Vec<u8> = std::hint::black_box(Vec::with_capacity(isize::MAX as usize / 2));
                Err(Error::Unreadable { path: path.to_path_buf(), why: huge.capacity().to_string() })
            }
            // counts in a file of its own for a while, then reads the picture
            "ticking" => {
                for n in 0..60 {
                    fs::write(path.with_extension("ticks"), n.to_string()).unwrap();
                    std::thread::sleep(Duration::from_millis(50));
                }
                reader().decode(path, max_pixels, cancel)
            }
            "stuck" => {
                // leaves a note with the process id, then never returns
                fs::write(path.with_extension("pid"), std::process::id().to_string()).unwrap();
                loop {
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
            _ => reader().decode(path, max_pixels, cancel),
        }
    }
}

#[cfg(windows)]
fn reader() -> convert::WicDecoder {
    convert::WicDecoder
}
#[cfg(not(windows))]
fn reader() -> RustDecoder {
    RustDecoder
}

fn helper() -> Helper {
    Helper::this_program().unwrap()
}

fn go(source: &Path, format: Format) -> Result<PathBuf, Error> {
    helper().convert(source, format, &Options::default(), &AtomicBool::new(false), &mut |_| {})
}

fn picture(folder: &Folder, name: &str, w: u32, h: u32) -> PathBuf {
    let path = folder.path(name);
    gradient(w, h, false).save(&path).unwrap();
    path
}

fn makes_the_same_files_as_in_process() {
    let folder = Folder::new();
    let source = picture(&folder, "a ü.png", 300, 200);
    for format in [Format::Jpeg, Format::Png, Format::Avif, Format::Pdf] {
        let mut seen = Vec::new();
        let out = helper().convert(&source, format, &Options::default(), &AtomicBool::new(false), &mut |p| seen.push(p)).unwrap();
        let here = convert::convert(&source, format, &reader(), &Options::default(), &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert_ne!(out, here);
        assert_eq!(fs::read(&out).unwrap(), fs::read(&here).unwrap(), "{format:?}");
        assert!(seen.first() == Some(&0) && seen.last() == Some(&100) && seen.is_sorted(), "{seen:?}");
    }
    let second = picture(&folder, "b.png", 20, 20);
    let pdf = helper().images_to_pdf(&[&source, &second], &Options::default(), &AtomicBool::new(false), &mut |_| {}, &mut Vec::new()).unwrap();
    assert_eq!(pdf_pages(&pdf).len(), 2);
    assert!(folder.names().iter().all(|n| !n.ends_with(".tmp")), "{:?}", folder.names());
}

fn errors_cross_over() {
    let folder = Folder::new();
    fs::write(folder.path("broken.png"), b"not a picture").unwrap();
    let e = go(&folder.path("broken.png"), Format::Jpeg).unwrap_err();
    assert!(matches!(&e, Error::Unreadable { path, .. } if path == &folder.path("broken.png")), "{e:?}");
    let big = picture(&folder, "wide.png", 17_000, 1);
    assert!(matches!(go(&big, Format::Webp), Err(Error::TooBigForFormat { width: 17_000, .. })));
    let e = Helper::new(folder.path("no such program"), [HELPER_ARG])
        .convert(&big, Format::Png, &Options::default(), &AtomicBool::new(false), &mut |_| {});
    assert!(matches!(e, Err(Error::Stopped { .. })), "{e:?}");
    assert_eq!(folder.names(), ["broken.png", "wide.png"]);
}

fn a_crash_or_no_memory_is_an_error() {
    let folder = Folder::new();
    // someone else's file that looks like one of ours stays
    fs::write(folder.path(".converting-1-0.tmp"), b"not ours").unwrap();
    for name in ["panic.png", "abort.png"] {
        fs::write(folder.path(name), b"x").unwrap();
        for format in [Format::Jpeg, Format::Pdf] {
            let e = go(&folder.path(name), format).unwrap_err();
            println!("    {name}: {e}");
            assert!(matches!(e, Error::Stopped { .. }), "{e:?}");
        }
        fs::remove_file(folder.path(name)).unwrap();
    }
    fs::write(folder.path("memory.png"), b"x").unwrap();
    let e = go(&folder.path("memory.png"), Format::Jpeg).unwrap_err();
    println!("    memory.png: {e}");
    assert!(matches!(e, Error::OutOfMemory), "{e:?}");
    assert_eq!(folder.names(), [".converting-1-0.tmp", "memory.png"]);
}

/// Cancels `after` the helper has said it is encoding, and returns how long the return took.
fn cancel_while_encoding(source: &Path, format: Format, after: Duration) -> Duration {
    let cancel = AtomicBool::new(false);
    let asked = std::sync::Mutex::new(None);
    std::thread::scope(|s| {
        let (tell, encoding) = std::sync::mpsc::channel();
        let (asked, cancel) = (&asked, &cancel);
        s.spawn(move || {
            encoding.recv().unwrap();
            std::thread::sleep(after);
            *asked.lock().unwrap() = Some(Instant::now());
            cancel.store(true, Ordering::Relaxed);
        });
        let e = helper().convert(source, format, &Options::default(), &cancel, &mut |p| {
            if p == 40 {
                tell.send(()).unwrap();
            }
        });
        let back = Instant::now();
        assert!(matches!(e, Err(Error::Cancelled)), "{e:?}");
        back - asked.lock().unwrap().expect("returned before the cancel")
    })
}

fn cancel_ends_an_encode_at_once() {
    let folder = Folder::new();
    // long enough to encode that it is still at it a moment later
    let source = picture(&folder, "big.png", 4000, 3000);
    for format in [Format::Avif, Format::Webp] {
        let took = cancel_while_encoding(&source, format, Duration::from_millis(100));
        println!("    {} cancelled: returned after {took:?}", format.label());
        assert!(took < Duration::from_millis(200), "{took:?}");
        assert_eq!(folder.names(), ["big.png"]);
    }
}

fn alive(pid: u32) -> bool {
    #[cfg(not(windows))]
    {
        // a zombie has ended: it only waits to be collected
        fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| !s.rsplit(')').next().unwrap_or("").trim_start().starts_with('Z'))
    }
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
            fn WaitForSingleObject(handle: isize, ms: u32) -> u32;
            fn CloseHandle(handle: isize) -> i32;
        }
        // SYNCHRONIZE; WAIT_TIMEOUT means still running
        // SAFETY: the handle is closed here.
        unsafe {
            let h = OpenProcess(0x0010_0000, 0, pid);
            if h == 0 {
                return false;
            }
            let running = WaitForSingleObject(h, 0) == 0x102;
            CloseHandle(h);
            running
        }
    }
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(20), "timed out: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A parent process is killed while its helper is busy: the helper goes too.
fn the_helper_ends_when_the_parent_dies() {
    let folder = Folder::new();
    let source = folder.path("stuck.png");
    fs::write(&source, b"x").unwrap();
    let mut parent = Command::new(std::env::current_exe().unwrap()).arg("--be-the-parent").arg(&source).stdout(Stdio::null()).spawn().unwrap();
    let note = folder.path("stuck.pid");
    let mut pid = 0;
    wait_for("the helper's start", || {
        pid = fs::read_to_string(&note).ok().and_then(|s| s.parse().ok()).unwrap_or(0);
        pid != 0
    });
    assert!(alive(pid));
    parent.kill().unwrap();
    parent.wait().unwrap();
    let killed = Instant::now();
    wait_for("the helper's end", || !alive(pid));
    println!("    helper gone {:?} after its parent", killed.elapsed());
    // Windows also takes the half-made file with them (write.rs)
    #[cfg(windows)]
    wait_for("the temporary file to go", || !folder.names().iter().any(|n| n.ends_with(".tmp")));
}

/// Pause: on Windows the helper stands still while `hold` says so, then carries on.
fn a_held_helper_stands_still() {
    static HOLD: AtomicBool = AtomicBool::new(false);
    let folder = Folder::new();
    let source = picture(&folder, "ticking.png", 20, 20);
    let ticks = source.with_extension("ticks");
    let count = move || fs::read_to_string(&ticks).ok().and_then(|s| s.parse::<u32>().ok());
    let watcher = std::thread::spawn(move || {
        wait_for("the first tick", || count().is_some());
        HOLD.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(500));
        let before = count();
        std::thread::sleep(Duration::from_millis(1000));
        let after = count();
        HOLD.store(false, Ordering::SeqCst);
        (before, after)
    });
    let mut helper = helper();
    helper.hold = Some(|| HOLD.load(Ordering::SeqCst));
    helper.convert(&source, Format::Png, &Options::default(), &AtomicBool::new(false), &mut |_| {}).unwrap();
    let (before, after) = watcher.join().unwrap();
    if cfg!(windows) {
        assert_eq!(before, after, "it went on while held");
    }
}

fn main() {
    if let Some(code) = convert::take_over_with(&Troubled) {
        std::process::exit(code);
    }
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.first().is_some_and(|a| a == "--be-the-parent") {
        let _ = go(Path::new(&args[1]), Format::Jpeg);
        return;
    }
    let tests: [(&str, fn()); 6] = [
        ("a_held_helper_stands_still", a_held_helper_stands_still),
        ("makes_the_same_files_as_in_process", makes_the_same_files_as_in_process),
        ("errors_cross_over", errors_cross_over),
        ("a_crash_or_no_memory_is_an_error", a_crash_or_no_memory_is_an_error),
        ("cancel_ends_an_encode_at_once", cancel_ends_an_encode_at_once),
        ("the_helper_ends_when_the_parent_dies", the_helper_ends_when_the_parent_dies),
    ];
    // one after the other: the cancel is timed
    for (name, test) in tests {
        println!("test {name} ...");
        test();
        println!("test {name} ... ok");
    }
    println!("test result: ok. {} passed (helper)", tests.len());
}
