//! A wide-gamut picture keeps its colours: the values are converted to sRGB, checked against the
//! published Display P3 matrix.

mod common;
use common::*;
use image::ImageEncoder;
use convert::{convert, Format, Options};
use std::fs;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

/// Four flat squares, as Display P3 values.
const P3: [[u8; 3]; 4] = [[200, 100, 50], [60, 180, 90], [128, 128, 128], [255, 0, 0]];

fn linear(v: f64) -> f64 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

fn curve(v: f64) -> f64 {
    if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

/// The sRGB value (0 to 1) of a Display P3 one, out of gamut values clipped.
fn srgb(p3: [f64; 3]) -> [f64; 3] {
    const M: [[f64; 3]; 3] = [[1.224940, -0.224940, 0.0], [-0.042057, 1.042057, 0.0], [-0.019638, -0.078636, 1.098274]];
    let l = p3.map(linear);
    M.map(|row| curve((row[0] * l[0] + row[1] * l[1] + row[2] * l[2]).clamp(0.0, 1.0)))
}

fn p3_profile() -> Vec<u8> {
    moxcms::ColorProfile::new_display_p3().encode().unwrap()
}

/// A 64 x 64 picture of the four squares, carrying the P3 profile, as PNG, TIFF or JPEG.
fn source(folder: &Folder, name: &str, deep: bool) -> PathBuf {
    let path = folder.path(name);
    let mut data = Vec::new();
    for y in 0..64 {
        for x in 0..64 {
            data.extend_from_slice(&P3[(y / 32) * 2 + x / 32]);
        }
    }
    // the same values in 16 bits: each byte twice
    let wide: Vec<u16> = data.iter().map(|&c| u16::from(c) * 257).collect();
    let file = BufWriter::new(fs::File::create(&path).unwrap());
    match path.extension().unwrap().to_str().unwrap() {
        "png" => {
            let mut info = png::Info::with_size(64, 64);
            info.color_type = png::ColorType::Rgb;
            info.bit_depth = if deep { png::BitDepth::Sixteen } else { png::BitDepth::Eight };
            info.icc_profile = Some(p3_profile().into());
            let bytes = if deep { wide.iter().flat_map(|v| v.to_be_bytes()).collect() } else { data };
            png::Encoder::with_info(file, info).unwrap().write_header().unwrap().write_image_data(&bytes).unwrap();
        }
        "tif" => {
            use tiff::encoder::colortype::{RGB16, RGB8};
            let icc = p3_profile();
            let mut tiff = tiff::encoder::TiffEncoder::new(file).unwrap();
            let tag = tiff::tags::Tag::Unknown(34675);
            if deep {
                let mut image = tiff.new_image::<RGB16>(64, 64).unwrap();
                image.encoder().write_tag(tag, &icc[..]).unwrap();
                image.write_data(&wide).unwrap();
            } else {
                let mut image = tiff.new_image::<RGB8>(64, 64).unwrap();
                image.encoder().write_tag(tag, &icc[..]).unwrap();
                image.write_data(&data).unwrap();
            }
        }
        _ => {
            let mut jpeg = image::codecs::jpeg::JpegEncoder::new_with_quality(file, 100);
            jpeg.set_icc_profile(p3_profile()).unwrap();
            jpeg.write_image(&data, 64, 64, image::ExtendedColorType::Rgb8).unwrap();
        }
    }
    path
}

/// The kinds of source to try. The stand-in reader gives no TIFF profile; Wine's readers give
/// only that one.
fn sources() -> &'static [&'static str] {
    if under_wine() {
        &["wide.tif"]
    } else if cfg!(windows) {
        &["wide.png", "wide.tif", "wide.jpg"]
    } else {
        &["wide.png", "wide.jpg"]
    }
}

fn centre(square: usize) -> (u32, u32) {
    (16 + 32 * (square as u32 % 2), 16 + 32 * (square as u32 / 2))
}

fn check(pixel: impl Fn(u32, u32) -> [u8; 3], tolerance: f64, what: &str) {
    for (i, p3) in P3.iter().enumerate() {
        let want = srgb(p3.map(|c| f64::from(c) / 255.0)).map(|v| v * 255.0);
        let (x, y) = centre(i);
        let got = pixel(x, y);
        for c in 0..3 {
            assert!((f64::from(got[c]) - want[c]).abs() <= tolerance, "{what}: square {i}: got {got:?}, want {want:?}");
        }
    }
}

// On Windows the real reader and colour engine; elsewhere their stand-ins.
#[cfg(windows)]
fn decoder() -> convert::WicDecoder {
    convert::WicDecoder
}
#[cfg(not(windows))]
fn decoder() -> RustDecoder {
    RustDecoder
}

fn to(path: &Path, format: Format) -> PathBuf {
    let options = Options { quality: 100, ..Default::default() };
    convert(path, format, &decoder(), &options, &AtomicBool::new(false), &mut |_| {}).unwrap()
}

#[test]
fn display_p3_colours_are_converted_to_srgb_for_every_format() {
    // the conversion is visible: the first square is far from its stored values
    assert!((srgb([200.0 / 255.0, 100.0 / 255.0, 50.0 / 255.0])[0] * 255.0 - 200.0).abs() > 10.0);
    for (&name, format) in sources().iter().flat_map(|n| Format::ALL.map(|f| (n, f))) {
        if format == Format::Avif && !READS_AVIF {
            continue;
        }
        let folder = Folder::new();
        let out = to(&source(&folder, name, false), format);
        // a JPEG source has already rounded its colours
        let extra = if name.ends_with("jpg") { 2.0 } else { 0.0 };
        let tolerance = extra
            + match format {
            Format::Png | Format::Tiff | Format::Bmp | Format::Qoi | Format::Ico | Format::Webp | Format::Pdf => 2.0,
            Format::Jpeg | Format::Jxl | Format::Avif => 4.0,
            // 256 colours
            Format::Gif => 6.0,
        };
        if format == Format::Pdf {
            let pages = pdf_pages(&out);
            let (w, _, rgb) = &pages[0];
            check(|x, y| rgb[((y * w + x) * 3) as usize..][..3].try_into().unwrap(), tolerance, "PDF");
        } else {
            let image = read_back(&out);
            check(|x, y| image.get_pixel(x, y).0[..3].try_into().unwrap(), tolerance, &format!("{name} to {}", format.label()));
            // no profile left to apply a second time
            assert!(!fs::read(&out).unwrap().windows(4).any(|w| w == b"acsp" || w == b"iCCP"), "{}", format.label());
        }
    }
}

#[test]
fn sixteen_bits_are_converted_in_sixteen() {
    let folder = Folder::new();
    let out = to(&source(&folder, sources()[0], true), Format::Png);
    let image = image::open(out).unwrap();
    assert_eq!(image.color(), image::ColorType::Rgb16);
    let image = image.into_rgb16();
    let want = srgb([200.0 / 255.0, 100.0 / 255.0, 50.0 / 255.0]);
    let got = image.get_pixel(16, 16).0;
    for c in 0..3 {
        assert!((f64::from(got[c]) / 65535.0 - want[c]).abs() < 0.003, "{got:?} {want:?}");
    }
}

#[test]
fn a_broken_profile_leaves_the_pixels_alone() {
    let folder = Folder::new();
    let path = folder.path("odd.png");
    let mut info = png::Info::with_size(8, 8);
    info.color_type = png::ColorType::Rgb;
    info.icc_profile = Some(vec![7u8; 200].into());
    let encoder = png::Encoder::with_info(BufWriter::new(fs::File::create(&path).unwrap()), info).unwrap();
    encoder.write_header().unwrap().write_image_data(&[90; 192]).unwrap();
    assert_eq!(read_back(&to(&path, Format::Bmp)).get_pixel(0, 0).0, [90, 90, 90, 255]);
}

/// An 8 x 8 flat PNG of `colour` with `chunks` (kind, data) before its picture data.
fn png_saying(folder: &Folder, name: &str, chunks: &[(&[u8; 4], &[u8])]) -> PathBuf {
    let path = folder.path(name);
    let mut bytes = Vec::new();
    {
        let mut info = png::Info::with_size(8, 8);
        info.color_type = png::ColorType::Rgb;
        let mut writer = png::Encoder::with_info(&mut bytes, info).unwrap().write_header().unwrap();
        for (kind, data) in chunks {
            writer.write_chunk(png::chunk::ChunkType(**kind), data).unwrap();
        }
        writer.write_image_data(&[200, 100, 50].repeat(64)).unwrap();
    }
    fs::write(&path, bytes).unwrap();
    path
}

fn first(path: &Path) -> [u8; 4] {
    read_back(&to(path, Format::Bmp)).get_pixel(0, 0).0
}

#[test]
fn a_png_that_only_names_its_colour_space_is_converted() {
    let folder = Folder::new();
    // linear light (gAMA 1.0): 200 of 255 is far brighter in sRGB
    let got = first(&png_saying(&folder, "linear.png", &[(b"gAMA", &100_000u32.to_be_bytes())]));
    let want = curve(200.0 / 255.0) * 255.0;
    assert!((f64::from(got[0]) - want).abs() <= 2.0, "{got:?} {want}");
    // the usual 1/2.2 with sRGB's primaries is left as it is
    assert_eq!(first(&png_saying(&folder, "usual.png", &[(b"gAMA", &45_455u32.to_be_bytes())])), [200, 100, 50, 255]);
    // cICP: Display P3 with the sRGB curve
    let got = first(&png_saying(&folder, "p3.png", &[(b"cICP", &[12, 13, 0, 1])]));
    let want = srgb([200.0 / 255.0, 100.0 / 255.0, 50.0 / 255.0]).map(|v| v * 255.0);
    assert!((0..3).all(|c| (f64::from(got[c]) - want[c]).abs() <= 2.0), "{got:?} {want:?}");
}

#[test]
fn a_jpeg_whose_camera_notes_say_adobe_rgb_is_converted() {
    let folder = Folder::new();
    let path = folder.path("camera.jpg");
    let data = [60u8, 180, 90].repeat(64);
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 100).write_image(&data, 8, 8, image::ExtendedColorType::Rgb8).unwrap();
    // EXIF: IFD0 points to the camera's list, which says ColorSpace 2
    let mut notes = b"Exif\0\0II*\0\x08\0\0\0\x01\0\x69\x87\x04\0\x01\0\0\0\x1a\0\0\0\0\0\0\0".to_vec();
    notes.extend(b"\x01\0\x01\xa0\x03\0\x01\0\0\0\x02\0\0\0\0\0\0\0");
    let mut app1 = vec![0xFF, 0xE1];
    app1.extend((notes.len() as u16 + 2).to_be_bytes());
    app1.extend(notes);
    jpeg.splice(2..2, app1);
    fs::write(&path, jpeg).unwrap();
    // Adobe RGB's green is wider than sRGB's: red all but goes
    let got = first(&path);
    assert!(got[0] < 30 && got[1].abs_diff(181) <= 4, "{got:?}");
}
