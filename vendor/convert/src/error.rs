use std::fmt;
use std::io;
use std::path::PathBuf;

use crate::Format;

/// Why a conversion made no file.
#[derive(Debug)]
pub enum Error {
    /// The cancel flag was set.
    Cancelled,
    /// The source is missing, broken or of a kind the decoder cannot read.
    Unreadable { path: PathBuf, why: String },
    /// The source is a cloud file that is not on this computer, and [`crate::Options::download`]
    /// is off.
    OnlineOnly { path: PathBuf },
    /// The source says it has more pixels than the limit.
    TooLarge { path: PathBuf, width: u32, height: u32, limit: u64 },
    /// The picture is too wide, tall or big to be written as the format.
    TooBigForFormat { format: Format, width: u32, height: u32 },
    OutOfMemory,
    /// The writer of the format failed.
    Encode { format: Format, why: String },
    /// The new file could not be written in `folder`.
    Write { folder: PathBuf, error: io::Error },
    /// The helper process ([`crate::Helper`]) could not be started, or ended without an answer
    /// (it crashed or was ended from outside).
    Stopped { why: String },
    /// An empty list of sources.
    NoSources,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = |p: &PathBuf| p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned();
        match self {
            Error::Cancelled => f.write_str("cancelled"),
            Error::Unreadable { path, why } => write!(f, "{} could not be read as a picture: {why}", name(path)),
            Error::OnlineOnly { path } => write!(f, "{} is only online and was not downloaded", name(path)),
            Error::TooLarge { path, width, height, .. } => write!(f, "{} is too large ({width} x {height})", name(path)),
            Error::TooBigForFormat { format, width, height } => write!(f, "a picture of {width} x {height} is too large to write as {}", format.label()),
            Error::OutOfMemory => f.write_str("not enough memory"),
            Error::Encode { format, why } => write!(f, "the {} file could not be made: {why}", format.label()),
            Error::Write { folder, error } => write!(f, "could not write in {}: {error}", folder.display()),
            Error::Stopped { why } => write!(f, "the conversion stopped unexpectedly: {why}"),
            Error::NoSources => f.write_str("no pictures given"),
        }
    }
}

impl std::error::Error for Error {}
