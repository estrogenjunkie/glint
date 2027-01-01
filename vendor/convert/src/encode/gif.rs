//! GIF: 256 colours picked from the picture; a pixel is either seen or not.

use super::Cancel;
use crate::pixels::{self, Picture, Pixels};
use crate::{Error, Format};

/// The picture in 8-bit RGBA with each pixel fully seen or not at all.
fn two_way_alpha(picture: &Picture) -> Result<Vec<u8>, Error> {
    let Pixels::Eight(rgba) = &picture.pixels else {
        return Err(Error::Encode { format: Format::Gif, why: "expected 8-bit pixels".into() });
    };
    let mut out: Vec<u8> = pixels::reserve(rgba.len())?;
    for p in rgba.chunks_exact(4) {
        if p[3] < 128 {
            out.extend_from_slice(&[0; 4]);
        } else {
            out.extend_from_slice(&[p[0], p[1], p[2], 255]);
        }
    }
    Ok(out)
}

/// Whether the RGBA pixels hold more colours than a GIF's 256.
fn many_colours(rgba: &[u8]) -> bool {
    let mut seen = std::collections::HashSet::new();
    rgba.chunks_exact(4).any(|p| seen.insert([p[0], p[1], p[2], p[3]]) && seen.len() > 256)
}

/// What `Frame::from_rgba_speed` gives for a picture of more than 256 colours (the same palette and
/// the same bytes), with the pixels matched to the palette on every core: that is most of the time
/// at tens of megapixels. `rgba` is from `two_way_alpha`.
fn reduced(width: u16, height: u16, rgba: &[u8], every: i32) -> Result<::gif::Frame<'static>, Error> {
    let colours = color_quant::NeuQuant::new(every, 256, rgba);
    let mut indices: Vec<u8> = pixels::reserve(rgba.len() / 4)?;
    indices.resize(rgba.len() / 4, 0);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let part = indices.len().div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        for (to, from) in indices.chunks_mut(part).zip(rgba.chunks(part * 4)) {
            let colours = &colours;
            scope.spawn(move || {
                for (index, pixel) in to.iter_mut().zip(from.chunks_exact(4)) {
                    *index = colours.index_of(pixel) as u8;
                }
            });
        }
    });
    let see_through = rgba.chunks_exact(4).find(|p| p[3] == 0).map(|p| colours.index_of(p) as u8);
    Ok(::gif::Frame {
        width,
        height,
        buffer: indices.into(),
        palette: Some(colours.color_map_rgb()),
        transparent: see_through,
        ..Default::default()
    })
}

pub(crate) fn encode(picture: &Picture, cancel: Cancel) -> Result<Vec<u8>, Error> {
    let fail = |e: ::gif::EncodingError| Error::Encode { format: Format::Gif, why: e.to_string() };
    cancel.check()?;
    let (width, height) = (picture.width, picture.height);
    let side = |v: u32| u16::try_from(v).map_err(|_| Error::TooBigForFormat { format: Format::Gif, width, height });
    let (w, h) = (side(width)?, side(height)?);
    let mut rgba = two_way_alpha(picture)?;
    let mut out = Vec::new();
    {
        let mut encoder = ::gif::Encoder::new(&mut out, w, h, &[]).map_err(fail)?;
        // the palette is picked from every 10th pixel; of a large picture from every 20th, which
        // is still hundreds of thousands and a third quicker
        let every = if super::is_large(picture) { 20 } else { 10 };
        let frame = if many_colours(&rgba) { reduced(w, h, &rgba, every)? } else { ::gif::Frame::from_rgba_speed(w, h, &mut rgba, every) };
        cancel.check()?;
        encoder.write_frame(&frame).map_err(fail)?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_colours_are_reduced_as_the_library_does_it() {
        // 40 x 30 pixels, all different, some see-through
        let rgba: Vec<u8> = (0..1200u32).flat_map(|i| if i % 97 == 5 { [0; 4] } else { [(i % 251) as u8, (i / 5) as u8, (i * 7) as u8, 255] }).collect();
        assert!(many_colours(&rgba));
        assert!(!many_colours(&rgba[..256 * 4]));
        let ours = reduced(40, 30, &rgba, 10).unwrap();
        let theirs = ::gif::Frame::from_rgba_speed(40, 30, &mut rgba.clone(), 10);
        assert_eq!((ours.buffer, ours.palette, ours.transparent), (theirs.buffer, theirs.palette, theirs.transparent));
    }
}
