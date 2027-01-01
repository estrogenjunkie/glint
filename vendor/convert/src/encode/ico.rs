//! ICO: the picture at the usual icon sizes, each stored as a PNG, on a square see-through canvas.
//! The list of sizes follows `ico_sizes` in Rusty Files (crates/rf-convert/src/picture_more.rs),
//! MIT License, Copyright (c) 2026 Özer Güzel (gelenmedya). See licenses/rusty-files.txt.

use super::Cancel;
use crate::pixels::{self, Picture, Pixels};
use crate::{Error, Format};

/// The usual sizes up to 256, none bigger than the picture, and the picture's own when smaller.
fn sizes(long: u32) -> Vec<u32> {
    let mut out: Vec<u32> = [16, 24, 32, 48, 64, 128, 256].into_iter().filter(|&s| s <= long).collect();
    if long < 256 && !out.contains(&long) {
        out.push(long);
        out.sort_unstable();
    }
    out
}

pub(crate) fn encode(picture: &Picture, cancel: Cancel) -> Result<Vec<u8>, Error> {
    let Pixels::Eight(rgba) = &picture.pixels else {
        return Err(Error::Encode { format: Format::Ico, why: "expected 8-bit pixels".into() });
    };
    let (w, h) = (picture.width, picture.height);
    let long = w.max(h);
    let mut images = Vec::new();
    for s in sizes(long) {
        cancel.check()?;
        let (fw, fh) = if long <= s {
            (w, h)
        } else {
            let scale = |v: u32| ((v as u64 * s as u64 + long as u64 / 2) / long as u64).max(1) as u32;
            (scale(w), scale(h))
        };
        let small;
        let part: &[u8] = if (fw, fh) == (w, h) {
            rgba
        } else {
            small = pixels::shrink(rgba, w, h, fw, fh);
            &small
        };
        let mut canvas = vec![0u8; s as usize * s as usize * 4];
        let (left, top) = ((s - fw) as usize / 2, (s - fh) as usize / 2);
        for (y, line) in part.chunks_exact(fw as usize * 4).enumerate() {
            let at = ((top + y) * s as usize + left) * 4;
            canvas[at..at + line.len()].copy_from_slice(line);
        }
        let square = Picture { width: s, height: s, pixels: Pixels::Eight(canvas), orientation: 1, profile: None };
        // Windows wants the alpha channel in an icon even when nothing is see-through
        images.push((s, super::png::encode(&square, true, cancel)?));
    }
    let mut out = vec![0, 0, 1, 0];
    out.extend_from_slice(&(images.len() as u16).to_le_bytes());
    let mut at = 6 + 16 * images.len();
    for (s, png) in &images {
        // 256 is written as 0; one plane, 32 bits a pixel
        let side = (s % 256) as u8;
        out.extend_from_slice(&[side, side, 0, 0, 1, 0, 32, 0]);
        out.extend_from_slice(&(png.len() as u32).to_le_bytes());
        out.extend_from_slice(&(at as u32).to_le_bytes());
        at += png.len();
    }
    for (_, png) in images {
        out.extend(png);
    }
    Ok(out)
}
