//! One function per format: an upright picture in, the whole file as bytes out.

mod avif;
mod bmp;
mod gif;
mod ico;
mod png;
#[cfg(not(windows))]
pub(crate) mod portable;
mod qoi;
mod tiff;

#[cfg(not(windows))]
pub(crate) use portable as basic;
#[cfg(windows)]
pub(crate) use crate::wic as basic;

use std::sync::atomic::{AtomicBool, Ordering};

use crate::notes::Notes;
use crate::pixels::{self, Picture, Pixels};
use crate::{Error, Format};

#[derive(Clone, Copy)]
pub(crate) struct Cancel<'a>(pub(crate) &'a AtomicBool);

impl Cancel<'_> {
    pub(crate) fn check(self) -> Result<(), Error> {
        if self.0.load(Ordering::Relaxed) {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// The picture in 8 bits on white, as RGB.
pub(crate) fn flat_rgb(picture: &Picture) -> Result<Vec<u8>, Error> {
    match &picture.pixels {
        Pixels::Eight(v) => pixels::on_white(v),
        Pixels::Sixteen(_) => Err(Error::Encode { format: Format::Jpeg, why: "expected 8-bit pixels".into() }),
    }
}

/// `picture` must be upright, and in 8 bits unless the format keeps 16. `notes` go into the
/// formats that hold them.
pub(crate) fn encode(picture: &Picture, format: Format, quality: u8, camera: bool, notes: &Notes, cancel: Cancel) -> Result<Vec<u8>, Error> {
    let (w, h) = (picture.width, picture.height);
    let quality = quality.clamp(1, 100);
    match format {
        Format::Png => png::encode(picture, false, cancel).map(|file| notes.into_png(file)),
        Format::Tiff => tiff::encode(picture, cancel).map(|file| notes.into_tiff(file)),
        Format::Gif => gif::encode(picture, cancel),
        Format::Jpeg => basic::jpeg(w, h, &flat_rgb(picture)?, quality, cancel).map(|file| notes.into_jpeg(file)),
        Format::Bmp => bmp::encode(w, h, &flat_rgb(picture)?),
        Format::Ico => ico::encode(picture, cancel),
        Format::Qoi => qoi::encode(picture),
        Format::Webp => webp(picture, quality, notes),
        Format::Avif => avif::encode(picture, eight(picture, format)?, quality, camera, notes.exif().as_deref()),
        Format::Jxl => jxl(picture, quality).map(|file| notes.into_jxl(file)),
        // a PDF holds pages: see crate::images_to_pdf
        Format::Pdf => Err(Error::Encode { format, why: "a PDF is not written this way".into() }),
    }
}

fn eight(picture: &Picture, format: Format) -> Result<&[u8], Error> {
    match &picture.pixels {
        Pixels::Eight(v) => Ok(v),
        Pixels::Sixteen(_) => Err(Error::Encode { format, why: "expected 8-bit pixels".into() }),
    }
}

/// Over this many pixels the WebP and GIF writers are given their quick settings.
const LARGE: u64 = 8_000_000;

fn is_large(picture: &Picture) -> bool {
    u64::from(picture.width) * u64::from(picture.height) > LARGE
}

/// Lossy (VP8, transparency kept exactly) below quality 100, lossless at 100.
fn webp(picture: &Picture, quality: u8, notes: &Notes) -> Result<Vec<u8>, Error> {
    let format = Format::Webp;
    let fail = |why: String| Error::Encode { format, why };
    let rgba = eight(picture, format)?;
    let (w, h) = (picture.width, picture.height);
    let opaque = picture.is_opaque();
    let rgb;
    let data: &[u8] = if opaque {
        rgb = pixels::without_alpha(rgba)?;
        &rgb
    } else {
        rgba
    };
    if quality >= 100 {
        let colour = if opaque { image_webp::ColorType::Rgb8 } else { image_webp::ColorType::Rgba8 };
        let mut out = Vec::new();
        let mut encoder = image_webp::WebPEncoder::new(&mut out);
        if let Some(exif) = notes.exif() {
            encoder.set_exif_metadata(exif);
        }
        if let Some(xmp) = notes.xmp() {
            encoder.set_xmp_metadata(xmp.to_vec());
        }
        encoder.encode(data, w, h, colour).map_err(|e| fail(e.to_string()))?;
        return Ok(out);
    }
    let mut config = webp_lossy::Config::new(f32::from(quality));
    // For a large picture the searching methods take 5 to 14 s at 24 megapixels, this one about 1 s:
    // on busy pictures the same bytes come out, on smooth ones up to a quarter more, as good to look at.
    if is_large(picture) {
        config.method = 0;
    }
    let mut encoder = webp_lossy::Encoder::new(config);
    if let Some(exif) = notes.exif() {
        encoder.set_exif(exif);
    }
    if let Some(xmp) = notes.xmp() {
        encoder.set_xmp(xmp.to_vec());
    }
    let result = if opaque { encoder.encode_rgb(w, h, data) } else { encoder.encode_rgba(w, h, data) };
    result.map_err(|e| fail(e.to_string()))
}

fn jxl(picture: &Picture, quality: u8) -> Result<Vec<u8>, Error> {
    let format = Format::Jxl;
    let rgba = eight(picture, format)?;
    rf_jxl::encode(picture.width, picture.height, rgba, !picture.is_opaque(), f32::from(quality))
        .map_err(|e| Error::Encode { format, why: e.to_string() })
}
