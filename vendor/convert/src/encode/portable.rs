//! JPEG without Windows, for the tests. On Windows it is written by Windows itself (src/wic.rs)
//! and this is not built.

use super::Cancel;
use crate::{Error, Format};

pub(crate) fn jpeg(width: u32, height: u32, rgb: &[u8], quality: u8, cancel: Cancel) -> Result<Vec<u8>, Error> {
    cancel.check()?;
    let side = |v: u32| u16::try_from(v).map_err(|_| Error::TooBigForFormat { format: Format::Jpeg, width, height });
    let mut out = Vec::new();
    jpeg_encoder::Encoder::new(&mut out, quality)
        .encode(rgb, side(width)?, side(height)?, jpeg_encoder::ColorType::Rgb)
        .map_err(|e| Error::Encode { format: Format::Jpeg, why: e.to_string() })?;
    Ok(out)
}
