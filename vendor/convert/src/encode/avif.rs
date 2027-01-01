//! AVIF: one AV1 still picture (and one for the transparency), in its container.
//!
//! rav1e is set up here rather than through a wrapper, so that what a photograph at high quality
//! doesn't gain from can be left out. Measured at 24 megapixels against rav1e's usual speed 6
//! settings: 4 to 5 times quicker, the same size and the same SSIMULACRA2 score (within half a
//! point of about 85). The encoder cannot be stopped part way.

use rav1e::prelude::*;

use crate::pixels::{self, Picture};
use crate::{Error, Format};

/// Text and drawings up to this many pixels are coded in blocks as small as 4: they stay sharp at
/// half the size. Larger ones, and camera photographs, take blocks of 16, twice as quick or more.
const SMALL_BLOCKS_UP_TO: usize = 16_000_000;

/// Each thread is given several tiles, so none waits long for the others; but no tile smaller than
/// this many pixels, which would cost size.
const SMALLEST_TILE: usize = 512 * 512;

fn fail(why: impl std::fmt::Display) -> Error {
    Error::Encode { format: Format::Avif, why: why.to_string() }
}

/// rav1e's quantizer for a quality of 1 to 100. One step above the quality asked for: the encoder
/// is tuned for PSNR (quicker), and this gives it the same scores at the same size.
fn quantizer(quality: u8) -> u8 {
    let q = f32::from(quality.saturating_add(1).min(100)) / 100.0;
    let x = if q >= 0.82 { (1.0 - q) * 2.6 } else if q > 0.25 { q.mul_add(-0.5, 1.0 - 0.125) } else { 1.0 - q };
    (x * 255.0).round() as u8
}

/// The smallest block: `camera` is a picture from a camera's kind of file (JPEG, HEIC).
fn smallest_block(pixels: usize, camera: bool) -> BlockSize {
    if camera || pixels > SMALL_BLOCKS_UP_TO {
        BlockSize::BLOCK_16X16
    } else {
        BlockSize::BLOCK_4X4
    }
}

fn tiles(pixels: usize, threads: usize) -> usize {
    (pixels / SMALLEST_TILE).min(threads * 4).max(1)
}

/// Speed 6 of rav1e's 0 to 10, with these changes.
fn settings(quality: u8, smallest: BlockSize) -> SpeedSettings {
    let mut s = SpeedSettings::from_preset(6);
    s.multiref = false;
    s.rdo_lookahead_frames = 1;
    s.scene_detection_mode = SceneDetectionSpeed::None;
    s.motion.include_near_mvs = false;
    s.motion.use_satd_subpel = false;
    // the two smoothing filters gain nothing at high quality
    s.cdef = quality < 80;
    s.lrf = quality < 80;
    s.fast_deblock = true;
    s.sgr_complexity = SGRComplexityLevel::Reduced;
    s.partition.encode_bottomup = false;
    s.partition.partition_range = PartitionRange::new(smallest, BlockSize::BLOCK_16X16);
    s.transform.reduced_tx_set = true;
    s.prediction.fine_directional_intra = false;
    s.prediction.prediction_modes = PredictionModesSetting::Simple;
    s
}

struct Plan {
    width: usize,
    height: usize,
    threads: usize,
    smallest: BlockSize,
}

/// One AV1 still picture of 10 bits, its planes filled by `fill`.
fn av1(plan: &Plan, sampling: ChromaSampling, quality: u8, quantizer: u8, fill: impl FnOnce(&mut Frame<u16>)) -> Result<Vec<u8>, Error> {
    let colour = sampling != ChromaSampling::Cs400;
    let config = EncoderConfig {
        width: plan.width,
        height: plan.height,
        time_base: Rational::new(1, 1),
        sample_aspect_ratio: Rational::new(1, 1),
        bit_depth: 10,
        chroma_sampling: sampling,
        chroma_sample_position: ChromaSamplePosition::Unknown,
        pixel_range: PixelRange::Full,
        color_description: colour.then_some(ColorDescription {
            transfer_characteristics: TransferCharacteristics::SRGB,
            color_primaries: ColorPrimaries::BT709,
            matrix_coefficients: MatrixCoefficients::BT601,
        }),
        still_picture: true,
        low_latency: false,
        min_key_frame_interval: 0,
        max_key_frame_interval: 0,
        quantizer: usize::from(quantizer),
        min_quantizer: quantizer,
        bitrate: 0,
        tune: Tune::Psnr,
        tiles: tiles(plan.width * plan.height, plan.threads),
        speed_settings: settings(quality, plan.smallest),
        ..Default::default()
    };
    let mut context: Context<u16> = Config::new().with_encoder_config(config).with_threads(plan.threads).new_context().map_err(fail)?;
    let mut frame = context.new_frame();
    fill(&mut frame);
    context.send_frame(frame).map_err(fail)?;
    context.flush();
    let mut out = Vec::new();
    loop {
        match context.receive_packet() {
            Ok(mut packet) if packet.frame_type == FrameType::KEY => out.append(&mut packet.data),
            Ok(_) => {}
            Err(EncoderStatus::Encoded | EncoderStatus::LimitReached) => break,
            Err(e) => return Err(fail(e)),
        }
    }
    Ok(out)
}

/// An 8-bit value in 10 bits.
fn ten(v: u8) -> u16 {
    (u16::from(v) << 2) | (u16::from(v) >> 6)
}

/// Full-range BT.601, 10 bits, from 8-bit RGB.
fn ycbcr(r: u8, g: u8, b: u8) -> [u16; 3] {
    const KR: f32 = 0.299;
    const KG: f32 = 0.587;
    const KB: f32 = 0.114;
    let (r, g, b) = (f32::from(r), f32::from(g), f32::from(b));
    let scale = 1023.0 / 255.0;
    let half = 512.0;
    let y = (scale * KB).mul_add(b, (scale * KR).mul_add(r, scale * KG * g));
    let cb = b.mul_add(scale, -y).mul_add(0.5 / (1.0 - KB), half);
    let cr = r.mul_add(scale, -y).mul_add(0.5 / (1.0 - KR), half);
    [y.round() as u16, cb.round() as u16, cr.round() as u16]
}

/// Gives the pixels that can't be seen the colour of the nearest one that can, left of them in the
/// row or else right: hidden colours would only cost size.
fn hide_colours(row: &mut [[u8; 4]]) {
    let mut last = row.iter().find(|p| p[3] != 0).map_or([0; 4], |p| *p);
    for p in row {
        if p[3] == 0 {
            *p = [last[0], last[1], last[2], 0];
        } else {
            last = *p;
        }
    }
}

/// `camera`: the source is a camera's kind of file (JPEG, HEIC). `exif`: the camera's notes, as a
/// TIFF block.
pub(crate) fn encode(picture: &Picture, rgba: &[u8], quality: u8, camera: bool, exif: Option<&[u8]>) -> Result<Vec<u8>, Error> {
    let (width, height) = (picture.width as usize, picture.height as usize);
    let count = width * height;
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let plan = Plan { width, height, threads, smallest: smallest_block(count, camera) };
    let transparent = !picture.is_opaque();

    let mut yuv: [Vec<u16>; 3] = [pixels::reserve(count)?, pixels::reserve(count)?, pixels::reserve(count)?];
    let mut row: Vec<[u8; 4]> = pixels::reserve(width)?;
    for line in rgba.chunks_exact(width * 4) {
        row.clear();
        row.extend(line.chunks_exact(4).map(|p| [p[0], p[1], p[2], p[3]]));
        if transparent {
            hide_colours(&mut row);
        }
        for p in &row {
            for (plane, v) in yuv.iter_mut().zip(ycbcr(p[0], p[1], p[2])) {
                plane.push(v);
            }
        }
    }
    let colour = av1(&plan, ChromaSampling::Cs444, quality, quantizer(quality), |frame| {
        for (plane, values) in frame.planes.iter_mut().zip(&yuv) {
            for (to, from) in plane.mut_slice(Default::default()).rows_iter_mut().zip(values.chunks_exact(width)) {
                to[..width].copy_from_slice(from);
            }
        }
        yuv = Default::default();
    })?;
    // transparency is kept exactly
    let alpha = if transparent {
        Some(av1(&plan, ChromaSampling::Cs400, 100, 0, |frame| {
            for (to, from) in frame.planes[0].mut_slice(Default::default()).rows_iter_mut().zip(rgba.chunks_exact(width * 4)) {
                for (value, p) in to[..width].iter_mut().zip(from.chunks_exact(4)) {
                    *value = ten(p[3]);
                }
            }
        })?)
    } else {
        None
    };
    let mut container = avif_serialize::Aviffy::new();
    container.matrix_coefficients(avif_serialize::constants::MatrixCoefficients::Bt601);
    if let Some(exif) = exif {
        container.set_exif(exif.to_vec());
    }
    Ok(container.to_vec(&colour, alpha.as_deref(), picture.width, picture.height, 10))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_blocks_are_for_drawings_that_are_not_huge() {
        assert_eq!(smallest_block(3840 * 2160, false), BlockSize::BLOCK_4X4);
        assert_eq!(smallest_block(3840 * 2160, true), BlockSize::BLOCK_16X16);
        assert_eq!(smallest_block(24_000_000, false), BlockSize::BLOCK_16X16);
        assert_eq!((tiles(1, 8), tiles(24_000_000, 4), tiles(1_000_000, 16)), (1, 16, 3));
        assert_eq!((quantizer(90), quantizer(100)), (60, 0));
    }

    #[test]
    fn colours_that_cannot_be_seen_take_their_neighbours() {
        let mut row = [[9, 9, 9, 0], [1, 2, 3, 255], [7, 7, 7, 0], [4, 5, 6, 8], [9, 9, 9, 0]];
        hide_colours(&mut row);
        assert_eq!(row, [[1, 2, 3, 0], [1, 2, 3, 255], [1, 2, 3, 0], [4, 5, 6, 8], [4, 5, 6, 0]]);
    }
}
