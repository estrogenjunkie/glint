//! Decoded pictures and the few pixel operations the writers need.

use crate::Error;

/// RGBA with straight (not premultiplied) alpha, rows from the top.
pub enum Pixels {
    Eight(Vec<u8>),
    Sixteen(Vec<u16>),
}

/// A decoded picture as the file stores it: the EXIF turn is not applied yet.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Pixels,
    /// EXIF orientation, 1 to 8. 0 or anything else counts as 1 (upright).
    pub orientation: u8,
    /// The colour profile (ICC) the file says its pixels are in. None is taken as sRGB.
    pub profile: Option<Vec<u8>>,
}

/// An empty buffer that can hold `len` items, or an error instead of an abort.
pub(crate) fn reserve<T>(len: usize) -> Result<Vec<T>, Error> {
    let mut v = Vec::new();
    v.try_reserve_exact(len).map_err(|_| Error::OutOfMemory)?;
    Ok(v)
}

impl Picture {
    /// Whether the buffer has exactly the size the width and height say.
    pub(crate) fn is_consistent(&self) -> bool {
        let want = (self.width as u64).checked_mul(self.height as u64).and_then(|n| n.checked_mul(4));
        let have = match &self.pixels {
            Pixels::Eight(v) => v.len() as u64,
            Pixels::Sixteen(v) => v.len() as u64,
        };
        self.width > 0 && self.height > 0 && want == Some(have)
    }

    /// Turns the picture upright, as its EXIF orientation says.
    pub(crate) fn upright(self) -> Result<Picture, Error> {
        let Picture { width, height, pixels, orientation, profile } = self;
        if !(2..=8).contains(&orientation) {
            return Ok(Picture { width, height, pixels, orientation: 1, profile });
        }
        let (w, h) = (width as usize, height as usize);
        let pixels = match pixels {
            Pixels::Eight(v) => Pixels::Eight(turned(&v, w, h, orientation)?),
            Pixels::Sixteen(v) => Pixels::Sixteen(turned(&v, w, h, orientation)?),
        };
        let (width, height) = if orientation >= 5 { (height, width) } else { (width, height) };
        Ok(Picture { width, height, pixels, orientation: 1, profile })
    }

    /// The pixels as 8-bit RGBA; 16-bit values are rounded to the nearest 8-bit one.
    pub(crate) fn into_eight(self) -> Result<Picture, Error> {
        let pixels = match self.pixels {
            Pixels::Sixteen(v) => {
                let mut out = reserve(v.len())?;
                out.extend(v.iter().map(|&s| ((s as u32 * 255 + 32_767) / 65_535) as u8));
                Pixels::Eight(out)
            }
            p => p,
        };
        Ok(Picture { pixels, ..self })
    }

    pub(crate) fn is_opaque(&self) -> bool {
        match &self.pixels {
            Pixels::Eight(v) => v.chunks_exact(4).all(|p| p[3] == u8::MAX),
            Pixels::Sixteen(v) => v.chunks_exact(4).all(|p| p[3] == u16::MAX),
        }
    }
}

/// `src` (`w` x `h`, four values a pixel) turned by EXIF orientation 2 to 8.
fn turned<T: Copy>(src: &[T], w: usize, h: usize, orientation: u8) -> Result<Vec<T>, Error> {
    let (dw, dh) = if orientation >= 5 { (h, w) } else { (w, h) };
    let mut out = reserve(src.len())?;
    for y in 0..dh {
        for x in 0..dw {
            // the stored pixel that shows at (x, y)
            let (sx, sy) = match orientation {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (y, h - 1 - x),
                7 => (w - 1 - y, h - 1 - x),
                _ => (w - 1 - y, x),
            };
            let at = (sy * w + sx) * 4;
            out.extend_from_slice(&src[at..at + 4]);
        }
    }
    Ok(out)
}

/// 8-bit RGBA on white, as RGB.
pub(crate) fn on_white(rgba: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = reserve(rgba.len() / 4 * 3)?;
    for p in rgba.chunks_exact(4) {
        let a = p[3] as u32;
        for c in &p[..3] {
            out.push(((*c as u32 * a + 255 * (255 - a) + 127) / 255) as u8);
        }
    }
    Ok(out)
}

/// 8-bit RGBA without its alpha, for a picture that is opaque.
pub(crate) fn without_alpha(rgba: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = reserve(rgba.len() / 4 * 3)?;
    for p in rgba.chunks_exact(4) {
        out.extend_from_slice(&p[..3]);
    }
    Ok(out)
}

/// 8-bit RGBA made smaller (`dw` <= `w`, `dh` <= `h`) by averaging the area each new pixel covers.
/// Colours count by their alpha, so that see-through pixels leave no dark edge.
pub(crate) fn shrink(src: &[u8], w: u32, h: u32, dw: u32, dh: u32) -> Vec<u8> {
    // Source pixel `i` covers [i * d, (i + 1) * d), new pixel `j` covers [j * s, (j + 1) * s).
    let spans = |s: u64, d: u64, j: u64| {
        let (lo, hi) = (j * s, (j + 1) * s);
        (lo / d..hi.div_ceil(d)).map(move |i| (i as usize, ((i + 1) * d).min(hi) - (i * d).max(lo)))
    };
    let mut out = Vec::with_capacity(dw as usize * dh as usize * 4);
    for y in 0..dh as u64 {
        for x in 0..dw as u64 {
            let mut colour = [0u64; 3];
            let (mut alpha, mut area) = (0u64, 0u64);
            for (sy, wy) in spans(h as u64, dh as u64, y) {
                for (sx, wx) in spans(w as u64, dw as u64, x) {
                    let p = &src[(sy * w as usize + sx) * 4..][..4];
                    let weight = wx * wy;
                    area += weight;
                    alpha += weight * p[3] as u64;
                    for c in 0..3 {
                        colour[c] += weight * p[3] as u64 * p[c] as u64;
                    }
                }
            }
            for c in colour {
                out.push(if alpha == 0 { 0 } else { ((c + alpha / 2) / alpha) as u8 });
            }
            out.push(((alpha + area / 2) / area) as u8);
        }
    }
    out
}
