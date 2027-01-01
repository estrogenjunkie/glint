//! The same conversions in a process of their own: the program starts itself again with
//! [`HELPER_ARG`], hands over the job and reads the progress back.
//!
//! So a crash or running out of memory in an encoder (with `panic = "abort"` either ends the
//! whole process) is an ordinary [`Error`] here, and Cancel takes effect at once, also inside an
//! encoder that cannot be asked to stop.
//!
//! The helper makes and removes no file. This side creates the temporary file, the helper only
//! fills it, and this side names it or removes it. On Windows the helper writes through this
//! side's own handle, handed over to it: the file is marked to go when its last handle closes
//! (write.rs), so it can't be opened by name.
//!
//! The helper ends with its parent: on Windows by a job object, elsewhere (and where Windows
//! refuses the job) by watching its standard input close.

use std::ffi::{OsStr, OsString};
use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use crate::encode::Cancel;
use crate::{write, Decoder, Error, Format, Options};

/// The first argument of a helper process.
pub const HELPER_ARG: &str = "--convert-helper";

/// How often the cancel flag is looked at.
const LOOK: Duration = Duration::from_millis(20);

// What the helper says: a byte, then its fields.
const PROGRESS: u8 = b'P';
const DONE: u8 = b'D';
const FAILED: u8 = b'E';
/// A picture left out of a PDF, with why.
const SKIPPED: u8 = b'S';

/// Call first thing in `main`. In a helper process this does the job and returns the exit code to
/// end with; in any other it returns None at once.
///
/// ```ignore
/// if let Some(code) = convert::take_over() {
///     std::process::exit(code);
/// }
/// ```
#[cfg(windows)]
pub fn take_over() -> Option<i32> {
    take_over_with(&crate::WicDecoder)
}

/// [`take_over`] with a reader of the caller's.
pub fn take_over_with(decoder: &dyn Decoder) -> Option<i32> {
    if std::env::args_os().nth(1)?.as_os_str() != OsStr::new(HELPER_ARG) {
        return None;
    }
    #[cfg(windows)]
    // SAFETY: a process-wide setting with constant flags. (A crash here is the parent's to report.)
    unsafe {
        use windows::Win32::System::Diagnostics::Debug::{SetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX};
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX);
    }
    Some(serve(decoder))
}

struct Job {
    format: Format,
    options: Options,
    /// End when standard input closes (where nothing else ties the helper to its parent).
    watch: bool,
    temp: PathBuf,
    /// The temporary file, already open in the helper (0: open `temp`).
    handle: u64,
    sources: Vec<PathBuf>,
}

/// Runs a conversion in a helper process. The methods block like [`crate::convert`] and take the
/// same things, except the reader: the helper has its own (see [`take_over`]).
///
/// The program started has to call [`take_over`] first thing: one that does not would start as
/// usual and answer nothing.
pub struct Helper {
    program: PathBuf,
    args: Vec<OsString>,
    /// Asked while a job runs: as long as it says true, the helper is held where it is (Pause).
    /// It has to turn false once the job is cancelled.
    pub hold: Option<fn() -> bool>,
}

impl Helper {
    /// This program again, with [`HELPER_ARG`].
    pub fn this_program() -> io::Result<Helper> {
        Ok(Helper::new(std::env::current_exe()?, [HELPER_ARG]))
    }

    /// Another program as the helper. Its first argument has to be [`HELPER_ARG`].
    pub fn new<A: Into<OsString>>(program: impl Into<PathBuf>, args: impl IntoIterator<Item = A>) -> Helper {
        Helper { program: program.into(), args: args.into_iter().map(Into::into).collect(), hold: None }
    }

    /// [`crate::convert`] in a helper process.
    pub fn convert(
        &self,
        source: &Path,
        format: Format,
        options: &Options,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u32),
    ) -> Result<PathBuf, Error> {
        self.run(vec![source.to_path_buf()], format, options, cancel, progress, &mut Vec::new())
    }

    /// [`crate::images_to_pdf`] in a helper process.
    pub fn images_to_pdf<P: AsRef<Path>>(
        &self,
        sources: &[P],
        options: &Options,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u32),
        skipped: &mut Vec<Error>,
    ) -> Result<PathBuf, Error> {
        let sources = sources.iter().map(|s| s.as_ref().to_path_buf()).collect();
        self.run(sources, Format::Pdf, options, cancel, progress, skipped)
    }

    fn run(
        &self,
        sources: Vec<PathBuf>,
        format: Format,
        options: &Options,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u32),
        skipped: &mut Vec<Error>,
    ) -> Result<PathBuf, Error> {
        let cancel = Cancel(cancel);
        let (folder, stem) = crate::target(&sources)?;
        let write_error = |error| Error::Write { folder: folder.to_path_buf(), error };
        let stopped = |why: String| Error::Stopped { why };
        progress(0);
        cancel.check()?;
        // declared before the child, so removed after the child has ended
        let mut temp = write::Temp::create(folder).map_err(write_error)?;

        let mut command = Command::new(&self.program);
        command.args(&self.args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            /// The helper never shows a console window, and gives way to what the user is doing:
            /// the encoders take every core.
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x4000;
            command.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
        }
        let mut child = Running(command.spawn().map_err(|e| stopped(format!("the helper did not start ({e})")))?);
        // the job goes out only now, so the helper cannot start work before it is tied to us
        let tie = Tie::new(&child.0);
        let handle = temp.hand_to(&child.0);
        let job = Job { format, options: *options, watch: tie.is_none(), temp: temp.path().to_path_buf(), handle, sources: sources.clone() };
        // kept open until the helper is done: closing it tells a watching helper to end
        let mut input = child.0.stdin.take().ok_or_else(|| stopped("no way to the helper".into()))?;
        let sent = send_job(&mut input, &job);

        let mut output = child.0.stdout.take().ok_or_else(|| stopped("no way from the helper".into()))?;
        let (tell, told) = mpsc::channel();
        let reader = std::thread::Builder::new().name("convert: helper".into()).spawn(move || {
            while let Ok(message) = read_message(&mut output) {
                if tell.send(message).is_err() {
                    break;
                }
            }
        });
        reader.map_err(|e| stopped(e.to_string()))?;
        let mut errors = child.0.stderr.take();
        let last_words = std::thread::Builder::new().name("convert: helper errors".into()).spawn(move || {
            let mut tail = Vec::new();
            let mut part = [0; 1024];
            while let Some(Ok(n @ 1..)) = errors.as_mut().map(|e| e.read(&mut part)) {
                tail.extend_from_slice(&part[..n]);
                let extra = tail.len().saturating_sub(4096);
                tail.drain(..extra);
            }
            String::from_utf8_lossy(&tail).into_owned()
        });
        let last_words = last_words.map_err(|e| stopped(e.to_string()))?;

        let answer = loop {
            // (returning drops `child`, which ends it, and then `temp`, which removes the file)
            cancel.check()?;
            if let Some(hold) = self.hold.filter(|hold| hold()) {
                let _frozen = Frozen::new(&child.0);
                while hold() && cancel.check().is_ok() {
                    std::thread::sleep(Duration::from_millis(100));
                }
                continue;
            }
            match told.recv_timeout(LOOK) {
                Ok(Message::Progress(p)) => progress(p),
                Ok(Message::Skipped(e)) => skipped.push(e),
                Ok(Message::Done) => break Some(Ok(())),
                Ok(Message::Failed(e)) => break Some(Err(e)),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break None,
            }
        };
        drop(input);
        let status = child.0.wait();
        match answer {
            Some(answer) => answer?,
            None => {
                let said = last_words.join().unwrap_or_default();
                // what Rust prints before it aborts for lack of memory
                if said.contains("memory allocation of") {
                    return Err(Error::OutOfMemory);
                }
                let how = status.map_or_else(|e| e.to_string(), |s| s.to_string());
                sent.map_err(|e| stopped(format!("the job did not reach the helper ({e}), {how}")))?;
                return Err(stopped(how));
            }
        }
        cancel.check()?;
        let path = temp.publish(folder, stem, format.ext()).map_err(write_error)?;
        progress(100);
        Ok(path)
    }
}

/// A child process that does not outlive this value.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        // both do nothing for one that has ended and been waited for
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The helper's threads stopped where they are, for as long as this lives (Pause). Should this
/// process end meanwhile, the job object still ends the helper.
#[cfg(windows)]
struct Frozen(Vec<windows::Win32::Foundation::HANDLE>);

#[cfg(windows)]
impl Frozen {
    fn new(child: &Child) -> Frozen {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32};
        use windows::Win32::System::Threading::{OpenThread, SuspendThread, THREAD_SUSPEND_RESUME};
        let mut held = Vec::new();
        // SAFETY: the snapshot is walked with a properly sized entry and closed; each thread handle
        // is kept until the drop below.
        unsafe {
            let Ok(shot) = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) else { return Frozen(held) };
            let mut entry = THREADENTRY32 { dwSize: std::mem::size_of::<THREADENTRY32>() as u32, ..Default::default() };
            let mut more = Thread32First(shot, &mut entry).is_ok();
            while more {
                if entry.th32OwnerProcessID == child.id() {
                    if let Ok(thread) = OpenThread(THREAD_SUSPEND_RESUME, false, entry.th32ThreadID) {
                        SuspendThread(thread);
                        held.push(thread);
                    }
                }
                more = Thread32Next(shot, &mut entry).is_ok();
            }
            let _ = CloseHandle(shot);
        }
        Frozen(held)
    }
}

#[cfg(windows)]
impl Drop for Frozen {
    fn drop(&mut self) {
        for &thread in &self.0 {
            // SAFETY: our own handles, each resumed and closed once.
            unsafe {
                windows::Win32::System::Threading::ResumeThread(thread);
                let _ = windows::Win32::Foundation::CloseHandle(thread);
            }
        }
    }
}

/// (Elsewhere, only in the tests, the helper runs on.)
#[cfg(not(windows))]
struct Frozen;

#[cfg(not(windows))]
impl Frozen {
    fn new(_: &Child) -> Frozen {
        Frozen
    }
}

/// Windows ends the helper when this is closed, which it also does when this process dies.
#[cfg(windows)]
struct Tie(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Tie {
    fn new(child: &Child) -> Option<Tie> {
        use std::os::windows::io::AsRawHandle;
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::JobObjects::*;
        // SAFETY: a fresh unnamed job object with a properly sized limit struct; the child's
        // handle is alive.
        unsafe {
            let tie = Tie(CreateJobObjectW(None, PCWSTR::null()).ok()?);
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
            SetInformationJobObject(tie.0, JobObjectExtendedLimitInformation, &limits as *const _ as *const _, size).ok()?;
            AssignProcessToJobObject(tie.0, HANDLE(child.as_raw_handle())).ok()?;
            Some(tie)
        }
    }
}

#[cfg(windows)]
impl Drop for Tie {
    fn drop(&mut self) {
        // SAFETY: our own handle, closed once.
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(not(windows))]
struct Tie;

#[cfg(not(windows))]
impl Tie {
    fn new(_: &Child) -> Option<Tie> {
        None
    }
}

/// The helper's side: reads the job from standard input, does it, says how it went.
fn serve(decoder: &dyn Decoder) -> i32 {
    let Ok(job) = read_job(&mut io::stdin().lock()) else { return 2 };
    if job.watch {
        let _ = std::thread::Builder::new().name("convert: parent".into()).spawn(|| {
            let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
            std::process::exit(3);
        });
    }
    let say = |bytes: &[u8]| {
        let mut out = io::stdout().lock();
        out.write_all(bytes).and_then(|()| out.flush())
    };
    let mut skipped = Vec::new();
    let result = work(decoder, &job, &mut |p| {
        let _ = say(&[PROGRESS, p.min(100) as u8]);
    }, &mut skipped);
    for e in &skipped {
        let mut message = failure(e);
        message[0] = SKIPPED;
        let _ = say(&message);
    }
    let message = match result {
        Ok(()) => vec![DONE],
        Err(e) => failure(&e),
    };
    match say(&message) {
        Ok(()) => 0,
        Err(_) => 2,
    }
}

fn work(decoder: &dyn Decoder, job: &Job, progress: &mut dyn FnMut(u32), skipped: &mut Vec<Error>) -> Result<(), Error> {
    let (folder, _) = crate::target(&job.sources)?;
    let write_error = |error| Error::Write { folder: folder.to_path_buf(), error };
    // the parent made it; if it is gone, nothing is created in its place
    let mut file = match job.handle {
        #[cfg(windows)]
        // SAFETY: the parent put this handle in this process for it alone.
        handle @ 1.. => unsafe { std::os::windows::io::FromRawHandle::from_raw_handle(handle as usize as *mut _) },
        _ => OpenOptions::new().write(true).truncate(true).open(&job.temp).map_err(write_error)?,
    };
    // the parent ends this process to cancel, so the flag stays unset
    let never = AtomicBool::new(false);
    crate::fill(&job.sources, job.format, decoder, &job.options, Cancel(&never), progress, &mut file, skipped)?;
    file.sync_all().map_err(write_error)
}

// What goes over the pipes: numbers little end first, text and paths with their length before.

fn put(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
}

fn put_path(out: &mut Vec<u8>, path: &Path) {
    #[cfg(unix)]
    let bytes = std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()).to_vec();
    #[cfg(windows)]
    let bytes: Vec<u8> = std::os::windows::ffi::OsStrExt::encode_wide(path.as_os_str()).flat_map(u16::to_le_bytes).collect();
    put(out, &bytes);
}

fn take<const N: usize>(from: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    from.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn byte(from: &mut impl Read) -> io::Result<u8> {
    Ok(take::<1>(from)?[0])
}

fn number(from: &mut impl Read) -> io::Result<u32> {
    Ok(u32::from_le_bytes(take(from)?))
}

fn long(from: &mut impl Read) -> io::Result<u64> {
    Ok(u64::from_le_bytes(take(from)?))
}

fn bytes(from: &mut impl Read) -> io::Result<Vec<u8>> {
    let length = number(from)?;
    let mut out = Vec::new();
    from.take(u64::from(length)).read_to_end(&mut out)?;
    if out.len() != length as usize {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(out)
}

fn text(from: &mut impl Read) -> io::Result<String> {
    Ok(String::from_utf8_lossy(&bytes(from)?).into_owned())
}

fn path(from: &mut impl Read) -> io::Result<PathBuf> {
    let bytes = bytes(from)?;
    #[cfg(unix)]
    let name: OsString = std::os::unix::ffi::OsStringExt::from_vec(bytes);
    #[cfg(windows)]
    let name: OsString = {
        let wide: Vec<u16> = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
        std::os::windows::ffi::OsStringExt::from_wide(&wide)
    };
    Ok(name.into())
}

fn format_from(n: u8) -> io::Result<Format> {
    Format::ALL.get(usize::from(n)).copied().ok_or_else(|| io::ErrorKind::InvalidData.into())
}

fn format_number(format: Format) -> u8 {
    Format::ALL.iter().position(|&f| f == format).unwrap_or(0) as u8
}

fn send_job(to: &mut impl Write, job: &Job) -> io::Result<()> {
    let mut out = vec![format_number(job.format), job.options.quality, u8::from(job.options.download), u8::from(job.watch)];
    out.extend_from_slice(&job.options.max_pixels.to_le_bytes());
    put_path(&mut out, &job.temp);
    out.extend_from_slice(&job.handle.to_le_bytes());
    out.extend_from_slice(&(job.sources.len() as u32).to_le_bytes());
    for source in &job.sources {
        put_path(&mut out, source);
    }
    to.write_all(&out)?;
    to.flush()
}

fn read_job(from: &mut impl Read) -> io::Result<Job> {
    let format = format_from(byte(from)?)?;
    let (quality, download, watch) = (byte(from)?, byte(from)? != 0, byte(from)? != 0);
    let options = Options { quality, download, max_pixels: long(from)? };
    let temp = path(from)?;
    let handle = long(from)?;
    let sources = (0..number(from)?).map(|_| path(from)).collect::<io::Result<_>>()?;
    Ok(Job { format, options, watch, temp, handle, sources })
}

/// An error as the helper sends it.
fn failure(error: &Error) -> Vec<u8> {
    let mut out = vec![FAILED];
    match error {
        Error::Cancelled => out.push(0),
        Error::Unreadable { path, why } => {
            out.push(1);
            put_path(&mut out, path);
            put(&mut out, why.as_bytes());
        }
        Error::TooLarge { path, width, height, limit } => {
            out.push(2);
            put_path(&mut out, path);
            out.extend_from_slice(&width.to_le_bytes());
            out.extend_from_slice(&height.to_le_bytes());
            out.extend_from_slice(&limit.to_le_bytes());
        }
        Error::TooBigForFormat { format, width, height } => {
            out.extend_from_slice(&[3, format_number(*format)]);
            out.extend_from_slice(&width.to_le_bytes());
            out.extend_from_slice(&height.to_le_bytes());
        }
        Error::OutOfMemory => out.push(4),
        Error::Encode { format, why } => {
            out.extend_from_slice(&[5, format_number(*format)]);
            put(&mut out, why.as_bytes());
        }
        Error::Write { folder, error } => {
            out.push(6);
            put_path(&mut out, folder);
            // the system's number keeps its meaning (disk full and the like); 0 is none
            out.extend_from_slice(&error.raw_os_error().unwrap_or(0).to_le_bytes());
            put(&mut out, error.to_string().as_bytes());
        }
        Error::NoSources => out.push(7),
        Error::OnlineOnly { path } => {
            out.push(8);
            put_path(&mut out, path);
        }
        Error::Stopped { why } => {
            out.push(9);
            put(&mut out, why.as_bytes());
        }
    }
    out
}

fn read_failure(from: &mut impl Read) -> io::Result<Error> {
    Ok(match byte(from)? {
        0 => Error::Cancelled,
        1 => Error::Unreadable { path: path(from)?, why: text(from)? },
        2 => Error::TooLarge { path: path(from)?, width: number(from)?, height: number(from)?, limit: long(from)? },
        3 => Error::TooBigForFormat { format: format_from(byte(from)?)?, width: number(from)?, height: number(from)? },
        4 => Error::OutOfMemory,
        5 => Error::Encode { format: format_from(byte(from)?)?, why: text(from)? },
        6 => {
            let folder = path(from)?;
            let code = i32::from_le_bytes(take(from)?);
            let said = text(from)?;
            let error = if code == 0 { io::Error::other(said) } else { io::Error::from_raw_os_error(code) };
            Error::Write { folder, error }
        }
        7 => Error::NoSources,
        8 => Error::OnlineOnly { path: path(from)? },
        9 => Error::Stopped { why: text(from)? },
        _ => return Err(io::ErrorKind::InvalidData.into()),
    })
}

enum Message {
    Progress(u32),
    Done,
    Failed(Error),
    Skipped(Error),
}

/// Anything that is not a message ends the reading, and so counts as a helper that stopped.
fn read_message(from: &mut impl Read) -> io::Result<Message> {
    Ok(match byte(from)? {
        PROGRESS => Message::Progress(u32::from(byte(from)?.min(99))),
        DONE => Message::Done,
        FAILED => Message::Failed(read_failure(from)?),
        SKIPPED => Message::Skipped(read_failure(from)?),
        _ => return Err(io::ErrorKind::InvalidData.into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_error_comes_back_as_it_was() {
        let path = PathBuf::from("a folder/ä picture.png");
        let (width, height, format) = (70_000, 3, Format::Avif);
        for error in [
            Error::Cancelled,
            Error::Unreadable { path: path.clone(), why: "cut short".into() },
            Error::TooLarge { path: path.clone(), width, height, limit: 1 << 40 },
            Error::TooBigForFormat { format, width, height },
            Error::OutOfMemory,
            Error::Encode { format, why: "no".into() },
            Error::Write { folder: path.clone(), error: io::Error::from_raw_os_error(28) },
            Error::NoSources,
            Error::OnlineOnly { path: path.clone() },
            Error::Stopped { why: "gone".into() },
        ] {
            let sent = failure(&error);
            let Ok(Message::Failed(back)) = read_message(&mut &sent[..]) else { panic!("{error:?}") };
            assert_eq!(format!("{back:?}"), format!("{error:?}"));
        }
    }

    #[test]
    fn a_job_comes_back_as_it_was() {
        let job = Job {
            format: Format::Pdf,
            options: Options { quality: 71, max_pixels: 5, download: true },
            watch: true,
            temp: "t".into(),
            handle: 7,
            sources: vec!["ü 1".into(), "2".into()],
        };
        let mut sent = Vec::new();
        send_job(&mut sent, &job).unwrap();
        let back = read_job(&mut &sent[..]).unwrap();
        assert_eq!((back.format, back.options.quality, back.options.max_pixels, back.options.download, back.watch), (Format::Pdf, 71, 5, true, true));
        assert_eq!((back.temp, back.handle, back.sources), (job.temp, 7, job.sources));
    }
}
