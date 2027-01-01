//! Every format written and read back.

mod common;
use common::*;
use convert::{Format, Options, Pixels};
use std::sync::atomic::AtomicBool;

const W: u32 = 64;
const H: u32 = 48;

fn source(folder: &Folder, alpha: bool) -> (std::path::PathBuf, image::RgbaImage) {
    let path = folder.path("in.png");
    let image = gradient(W, H, alpha);
    image.save(&path).unwrap();
    (path, image)
}

#[test]
fn every_format_is_written_and_read_back() {
    for alpha in [false, true] {
        for format in Format::ALL {
            let folder = Folder::new();
            let (path, original) = source(&folder, alpha);
            let out = run(&path, format).unwrap_or_else(|e| panic!("{}: {e}", format.label()));
            assert_eq!(out.extension().unwrap(), format.ext());
            // nothing but the source and the result
            assert_eq!(folder.names().len(), 2, "{:?}", folder.names());
            if format == Format::Pdf {
                let pages = pdf_pages(&out);
                assert_eq!(pages.len(), 1);
                let (w, h, rgb) = &pages[0];
                assert_eq!((*w, *h), (W, H));
                if alpha {
                    assert_eq!(&rgb[..3], &[255, 255, 255], "see-through is white");
                }
                continue;
            }
            if format == Format::Avif && !READS_AVIF {
                continue;
            }
            let back = read_back(&out);
            if format == Format::Ico {
                // a square, the picture in the middle
                assert_eq!(back.dimensions(), (W, W));
                assert_eq!(back.get_pixel(W / 2, 0)[3], 0);
                assert_eq!(back.get_pixel(W - 2, W / 2)[3], 255);
                continue;
            }
            assert_eq!(back.dimensions(), (W, H), "{}", format.label());
            let see_through = back.get_pixel(3, 3);
            let keeps = !matches!(format, Format::Jpeg | Format::Bmp);
            if alpha && keeps {
                assert!(see_through[3] < 8, "{}: {see_through:?}", format.label());
            } else if alpha {
                assert!(see_through.0.iter().all(|&c| c > 245), "{}: {see_through:?}", format.label());
            } else {
                assert_eq!(see_through[3], 255, "{}", format.label());
            }
            // compare where the source is opaque, away from the edge of the see-through part
            let mut wanted = original.clone();
            if alpha {
                for (x, y, p) in wanted.enumerate_pixels_mut() {
                    if x < W / 2 + 8 && y < H / 2 + 8 {
                        p[3] = 0;
                    }
                }
            }
            let off = difference(&wanted, &back);
            let limit = if format == Format::Gif { 8.0 } else { 4.0 };
            assert!(off < limit, "{} alpha={alpha}: mean difference {off}", format.label());
        }
    }
}

#[test]
fn exact_formats_give_the_same_pixels() {
    let folder = Folder::new();
    let (path, original) = source(&folder, true);
    for format in [Format::Png, Format::Tiff, Format::Qoi] {
        assert_eq!(read_back(&run(&path, format).unwrap()), original, "{}", format.label());
    }
    let options = Options { quality: 100, ..Default::default() };
    let out = convert::convert(&path, Format::Webp, &RustDecoder, &options, &AtomicBool::new(false), &mut |_| {}).unwrap();
    // under a see-through pixel the colour does not matter
    for (a, b) in read_back(&out).pixels().zip(original.pixels()) {
        assert!(a == b || (a[3] == 0 && b[3] == 0));
    }
    // a PDF keeps a drawing's pixels exactly
    let pages = pdf_pages(&run(&path, Format::Pdf).unwrap());
    let (opaque, _) = source(&folder, false);
    let exact = pdf_pages(&run(&opaque, Format::Pdf).unwrap());
    let want: Vec<u8> = gradient(W, H, false).pixels().flat_map(|p| [p[0], p[1], p[2]]).collect();
    assert_eq!(exact[0].2, want);
    assert_eq!(pages.len(), 1);
}

#[test]
fn transparency_values_between_are_kept() {
    let folder = Folder::new();
    let path = folder.path("half.png");
    let image = image::RgbaImage::from_fn(32, 32, |x, _| image::Rgba([200, 40, 90, (x * 8) as u8]));
    image.save(&path).unwrap();
    for format in [Format::Png, Format::Tiff, Format::Qoi, Format::Webp, Format::Avif, Format::Jxl, Format::Ico] {
        if format == Format::Avif && !READS_AVIF {
            continue;
        }
        let back = read_back(&run(&path, format).unwrap());
        for x in 0..32 {
            let got = back.get_pixel(x, 16)[3];
            assert!(got.abs_diff((x * 8) as u8) <= 3, "{} at {x}: {got}", format.label());
        }
    }
    // GIF has only seen or not seen
    let gif = read_back(&run(&path, Format::Gif).unwrap());
    assert_eq!((gif.get_pixel(5, 16)[3], gif.get_pixel(30, 16)[3]), (0, 255));
    // on white
    let bmp = read_back(&run(&path, Format::Bmp).unwrap());
    assert_eq!(bmp.get_pixel(0, 0).0, [255, 255, 255, 255]);
}

#[test]
fn odd_sizes() {
    for (w, h) in [(1, 1), (2, 3), (17, 9), (20_000, 1), (1, 20_000), (16_383, 2)] {
        for format in Format::ALL {
            let folder = Folder::new();
            let path = folder.path("odd.png");
            gradient(w, h, false).save(&path).unwrap();
            let result = run(&path, format);
            if format == Format::Webp && w.max(h) > 16_383 {
                assert!(matches!(result, Err(convert::Error::TooBigForFormat { .. })), "{w}x{h}");
                assert_eq!(folder.names(), ["odd.png"]);
                continue;
            }
            let out = result.unwrap_or_else(|e| panic!("{} {w}x{h}: {e}", format.label()));
            match format {
                Format::Pdf => assert_eq!((pdf_pages(&out)[0].0, pdf_pages(&out)[0].1), (w, h)),
                Format::Ico => {
                    let side = w.max(h).min(256);
                    assert_eq!(read_back(&out).dimensions(), (side, side), "{w}x{h}");
                }
                Format::Avif if !READS_AVIF => {}
                _ => assert_eq!(read_back(&out).dimensions(), (w, h), "{} {w}x{h}", format.label()),
            }
        }
    }
}

#[test]
fn one_see_through_pixel() {
    let folder = Folder::new();
    let path = folder.path("dot.png");
    image::RgbaImage::from_pixel(1, 1, image::Rgba([0, 0, 0, 0])).save(&path).unwrap();
    for format in Format::ALL {
        let out = run(&path, format).unwrap_or_else(|e| panic!("{}: {e}", format.label()));
        if format != Format::Pdf && (format != Format::Avif || READS_AVIF) {
            let p = read_back(&out).get_pixel(0, 0).0;
            if matches!(format, Format::Jpeg | Format::Bmp) {
                assert!(p[..3].iter().all(|&c| c > 250), "{}: {p:?}", format.label());
            } else {
                assert_eq!(p[3], 0, "{}", format.label());
            }
        }
    }
}

#[test]
fn large_pictures_in_several_pieces() {
    // past the block and group sizes of the encoders
    let folder = Folder::new();
    let path = folder.path("large.png");
    let original = gradient(2600, 1900, false);
    original.save(&path).unwrap();
    for format in [Format::Jxl, Format::Webp, Format::Avif] {
        if format == Format::Avif && !READS_AVIF {
            continue;
        }
        let back = read_back(&run(&path, format).unwrap());
        let off = difference(&original, &back);
        assert!(off < 3.0, "{}: {off}", format.label());
    }
}

#[test]
fn sixteen_bits() {
    let folder = Folder::new();
    let path = folder.path("deep.png");
    let deep = image::ImageBuffer::<image::Rgba<u16>, Vec<u16>>::from_fn(40, 30, |x, y| {
        image::Rgba([(x * 1601 + 3) as u16, (y * 2111 + 5) as u16, 33_000 + x as u16, if x < 20 { 65_535 } else { 1_000 }])
    });
    deep.save(&path).unwrap();
    // PNG and TIFF keep all 16 bits
    for format in [Format::Png, Format::Tiff] {
        let out = run(&path, format).unwrap();
        let back = image::open(&out).unwrap();
        assert_eq!(back.color(), image::ColorType::Rgba16, "{}", format.label());
        assert_eq!(back.into_rgba16(), deep, "{}", format.label());
    }
    // every other format gets them rounded to 8
    for format in Format::ALL {
        let out = run(&path, format).unwrap_or_else(|e| panic!("{}: {e}", format.label()));
        if format == Format::Qoi {
            let p = read_back(&out).get_pixel(10, 10).0;
            let want = deep.get_pixel(10, 10).0.map(|v| ((v as u32 * 255 + 32_767) / 65_535) as u8);
            assert_eq!(p, want);
        }
    }
    // without transparency
    let path = folder.path("grey.png");
    let grey = image::ImageBuffer::<image::Luma<u16>, Vec<u16>>::from_fn(9, 9, |x, y| image::Luma([(x * 7000 + y) as u16]));
    grey.save(&path).unwrap();
    for format in [Format::Png, Format::Tiff] {
        let back = image::open(run(&path, format).unwrap()).unwrap();
        assert_eq!(back.color(), image::ColorType::Rgb16);
        assert_eq!(back.into_rgb16().get_pixel(5, 3)[0], 35_003);
    }
}

#[test]
fn exif_turn_is_applied() {
    use image::codecs::jpeg::JpegEncoder;
    use image::ImageEncoder;
    // 80 x 40 as stored, the left half red
    let stored = image::RgbImage::from_fn(80, 40, |x, _| if x < 40 { image::Rgb([230, 20, 20]) } else { image::Rgb([20, 20, 230]) });
    let folder = Folder::new();
    for turn in 1..=8u8 {
        let mut exif = b"MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0".to_vec();
        exif.extend_from_slice(&[turn, 0, 0, 0, 0, 0, 0]);
        let mut bytes = Vec::new();
        let mut encoder = JpegEncoder::new_with_quality(&mut bytes, 95);
        encoder.set_exif_metadata(exif).unwrap();
        encoder.write_image(&stored, 80, 40, image::ExtendedColorType::Rgb8).unwrap();
        let path = folder.path(&format!("turn{turn}.jpg"));
        std::fs::write(&path, &bytes).unwrap();

        let back = read_back(&run(&path, Format::Png).unwrap());
        let mut want = image::DynamicImage::ImageRgb8(stored.clone());
        want.apply_orientation(image::metadata::Orientation::from_exif(turn).unwrap());
        let want = want.into_rgba8();
        assert_eq!(back.dimensions(), want.dimensions(), "turn {turn}");
        assert!(difference(&want, &back) < 6.0, "turn {turn}");
    }
}

#[test]
fn every_turn_moves_each_pixel_where_it_belongs() {
    struct Turned(u8);
    impl convert::Decoder for Turned {
        fn decode(&self, _: &std::path::Path, _: u64, _: &AtomicBool) -> Result<convert::Picture, convert::Error> {
            let data = (0..3 * 2).flat_map(|i| [i * 40, 0, 0, 255]).collect();
            Ok(convert::Picture { width: 3, height: 2, pixels: Pixels::Eight(data), orientation: self.0, profile: None })
        }
    }
    let folder = Folder::new();
    for turn in 0..=9u8 {
        let out = convert::convert(&folder.path("x"), Format::Png, &Turned(turn), &Options::default(), &AtomicBool::new(false), &mut |_| {}).unwrap();
        let stored = image::RgbaImage::from_fn(3, 2, |x, y| image::Rgba([((y * 3 + x) * 40) as u8, 0, 0, 255]));
        let mut want = image::DynamicImage::ImageRgba8(stored);
        if let Some(o) = image::metadata::Orientation::from_exif(turn) {
            want.apply_orientation(o);
        }
        assert_eq!(read_back(&out), want.into_rgba8(), "turn {turn}");
    }
}

#[test]
fn an_animation_gives_its_first_frame() {
    use image::codecs::gif::GifEncoder;
    let folder = Folder::new();
    let path = folder.path("moving.gif");
    let mut bytes = Vec::new();
    {
        let mut encoder = GifEncoder::new(&mut bytes);
        for colour in [[250, 0, 0, 255], [0, 250, 0, 255]] {
            encoder.encode_frame(image::Frame::new(image::RgbaImage::from_pixel(8, 8, image::Rgba(colour)))).unwrap();
        }
    }
    std::fs::write(&path, bytes).unwrap();
    for format in [Format::Png, Format::Webp, Format::Gif] {
        let back = read_back(&run(&path, format).unwrap());
        assert!(back.get_pixel(4, 4)[0] > 200 && back.get_pixel(4, 4)[1] < 40, "{}", format.label());
    }
}

#[test]
fn the_offered_formats() {
    use convert::menu_formats;
    let jpg = menu_formats(["JPG", "jpeg"]);
    assert_eq!(jpg.len(), Format::ALL.len());
    assert_eq!((jpg[0], *jpg.last().unwrap()), (Format::Png, Format::Jpeg));
    assert_eq!(menu_formats(["png", "jpg"]), Format::ALL);
    assert_eq!(menu_formats(["heic"]), Format::ALL);
    assert!(menu_formats(["png", "txt"]).is_empty());
    assert!(menu_formats(["qoi"]).is_empty());
    assert!(menu_formats([]).is_empty());
}

#[test]
fn camera_notes_and_place_are_carried_over() {
    use image::codecs::jpeg::JpegEncoder;
    use image::{ImageDecoder, ImageEncoder};
    // big-endian EXIF: make, turn 6, date and a place (GPS) with a latitude letter
    let mut exif = b"MM\0\x2a\0\0\0\x08".to_vec();
    let entry = |tag: u16, kind: u16, count: u32, value: [u8; 4]| {
        [&tag.to_be_bytes()[..], &kind.to_be_bytes(), &count.to_be_bytes(), &value].concat()
    };
    let (make, date) = (b"SECRETCAM\0", b"2001:02:03 04:05:06\0");
    let data = 8 + 2 + 4 * 12 + 4;
    let gps = data + make.len() + date.len();
    exif.extend_from_slice(&4u16.to_be_bytes());
    exif.extend(entry(0x010F, 2, make.len() as u32, (data as u32).to_be_bytes()));
    exif.extend(entry(0x0112, 3, 1, [0, 6, 0, 0]));
    exif.extend(entry(0x0132, 2, date.len() as u32, ((data + make.len()) as u32).to_be_bytes()));
    exif.extend(entry(0x8825, 4, 1, (gps as u32).to_be_bytes()));
    exif.extend_from_slice(&[0; 4]);
    exif.extend_from_slice(make);
    exif.extend_from_slice(date);
    exif.extend_from_slice(&1u16.to_be_bytes());
    exif.extend(entry(0x0001, 2, 2, *b"N\0\0\0"));
    exif.extend_from_slice(&[0; 4]);

    let folder = Folder::new();
    let path = folder.path("photo.jpg");
    let mut bytes = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut bytes, 95);
    encoder.set_exif_metadata(exif).unwrap();
    encoder.write_image(&[90; 80 * 40 * 3], 80, 40, image::ExtendedColorType::Rgb8).unwrap();
    std::fs::write(&path, &bytes).unwrap();

    let has = |b: &[u8], what: &[u8]| b.windows(what.len()).any(|w| w == what);
    assert!(has(&bytes, b"SECRETCAM") && has(&bytes, b"2001:02:03"));
    for format in Format::ALL {
        let out = run(&path, format).unwrap();
        let written = std::fs::read(&out).unwrap();
        let holds = matches!(format, Format::Jpeg | Format::Png | Format::Webp | Format::Avif | Format::Jxl | Format::Tiff);
        for what in [&b"SECRETCAM\0"[..], b"2001:02:03 04:05:06\0"] {
            assert_eq!(has(&written, what), holds, "{}: {}", format.label(), String::from_utf8_lossy(what));
        }
        if holds {
            // other programs' readers find them, and see an upright picture
            let exif = match format {
                Format::Jxl => {
                    let image = jxl_oxide::JxlImage::builder().open(&out).unwrap();
                    assert_eq!((image.width(), image.height()), (40, 80));
                    None
                }
                Format::Avif => None,
                _ => {
                    let mut decoder = image::ImageReader::open(&out).unwrap().with_guessed_format().unwrap().into_decoder().unwrap();
                    assert_eq!(decoder.orientation().unwrap(), image::metadata::Orientation::NoTransforms, "{}", format.label());
                    decoder.exif_metadata().unwrap()
                }
            };
            if matches!(format, Format::Jpeg | Format::Png | Format::Webp) {
                assert!(has(&exif.unwrap(), b"SECRETCAM"), "{}", format.label());
            }
        }
        // turned (an icon is square)
        if !matches!(format, Format::Pdf | Format::Ico) && (format != Format::Avif || READS_AVIF) {
            assert_eq!(read_back(&out).dimensions(), (40, 80), "{}", format.label());
        }
    }
}
