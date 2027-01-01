//! BMP: 24 bits a pixel, rows from the bottom, each padded to four bytes.

use crate::pixels::reserve;
use crate::{Error, Format};

pub(crate) fn encode(width: u32, height: u32, rgb: &[u8]) -> Result<Vec<u8>, Error> {
    let too_big = || Error::TooBigForFormat { format: Format::Bmp, width, height };
    let row = (width as u64 * 3).div_ceil(4) * 4;
    let data = row.checked_mul(height as u64).ok_or_else(too_big)?;
    let total = data.checked_add(54).filter(|&n| n <= u32::MAX as u64 && width <= i32::MAX as u32 && height <= i32::MAX as u32).ok_or_else(too_big)?;
    let mut out: Vec<u8> = reserve(total as usize)?;
    out.extend_from_slice(b"BM");
    for v in [total as u32, 0, 54, 40, width, height] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&[1, 0, 24, 0]);
    // no compression, data size, 96 dots an inch both ways, no palette
    for v in [0, data as u32, 3780, 3780, 0, 0] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    let pad = (row - width as u64 * 3) as usize;
    for line in rgb.chunks_exact(width as usize * 3).rev() {
        for p in line.chunks_exact(3) {
            out.extend_from_slice(&[p[2], p[1], p[0]]);
        }
        out.extend_from_slice(&[0; 3][..pad]);
    }
    Ok(out)
}
