//! A decoder in Rust standing in for Windows', and helpers for the tests.
#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use convert::{Decoder, Error, Format, Options, Picture, Pixels};
use image::{ColorType, DynamicImage, ImageDecoder, ImageReader, RgbaImage};

pub struct RustDecoder;

impl Decoder for RustDecoder {
    fn decode(&self, path: &Path, max_pixels: u64, _cancel: &AtomicBool) -> Result<Picture, Error> {
        let fail = |e: String| Error::Unreadable { path: path.to_path_buf(), why: e };
        let mut reader = ImageReader::open(path).and_then(|r| r.with_guessed_format()).map_err(|e| fail(e.to_string()))?;
        reader.no_limits();
        let mut decoder = reader.into_decoder().map_err(|e| fail(e.to_string()))?;
        let (width, height) = decoder.dimensions();
        if width as u64 * height as u64 > max_pixels {
            return Err(Error::TooLarge { path: path.to_path_buf(), width, height, limit: max_pixels });
        }
        let orientation = decoder.orientation().map(|o| o.to_exif()).unwrap_or(1);
        let profile = decoder.icc_profile().ok().flatten();
        let deep = matches!(decoder.color_type(), ColorType::L16 | ColorType::La16 | ColorType::Rgb16 | ColorType::Rgba16);
        let image = DynamicImage::from_decoder(decoder).map_err(|e| fail(e.to_string()))?;
        let pixels = if deep { Pixels::Sixteen(image.into_rgba16().into_raw()) } else { Pixels::Eight(image.into_rgba8().into_raw()) };
        Ok(Picture { width, height, pixels, orientation, profile })
    }
}

/// An empty folder of its own, removed when dropped.
pub struct Folder(pub PathBuf);

impl Folder {
    pub fn new() -> Folder {
        static N: AtomicU32 = AtomicU32::new(0);
        let p = std::env::temp_dir().join(format!("convert-test-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        Folder(p)
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// The names in the folder, sorted.
    pub fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A smooth gradient; with `alpha`, the top left quarter is see-through.
pub fn gradient(w: u32, h: u32, alpha: bool) -> RgbaImage {
    RgbaImage::from_fn(w, h, |x, y| {
        let a = if alpha && x < w / 2 && y < h / 2 { 0 } else { 255 };
        image::Rgba([(x * 200 / w.max(1)) as u8 + 20, (y * 200 / h.max(1)) as u8 + 20, 120, a])
    })
}

pub fn run(source: &Path, format: Format) -> Result<PathBuf, Error> {
    convert::convert(source, format, &RustDecoder, &Options::default(), &AtomicBool::new(false), &mut |_| {})
}

/// Whether this build of the tests can read AVIF back (it needs the dav1d library).
pub const READS_AVIF: bool = cfg!(not(windows));

/// Reads any written picture except a PDF back as RGBA.
pub fn read_back(path: &Path) -> RgbaImage {
    if path.extension().unwrap() == "jxl" {
        let image = jxl_oxide::JxlImage::builder().open(path).expect("opens");
        let render = image.render_frame(0).expect("renders");
        let buffer = render.image_all_channels();
        let (w, h, n) = (buffer.width(), buffer.height(), buffer.channels());
        let data = buffer.buf();
        return RgbaImage::from_fn(w as u32, h as u32, |x, y| {
            let at = (y as usize * w + x as usize) * n;
            let v = |c: usize| (data[at + c].clamp(0.0, 1.0) * 255.0).round() as u8;
            image::Rgba([v(0), v(1), v(2), if n > 3 { v(3) } else { 255 }])
        });
    }
    let mut reader = ImageReader::open(path).unwrap().with_guessed_format().unwrap();
    reader.no_limits();
    reader.decode().unwrap_or_else(|e| panic!("{}: {e}", path.display())).into_rgba8()
}

/// The pages of a PDF: width, height and the picture's RGB pixels.
pub fn pdf_pages(path: &Path) -> Vec<(u32, u32, Vec<u8>)> {
    let doc = lopdf::Document::load(path).expect("the PDF opens");
    let pages = doc.get_pages();
    pages
        .values()
        .map(|&id| {
            let page = doc.get_object(id).unwrap().as_dict().unwrap();
            let resources = page.get(b"Resources").unwrap().as_dict().unwrap();
            let image_id = resources.get(b"XObject").unwrap().as_dict().unwrap().get(b"Im0").unwrap().as_reference().unwrap();
            let stream = doc.get_object(image_id).unwrap().as_stream().unwrap();
            let number = |k: &[u8]| stream.dict.get(k).unwrap().as_i64().unwrap() as u32;
            let filter = stream.dict.get(b"Filter").unwrap().as_name().unwrap().to_vec();
            let rgb = if filter == b"DCTDecode" {
                image::load_from_memory(&stream.content).unwrap().into_rgb8().into_raw()
            } else {
                stream.decompressed_content().unwrap()
            };
            (number(b"Width"), number(b"Height"), rgb)
        })
        .collect()
}

/// The mean difference of the colour values of the pixels that are seen.
pub fn difference(a: &RgbaImage, b: &RgbaImage) -> f64 {
    assert_eq!(a.dimensions(), b.dimensions());
    let (mut sum, mut n) = (0u64, 0u64);
    for (p, q) in a.pixels().zip(b.pixels()) {
        if p[3] == 255 {
            for c in 0..3 {
                sum += p[c].abs_diff(q[c]) as u64;
                n += 1;
            }
        }
    }
    sum as f64 / n.max(1) as f64
}

/// Wine stands in for Windows in some places: its JPEG reader gives no EXIF notes, and its JPEG
/// and PNG readers give no colour profile.
#[cfg(windows)]
pub fn under_wine() -> bool {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleA(name: *const u8) -> isize;
        fn GetProcAddress(module: isize, name: *const u8) -> usize;
    }
    // SAFETY: both names are NUL-terminated; ntdll is always loaded.
    unsafe { GetProcAddress(GetModuleHandleA(b"ntdll.dll\0".as_ptr()), b"wine_get_version\0".as_ptr()) != 0 }
}
#[cfg(not(windows))]
pub fn under_wine() -> bool {
    false
}
