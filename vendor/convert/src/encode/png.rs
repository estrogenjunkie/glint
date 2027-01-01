//! PNG, 8 or 16 bits a channel.

use std::io::Write;

use super::Cancel;
use crate::pixels::{self, Picture, Pixels};
use crate::{Error, Format};

fn fail<E: std::fmt::Display>(e: E) -> Error {
    Error::Encode { format: Format::Png, why: e.to_string() }
}

/// The pixels in RGB or RGBA order, 16-bit values written out by `word`.
fn bytes(picture: &Picture, alpha: bool, word: fn(u16) -> [u8; 2]) -> Result<Vec<u8>, Error> {
    let channels = if alpha { 4 } else { 3 };
    let n = picture.width as usize * picture.height as usize * channels;
    match &picture.pixels {
        Pixels::Eight(v) if alpha => {
            let mut out = pixels::reserve(n)?;
            out.extend_from_slice(v);
            Ok(out)
        }
        Pixels::Eight(v) => pixels::without_alpha(v),
        Pixels::Sixteen(v) => {
            let mut out = pixels::reserve(n * 2)?;
            out.extend(v.chunks_exact(4).flat_map(|p| p[..channels].iter()).flat_map(|&s| word(s)));
            Ok(out)
        }
    }
}

/// 16 bits a channel when the picture has them; no alpha channel for an opaque picture unless
/// `with_alpha` asks for one.
pub(crate) fn encode(picture: &Picture, with_alpha: bool, cancel: Cancel) -> Result<Vec<u8>, Error> {
    let deep = matches!(picture.pixels, Pixels::Sixteen(_));
    let alpha = with_alpha || !picture.is_opaque();
    let data = bytes(picture, alpha, u16::to_be_bytes)?;
    let mut out = Vec::new();
    let mut encoder = ::png::Encoder::new(&mut out, picture.width, picture.height);
    encoder.set_color(if alpha { ::png::ColorType::Rgba } else { ::png::ColorType::Rgb });
    encoder.set_depth(if deep { ::png::BitDepth::Sixteen } else { ::png::BitDepth::Eight });
    let mut writer = encoder.write_header().map_err(fail)?;
    let mut stream = writer.stream_writer().map_err(fail)?;
    for part in data.chunks(1 << 20) {
        cancel.check()?;
        stream.write_all(part).map_err(fail)?;
    }
    stream.finish().map_err(fail)?;
    writer.finish().map_err(fail)?;
    Ok(out)
}
