//! Turns a picture into another format, or into a PDF, as a new file next to the original.
//!
//! The source is read through a [`Decoder`]. On Windows that is [`WicDecoder`], Windows' own
//! imaging, and JPEG is written by Windows there too.
//!
//! [`Helper`] runs a conversion in a process of its own, so that a crash in an encoder is an
//! [`Error`] and Cancel takes effect at once. A program that uses it calls `take_over` first thing
//! in `main`.
//!
//! What the result keeps: the picture, turned upright, and its transparency where the format has it
//! (on white for JPEG, BMP and PDF). 16 bits a channel stay only in PNG and TIFF. An animation
//! gives its first frame. A picture with its own colour profile is converted to sRGB, so
//! its colours stay right without one. So is one that only names its colour space (named.rs), and
//! a CMYK picture is converted with its profile, or Windows' own for print.
//!
//! Camera notes (EXIF: date, camera, place) and XMP go into JPEG, PNG, WebP, JPEG XL and TIFF, and
//! the EXIF into AVIF too, made true of the new pixels (notes.rs). BMP, GIF, ICO, QOI and PDF
//! files get none.

mod colour;
mod cut;
mod encode;
mod error;
mod helper;
mod named;
mod notes;
mod pdf;
mod pixels;
#[cfg(windows)]
mod wic;
mod write;

use std::ffi::OsStr;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

pub use error::Error;
pub use helper::{Helper, HELPER_ARG};
#[cfg(windows)]
pub use helper::take_over;
pub use helper::take_over_with;
pub use pixels::{Picture, Pixels};
#[cfg(windows)]
pub use wic::WicDecoder;

use encode::Cancel;

/// Reads a source file into pixels.
///
/// On Windows, [`WicDecoder`] and the writers start COM themselves where the thread has not.
pub trait Decoder {
    /// The first frame of `path`, not yet turned. A file that says it has more than `max_pixels`
    /// pixels is refused ([`Error::TooLarge`]) before memory is taken for them.
    fn decode(&self, path: &Path, max_pixels: u64, cancel: &AtomicBool) -> Result<Picture, Error>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    Jpeg,
    Png,
    Webp,
    Avif,
    Jxl,
    Tiff,
    Bmp,
    Gif,
    Ico,
    Qoi,
    Pdf,
}

impl Format {
    /// Every target, in menu order.
    pub const ALL: [Format; 11] =
        [Self::Jpeg, Self::Png, Self::Webp, Self::Avif, Self::Jxl, Self::Tiff, Self::Bmp, Self::Gif, Self::Ico, Self::Qoi, Self::Pdf];

    /// The new file's extension, without the dot.
    pub fn ext(self) -> &'static str {
        match self {
            Self::Jpeg => "jpg",
            Self::Png => "png",
            Self::Webp => "webp",
            Self::Avif => "avif",
            Self::Jxl => "jxl",
            Self::Tiff => "tif",
            Self::Bmp => "bmp",
            Self::Gif => "gif",
            Self::Ico => "ico",
            Self::Qoi => "qoi",
            Self::Pdf => "pdf",
        }
    }

    /// The name to show.
    pub fn label(self) -> &'static str {
        match self {
            Self::Jpeg => "JPEG",
            Self::Png => "PNG",
            Self::Webp => "WebP",
            Self::Avif => "AVIF",
            Self::Jxl => "JPEG XL",
            Self::Tiff => "TIFF",
            Self::Bmp => "BMP",
            Self::Gif => "GIF",
            Self::Ico => "ICO",
            Self::Qoi => "QOI",
            Self::Pdf => "PDF",
        }
    }

    /// The format a file with this extension already is (any case, no dot).
    pub fn of_ext(ext: &str) -> Option<Self> {
        let ext = ext.to_ascii_lowercase();
        Some(match ext.as_str() {
            "jpg" | "jpeg" | "jpe" | "jfif" => Self::Jpeg,
            "png" => Self::Png,
            "webp" => Self::Webp,
            "avif" => Self::Avif,
            "jxl" => Self::Jxl,
            "tif" | "tiff" => Self::Tiff,
            "bmp" | "dib" => Self::Bmp,
            "gif" => Self::Gif,
            "ico" => Self::Ico,
            "qoi" => Self::Qoi,
            "pdf" => Self::Pdf,
            _ => return None,
        })
    }

    /// Whether [`Options::quality`] changes the result.
    pub fn has_quality(self) -> bool {
        matches!(self, Self::Jpeg | Self::Webp | Self::Avif | Self::Jxl | Self::Pdf)
    }

    /// The widest and tallest the format holds.
    fn max_side(self) -> u32 {
        match self {
            Self::Webp => 16_383,
            Self::Jpeg | Self::Gif | Self::Avif => 65_535,
            _ => u32::MAX,
        }
    }

    /// The most pixels the format's encoder is given, whatever [`Options::max_pixels`] says. The
    /// AVIF and JPEG XL encoders take about 50 bytes of memory a pixel, and running out of memory
    /// ends the whole program.
    fn max_pixels(self) -> u64 {
        match self {
            Self::Avif | Self::Jxl => 64_000_000,
            _ => u64::MAX,
        }
    }
}

/// The formats to offer for files with these extensions, the one they all already are last.
/// Empty when the list is empty or holds something that is not offered as a source.
pub fn menu_formats<'a>(extensions: impl IntoIterator<Item = &'a str>) -> Vec<Format> {
    let mut own: Option<Option<Format>> = None;
    for ext in extensions {
        if !is_source(ext) {
            return Vec::new();
        }
        let this = Format::of_ext(ext);
        own = Some(match own {
            Some(before) if before != this => None,
            _ => this,
        });
    }
    let Some(own) = own else { return Vec::new() };
    let mut out: Vec<Format> = Format::ALL.into_iter().filter(|f| Some(*f) != own).collect();
    out.extend(own);
    out
}

/// Whether a file with this extension is offered as a source: the kinds Windows reads by itself or
/// with a codec from the Store (WebP, AVIF, HEIC, JPEG XL). Not QOI: Windows has no reader for it.
pub fn is_source(ext: &str) -> bool {
    const SOURCES: [&str; 15] = ["jpg", "jpeg", "jpe", "jfif", "png", "webp", "avif", "jxl", "tif", "tiff", "bmp", "dib", "gif", "ico", "heic"];
    SOURCES.iter().any(|s| ext.eq_ignore_ascii_case(s)) || ext.eq_ignore_ascii_case("heif")
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// 1 to 100 for the formats that [`Format::has_quality`]. WebP at 100 is lossless.
    pub quality: u8,
    /// Sources with more pixels than this are refused.
    pub max_pixels: u64,
    /// Read cloud files that are only online, which downloads them. Off, such a source gives
    /// [`Error::OnlineOnly`] before anything of it is read (Windows).
    pub download: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { quality: 90, max_pixels: 100_000_000, download: false }
    }
}

/// Whether these Windows file attributes mean that the file's contents are not on this computer:
/// FILE_ATTRIBUTE_OFFLINE, RECALL_ON_OPEN or RECALL_ON_DATA_ACCESS.
pub fn is_online_only(attributes: u32) -> bool {
    attributes & (0x1000 | 0x4_0000 | 0x40_0000) != 0
}

/// Refuses a source that reading would download. Asking for the attributes downloads nothing.
#[cfg(windows)]
fn check_here(source: &Path, options: &Options) -> Result<(), Error> {
    use std::os::windows::fs::MetadataExt;
    if options.download {
        return Ok(());
    }
    // the file itself first; a link is then followed to the file it stands for
    let notes = std::fs::symlink_metadata(source).and_then(|m| if m.is_symlink() { std::fs::metadata(source) } else { Ok(m) });
    match notes {
        Ok(notes) if is_online_only(notes.file_attributes()) => Err(Error::OnlineOnly { path: source.to_path_buf() }),
        // (a missing file is the reader's to report)
        _ => Ok(()),
    }
}

#[cfg(not(windows))]
fn check_here(_: &Path, _: &Options) -> Result<(), Error> {
    Ok(())
}

/// Reads `source`, turns it upright.
fn read(source: &Path, decoder: &dyn Decoder, options: &Options, cancel: Cancel) -> Result<Picture, Error> {
    cancel.check()?;
    check_here(source, options)?;
    let mut picture = decoder.decode(source, options.max_pixels, cancel.0)?;
    cancel.check()?;
    if !picture.is_consistent() {
        return Err(Error::Unreadable { path: source.to_path_buf(), why: "the decoded size does not fit the data".into() });
    }
    if picture.width as u64 * picture.height as u64 > options.max_pixels {
        return Err(Error::TooLarge { path: source.to_path_buf(), width: picture.width, height: picture.height, limit: options.max_pixels });
    }
    if cut::cut_short(source) {
        return Err(Error::Unreadable { path: source.to_path_buf(), why: "the file is cut short".into() });
    }
    // a file may only name its colour space
    picture.profile = named::profile(source, picture.profile.take());
    colour::to_srgb(&mut picture, cancel)?;
    picture.upright()
}

/// Whether `source` is a camera's kind of file (the AVIF writer treats drawings differently).
fn is_camera(source: &Path) -> bool {
    let ext = source.extension().and_then(OsStr::to_str).unwrap_or("");
    Format::of_ext(ext) == Some(Format::Jpeg) || ext.eq_ignore_ascii_case("heic") || ext.eq_ignore_ascii_case("heif")
}

fn folder_and_stem(source: &Path) -> (&Path, &OsStr) {
    let folder = source.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    (folder, source.file_stem().unwrap_or_default())
}

/// Where the result of these sources goes: the folder, and the name before the extension.
/// A PDF of several pictures is named after their folder.
fn target<P: AsRef<Path>>(sources: &[P]) -> Result<(&Path, &OsStr), Error> {
    let first = sources.first().ok_or(Error::NoSources)?.as_ref();
    let (folder, stem) = folder_and_stem(first);
    let stem = match folder.file_name() {
        Some(name) if sources.len() > 1 => name,
        _ => stem,
    };
    Ok((folder, stem))
}

/// Writes `source` as a new file of `format` next to it and returns that file's path. Nothing is
/// ever replaced: a taken name gets " (2)", " (3)" and so on. `progress` is told 0 to 100.
///
/// The cancel flag is looked at between the steps and during most writers, not inside the WebP,
/// AVIF and JPEG XL encoders: a cancel there takes effect when the encoder returns. A crash or
/// running out of memory in here ends the program. [`Helper`] does the same work in a process of
/// its own, where neither is so.
pub fn convert(
    source: &Path,
    format: Format,
    decoder: &dyn Decoder,
    options: &Options,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u32),
) -> Result<PathBuf, Error> {
    in_place(&[source], format, decoder, options, cancel, progress, &mut Vec::new())
}

/// Writes one PDF with a page for each of `sources`, in the order given, next to the first. It is
/// named after that picture, or after its folder when there are several. A source that cannot be
/// read is left out and put in `skipped`; when none can be read there is no PDF, and the first
/// one's error. `progress` is told 0 to 100.
pub fn images_to_pdf<P: AsRef<Path>>(
    sources: &[P],
    decoder: &dyn Decoder,
    options: &Options,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u32),
    skipped: &mut Vec<Error>,
) -> Result<PathBuf, Error> {
    in_place(sources, Format::Pdf, decoder, options, cancel, progress, skipped)
}

/// The whole conversion in this process: a temporary file, filled, then given its name.
fn in_place<P: AsRef<Path>>(
    sources: &[P],
    format: Format,
    decoder: &dyn Decoder,
    options: &Options,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u32),
    skipped: &mut Vec<Error>,
) -> Result<PathBuf, Error> {
    let cancel = Cancel(cancel);
    let (folder, stem) = target(sources)?;
    let write_error = |error| Error::Write { folder: folder.to_path_buf(), error };
    progress(0);
    // taken before the slow part, so that a folder that cannot be written fails at once
    let mut temp = write::Temp::create(folder).map_err(write_error)?;
    fill(sources, format, decoder, options, cancel, progress, temp.file().map_err(write_error)?, skipped)?;
    cancel.check()?;
    let path = temp.publish(folder, stem, format.ext()).map_err(write_error)?;
    progress(100);
    Ok(path)
}

#[allow(clippy::too_many_arguments)]
/// Writes the whole result into `out`. A format other than PDF takes the one source.
fn fill<P: AsRef<Path>>(
    sources: &[P],
    format: Format,
    decoder: &dyn Decoder,
    options: &Options,
    cancel: Cancel,
    progress: &mut dyn FnMut(u32),
    out: &mut File,
    skipped: &mut Vec<Error>,
) -> Result<(), Error> {
    let (folder, stem) = target(sources)?;
    let write_error = |error| Error::Write { folder: folder.to_path_buf(), error };
    if format == Format::Pdf {
        return fill_pdf(sources, decoder, options, cancel, progress, out, &stem.to_string_lossy(), skipped);
    }
    let source = sources[0].as_ref();
    let mut picture = read(source, decoder, options, cancel)?;
    let (width, height) = (picture.width, picture.height);
    // (an icon is made smaller, so any size goes)
    if (format != Format::Ico && width.max(height) > format.max_side()) || width as u64 * height as u64 > format.max_pixels() {
        return Err(Error::TooBigForFormat { format, width, height });
    }
    if !matches!(format, Format::Png | Format::Tiff) {
        picture = picture.into_eight()?;
    }
    progress(40);
    let notes = notes::read(source, picture.width, picture.height);
    let bytes = encode::encode(&picture, format, options.quality, is_camera(source), &notes, cancel)?;
    drop(picture);
    progress(90);
    for part in bytes.chunks(1 << 20) {
        cancel.check()?;
        out.write_all(part).map_err(write_error)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn fill_pdf<P: AsRef<Path>>(
    sources: &[P],
    decoder: &dyn Decoder,
    options: &Options,
    cancel: Cancel,
    progress: &mut dyn FnMut(u32),
    out: &mut File,
    title: &str,
    skipped: &mut Vec<Error>,
) -> Result<(), Error> {
    let (folder, _) = target(sources)?;
    let write_error = |error| Error::Write { folder: folder.to_path_buf(), error };
    let mut pages = 0;
    let mut pdf = pdf::Pdf::new(BufWriter::new(out)).map_err(write_error)?;
    for (i, source) in sources.iter().enumerate() {
        let source = source.as_ref();
        let picture = match read(source, decoder, options, cancel).and_then(Picture::into_eight) {
            Ok(picture) => picture,
            // this one picture's trouble: the others still make their PDF
            Err(e @ (Error::Unreadable { .. } | Error::OnlineOnly { .. } | Error::TooLarge { .. })) => {
                skipped.push(e);
                continue;
            }
            Err(e) => return Err(e),
        };
        let (w, h) = (picture.width, picture.height);
        let rgb = encode::flat_rgb(&picture)?;
        drop(picture);
        // drawings and screenshots keep every pixel; photographs stay small as JPEG
        let ext = source.extension().and_then(OsStr::to_str).unwrap_or("");
        let exact = !matches!(Format::of_ext(ext), Some(Format::Jpeg | Format::Webp | Format::Avif | Format::Jxl) | None)
            && w as u64 * h as u64 <= 24_000_000
            || w.max(h) > Format::Jpeg.max_side();
        if exact {
            pdf.page(w, h, pdf::Stored::Exact(&rgb)).map_err(write_error)?;
        } else {
            let jpeg = encode::basic::jpeg(w, h, &rgb, options.quality.clamp(1, 100), cancel)?;
            pdf.page(w, h, pdf::Stored::Jpeg(&jpeg)).map_err(write_error)?;
        }
        pages += 1;
        progress(((i + 1) * 99 / sources.len()) as u32);
    }
    if pages == 0 && !skipped.is_empty() {
        return Err(skipped.remove(0));
    }
    pdf.finish(title).map_err(write_error)?;
    Ok(())
}
