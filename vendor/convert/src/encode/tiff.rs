//! TIFF, 8 or 16 bits a channel, deflated.

use std::io::Cursor;

use super::Cancel;
use crate::pixels::{self, Picture, Pixels};
use crate::{Error, Format};

fn fail<E: std::fmt::Display>(e: E) -> Error {
    Error::Encode { format: Format::Tiff, why: e.to_string() }
}

pub(crate) fn encode(picture: &Picture, cancel: Cancel) -> Result<Vec<u8>, Error> {
    use ::tiff::encoder::{colortype, Compression, TiffEncoder};
    cancel.check()?;
    let alpha = !picture.is_opaque();
    let (w, h) = (picture.width, picture.height);
    let mut out = Cursor::new(Vec::new());
    let mut encoder = TiffEncoder::new(&mut out).map_err(fail)?.with_compression(Compression::Deflate(Default::default()));
    macro_rules! write {
        ($colour:ty, $data:expr) => {{
            let mut image = encoder.new_image::<$colour>(w, h).map_err(fail)?;
            if alpha {
                image.encoder().write_tag(::tiff::tags::Tag::ExtraSamples, &[::tiff::tags::ExtraSamples::UnassociatedAlpha.to_u16()][..]).map_err(fail)?;
            }
            image.write_data($data).map_err(fail)?;
        }};
    }
    match &picture.pixels {
        Pixels::Eight(v) if alpha => write!(colortype::RGBA8, v),
        Pixels::Eight(v) => write!(colortype::RGB8, &pixels::without_alpha(v)?),
        Pixels::Sixteen(v) if alpha => write!(colortype::RGBA16, v),
        Pixels::Sixteen(v) => {
            let mut rgb = pixels::reserve(v.len() / 4 * 3)?;
            rgb.extend(v.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]));
            write!(colortype::RGB16, &rgb)
        }
    }
    Ok(out.into_inner())
}
