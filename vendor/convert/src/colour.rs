//! Brings a picture that has its own colour profile into sRGB, the colours every format and viewer
//! takes for granted. So no written file needs to carry a profile.
//!
//! Windows' colour engine does it on Windows; moxcms stands in elsewhere (the tests on Linux).

use crate::encode::Cancel;
use crate::pixels::{Picture, Pixels};
use crate::Error;

/// Pixels handed to the engine at a time.
const CHUNK: usize = 1 << 14;

/// Converts the pixels from `picture.profile` to sRGB and drops the profile. Alpha is kept.
///
/// RGB and grey profiles are used. Any other kind, and a profile the engine cannot open, leaves
/// the pixels as they are.
pub(crate) fn to_srgb(picture: &mut Picture, cancel: Cancel) -> Result<(), Error> {
    let Some(mut icc) = picture.profile.take() else { return Ok(()) };
    if icc.get(16..20) == Some(b"GRAY".as_slice()) {
        icc = crate::named::grey_as_rgb(&icc).unwrap_or(icc);
    }
    let grey = match (icc.get(36..40), icc.get(16..20)) {
        (Some(b"acsp"), Some(b"RGB ")) => false,
        (Some(b"acsp"), Some(b"GRAY")) => true,
        _ => return Ok(()),
    };
    let Some(transform) = engine::Transform::open(&icc, grey) else { return Ok(()) };
    let channels = if grey { 1 } else { 3 };
    let mut input = vec![0u16; CHUNK * channels];
    let mut output = vec![0u16; CHUNK * 3];
    match &mut picture.pixels {
        Pixels::Eight(v) => {
            for part in v.chunks_mut(CHUNK * 4) {
                cancel.check()?;
                let n = part.len() / 4;
                for (p, i) in part.chunks_exact(4).zip(input.chunks_exact_mut(channels)) {
                    for (i, &c) in i.iter_mut().zip(p) {
                        *i = u16::from(c) * 257;
                    }
                }
                if !transform.run(&input[..n * channels], &mut output[..n * 3]) {
                    return Ok(());
                }
                for (p, o) in part.chunks_exact_mut(4).zip(output.chunks_exact(3)) {
                    for (p, &o) in p.iter_mut().zip(o) {
                        *p = ((u32::from(o) * 255 + 32_767) / 65_535) as u8;
                    }
                }
            }
        }
        Pixels::Sixteen(v) => {
            for part in v.chunks_mut(CHUNK * 4) {
                cancel.check()?;
                let n = part.len() / 4;
                for (p, i) in part.chunks_exact(4).zip(input.chunks_exact_mut(channels)) {
                    i.copy_from_slice(&p[..channels]);
                }
                if !transform.run(&input[..n * channels], &mut output[..n * 3]) {
                    return Ok(());
                }
                for (p, o) in part.chunks_exact_mut(4).zip(output.chunks_exact(3)) {
                    p[..3].copy_from_slice(o);
                }
            }
        }
    }
    Ok(())
}

/// CMYK pixels (16 bits a channel, 0 is no ink) as RGB, through the printer profile `icc`, or the
/// one Windows ships (RSWOP.icm) when the file has none. False when neither can be used.
#[cfg(windows)]
pub(crate) fn cmyk_to_srgb(icc: Option<&[u8]>, cmyk: &[u16], rgb: &mut [u16]) -> bool {
    let Some(transform) = engine::Transform::open_cmyk(icc) else { return false };
    cmyk.chunks(CHUNK * 4).zip(rgb.chunks_mut(CHUNK * 3)).all(|(from, to)| transform.run(from, to))
}

#[cfg(not(windows))]
mod engine {
    use moxcms::{ColorProfile, Layout, RenderingIntent, TransformOptions};
    use std::sync::Arc;

    pub(super) struct Transform(Arc<moxcms::Transform16BitExecutor>);

    impl Transform {
        pub(super) fn open(icc: &[u8], grey: bool) -> Option<Transform> {
            let source = ColorProfile::new_from_slice(icc).ok()?;
            let options = TransformOptions { rendering_intent: RenderingIntent::RelativeColorimetric, ..Default::default() };
            let from = if grey { Layout::Gray } else { Layout::Rgb };
            source.create_transform_16bit(from, &ColorProfile::new_srgb(), Layout::Rgb, options).ok().map(Transform)
        }

        pub(super) fn run(&self, input: &[u16], output: &mut [u16]) -> bool {
            self.0.transform(input, output).is_ok()
        }
    }
}

#[cfg(windows)]
mod engine {
    use windows::core::PCWSTR;
    use windows::Win32::UI::ColorSystem::*;

    /// 'sRGB' as `LCS_sRGB` spells it.
    const SRGB: u32 = 0x7352_4742;
    const SHARE_READ: u32 = 1;
    const OPEN_EXISTING: u32 = 3;

    pub(super) struct Transform {
        handle: isize,
        kind: i32,
    }

    /// # Safety
    /// `data` must hold what `kind` says (profile bytes, or a file name) for the call.
    unsafe fn open_profile(kind: u32, data: *mut core::ffi::c_void, size: usize) -> Option<isize> {
        let profile = PROFILE { dwType: kind, pProfileData: data, cbDataSize: u32::try_from(size).ok()? };
        Some(OpenColorProfileW(&profile, PROFILE_READ, SHARE_READ, OPEN_EXISTING)).filter(|&h| h != 0)
    }

    impl Transform {
        pub(super) fn open(icc: &[u8], grey: bool) -> Option<Transform> {
            let mut bytes = icc.to_vec();
            // SAFETY: the buffer has the size passed with it and outlives the call.
            let source = unsafe { open_profile(PROFILE_MEMBUFFER, bytes.as_mut_ptr().cast(), bytes.len()) }?;
            Self::to_srgb(source, if grey { COLOR_GRAY.0 } else { COLOR_RGB.0 })
        }

        /// From a CMYK profile: the file's, or with none the print profile Windows ships.
        pub(super) fn open_cmyk(icc: Option<&[u8]>) -> Option<Transform> {
            // SAFETY: each buffer has the size passed with it and outlives the call.
            let source = unsafe {
                match icc {
                    Some(icc) => {
                        let mut bytes = icc.to_vec();
                        open_profile(PROFILE_MEMBUFFER, bytes.as_mut_ptr().cast(), bytes.len())
                    }
                    // (a bare name is looked up in Windows' colour folder)
                    None => {
                        let mut name: Vec<u16> = "RSWOP.icm".encode_utf16().chain([0]).collect();
                        open_profile(PROFILE_FILENAME, name.as_mut_ptr().cast(), name.len() * 2)
                    }
                }
            }?;
            Self::to_srgb(source, COLOR_CMYK.0)
        }

        /// The transform from the open profile `source`, which is closed here.
        fn to_srgb(source: isize, kind: i32) -> Option<Transform> {
            // SAFETY: every buffer has the size passed with it; both profiles are closed here.
            unsafe {
                let mut name = [0u16; 520];
                let mut size = std::mem::size_of_val(&name) as u32;
                let mut handle = 0;
                if GetStandardColorSpaceProfileW(PCWSTR::null(), SRGB, Some(windows::core::PWSTR(name.as_mut_ptr())), &mut size).as_bool() {
                    let length = name.iter().position(|&c| c == 0).unwrap_or(name.len() - 1);
                    if let Some(target) = open_profile(PROFILE_FILENAME, name.as_mut_ptr().cast(), (length + 1) * 2) {
                        let intents = [INTENT_RELATIVE_COLORIMETRIC; 2];
                        handle = CreateMultiProfileTransform(&[source, target], &intents, BEST_MODE, INDEX_DONT_CARE);
                        let _ = CloseColorProfile(Some(target));
                    }
                }
                let _ = CloseColorProfile(Some(source));
                (handle != 0).then_some(Transform { handle, kind })
            }
        }

        pub(super) fn run(&self, input: &[u16], output: &mut [u16]) -> bool {
            let count = output.len() / 3;
            let kind = windows::Win32::UI::ColorSystem::COLORTYPE(self.kind);
            let channels = match kind {
                COLOR_GRAY => 1,
                COLOR_CMYK => 4,
                _ => 3,
            };
            // SAFETY: COLOR is plain numbers, so all zeros is a value of it.
            let mut from: Vec<COLOR> = vec![unsafe { std::mem::zeroed() }; count];
            let mut to = from.clone();
            for (colour, v) in from.iter_mut().zip(input.chunks_exact(channels)) {
                match kind {
                    COLOR_GRAY => colour.gray = GRAYCOLOR { gray: v[0] },
                    COLOR_CMYK => colour.cmyk = CMYKCOLOR { cyan: v[0], magenta: v[1], yellow: v[2], black: v[3] },
                    _ => colour.rgb = RGBCOLOR { red: v[0], green: v[1], blue: v[2] },
                }
            }
            // SAFETY: both lists hold `count` colours.
            if !unsafe { TranslateColors(self.handle, from.as_ptr(), count as u32, kind, to.as_mut_ptr(), COLOR_RGB) }.as_bool() {
                return false;
            }
            for (colour, v) in to.iter().zip(output.chunks_exact_mut(3)) {
                // SAFETY: the engine wrote RGB colours.
                let rgb = unsafe { colour.rgb };
                v.copy_from_slice(&[rgb.red, rgb.green, rgb.blue]);
            }
            true
        }
    }

    impl Drop for Transform {
        fn drop(&mut self) {
            // SAFETY: our own transform, deleted once.
            unsafe {
                let _ = DeleteColorTransform(self.handle);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    /// A profile made for a file that only names its colour space converts as the published one.
    #[test]
    fn a_made_adobe_rgb_profile_converts_as_the_published_one() {
        let go = |profile: Vec<u8>| {
            let mut picture = Picture { width: 3, height: 1, pixels: Pixels::Eight(vec![200, 100, 50, 255, 60, 180, 90, 255, 128, 128, 128, 255]), orientation: 1, profile: Some(profile) };
            to_srgb(&mut picture, Cancel(&AtomicBool::new(false))).unwrap();
            match picture.pixels {
                Pixels::Eight(v) => v,
                Pixels::Sixteen(_) => unreachable!(),
            }
        };
        let made = go(crate::named::adobe_rgb());
        let published = go(moxcms::ColorProfile::new_adobe_rgb().encode().unwrap());
        assert!(made.iter().zip(&published).all(|(a, b)| a.abs_diff(*b) <= 2), "{made:?} {published:?}");
        assert!(made[0].abs_diff(200) > 8, "{made:?}");
    }

    /// The colour engine alone, without a reader: on Wine, whose readers hand out few profiles,
    /// this is what shows that the Windows half converts.
    #[test]
    fn display_p3_and_grey_values_come_out_as_srgb() {
        let go = |pixel: [u8; 4], profile: moxcms::ColorProfile| {
            let mut picture = Picture { width: 1, height: 1, pixels: Pixels::Eight(pixel.to_vec()), orientation: 1, profile: Some(profile.encode().unwrap()) };
            to_srgb(&mut picture, Cancel(&AtomicBool::new(false))).unwrap();
            match picture.pixels {
                Pixels::Eight(v) => v,
                Pixels::Sixteen(_) => unreachable!(),
            }
        };
        let near = |got: Vec<u8>, want: [u8; 4]| assert!(got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= 2), "{got:?} {want:?}");
        // worked out with the published Display P3 matrix
        near(go([200, 100, 50, 77], moxcms::ColorProfile::new_display_p3()), [215, 93, 31, 77]);
        near(go([60, 180, 90, 255], moxcms::ColorProfile::new_display_p3()), [0, 183, 80, 255]);
        near(go([128, 128, 128, 255], moxcms::ColorProfile::new_display_p3()), [128, 128, 128, 255]);
        // gamma 1.8 grey is lighter in sRGB
        near(go([128, 128, 128, 255], moxcms::ColorProfile::new_gray_with_gamma(1.8)), [146, 146, 146, 255]);
    }
}
