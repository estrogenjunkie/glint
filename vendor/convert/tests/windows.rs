//! The reader that uses Windows' codecs. Sources are made with the Rust writers.
#![cfg(windows)]

mod common;
use common::*;
use convert::{convert, Decoder, Error, Format, Options, Pixels, WicDecoder};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

fn run_wic(source: &Path, format: Format) -> Result<PathBuf, Error> {
    convert(source, format, &WicDecoder, &Options::default(), &AtomicBool::new(false), &mut |_| {})
}

#[test]
fn windows_reads_what_it_can() {
    for (ext, limit) in [("png", 0.5), ("bmp", 0.5), ("tif", 0.5), ("jpg", 3.0), ("gif", 8.0), ("ico", 0.5)] {
        let folder = Folder::new();
        let path = folder.path(&format!("in.{ext}"));
        let original = gradient(64, 64, false);
        if ext == "jpg" {
            image::DynamicImage::ImageRgba8(original.clone()).into_rgb8().save(&path).unwrap();
        } else {
            original.save(&path).unwrap();
        }
        let out = run_wic(&path, Format::Qoi).unwrap_or_else(|e| panic!("{ext}: {e}"));
        // (the temporary file is hidden; the finished one isn't)
        assert_eq!(std::os::windows::fs::MetadataExt::file_attributes(&fs::metadata(&out).unwrap()) & 2, 0);
        let off = difference(&original, &read_back(&out));
        assert!(off <= limit, "{ext}: {off}");
    }
}

#[test]
fn transparency_and_16_bits_come_through() {
    let folder = Folder::new();
    let path = folder.path("see.png");
    let original = gradient(40, 40, true);
    original.save(&path).unwrap();
    for format in [Format::Png, Format::Tiff, Format::Gif, Format::Qoi] {
        let back = read_back(&run_wic(&path, format).unwrap());
        assert_eq!((back.get_pixel(3, 3)[3], back.get_pixel(30, 30)[3]), (0, 255), "{}", format.label());
    }
    let deep = image::ImageBuffer::<image::Rgba<u16>, Vec<u16>>::from_fn(20, 10, |x, y| image::Rgba([(x * 3001) as u16, (y * 5001) as u16, 7, 65_535]));
    let path = folder.path("deep.png");
    deep.save(&path).unwrap();
    for format in [Format::Png, Format::Tiff] {
        let back = image::open(run_wic(&path, format).unwrap()).unwrap();
        assert_eq!(back.into_rgba16(), deep, "{}", format.label());
    }
}

#[test]
fn exif_turn() {
    if under_wine() {
        eprintln!("SKIPPED exif_turn: Wine reads no EXIF from a JPEG");
        return;
    }
    use image::codecs::jpeg::JpegEncoder;
    use image::ImageEncoder;
    let folder = Folder::new();
    let mut exif = b"MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0".to_vec();
    exif.extend_from_slice(&[6, 0, 0, 0, 0, 0, 0]);
    let mut bytes = Vec::new();
    let mut encoder = JpegEncoder::new(&mut bytes);
    encoder.set_exif_metadata(exif).unwrap();
    encoder.write_image(&[128u8; 80 * 40 * 3], 80, 40, image::ExtendedColorType::Rgb8).unwrap();
    let path = folder.path("side.jpg");
    fs::write(&path, bytes).unwrap();
    assert_eq!(read_back(&run_wic(&path, Format::Png).unwrap()).dimensions(), (40, 80));
}

#[test]
fn the_first_gif_frame_sits_on_its_canvas() {
    let folder = Folder::new();
    // a 4 x 4 canvas with a 2 x 2 red frame at (1, 1)
    let mut gif = b"GIF89a\x04\0\x04\0\x80\0\0\xff\0\0\0\0\0".to_vec();
    gif.extend_from_slice(b",\x01\0\x01\0\x02\0\x02\0\0\x02\x03\x04\x00\x05\0;");
    let path = folder.path("part.gif");
    fs::write(&path, gif).unwrap();
    let back = read_back(&run_wic(&path, Format::Png).unwrap());
    assert_eq!(back.dimensions(), (4, 4));
    assert_eq!((back.get_pixel(0, 0)[3], back.get_pixel(1, 1).0), (0, [255, 0, 0, 255]));
}

#[test]
fn an_icon_gives_its_largest_size() {
    let folder = Folder::new();
    let source = folder.path("big.png");
    gradient(200, 200, false).save(&source).unwrap();
    let icon = run_wic(&source, Format::Ico).unwrap();
    assert_eq!(read_back(&run_wic(&icon, Format::Png).unwrap()).dimensions(), (200, 200));
}

#[test]
fn broken_and_huge_files() {
    let folder = Folder::new();
    fs::write(folder.path("noise.jpg"), [7u8; 500]).unwrap();
    fs::write(folder.path("empty.png"), []).unwrap();
    for name in ["noise.jpg", "empty.png", "missing.png"] {
        assert!(matches!(run_wic(&folder.path(name), Format::Png), Err(Error::Unreadable { .. })), "{name}");
    }
    let path = folder.path("big.png");
    gradient(100, 100, false).save(&path).unwrap();
    assert!(matches!(WicDecoder.decode(&path, 9_999, &AtomicBool::new(false)), Err(Error::TooLarge { .. })));
    let picture = WicDecoder.decode(&path, 10_000, &AtomicBool::new(false)).unwrap();
    assert!(matches!(picture.pixels, Pixels::Eight(_)));
}

#[test]
fn a_picture_that_is_cut_short_is_refused() {
    let folder = Folder::new();
    for ext in ["png", "jpg", "gif", "bmp", "tif"] {
        let path = folder.path(&format!("whole.{ext}"));
        let picture = image::DynamicImage::ImageRgba8(gradient(300, 200, false));
        if ext == "jpg" { picture.to_rgb8().save(&path) } else { picture.save(&path) }.unwrap();
        run_wic(&path, Format::Qoi).unwrap_or_else(|e| panic!("{ext}: {e}"));
        let bytes = fs::read(&path).unwrap();
        for part in [bytes.len() / 5, bytes.len() * 9 / 10] {
            let cut = folder.path(&format!("cut.{ext}"));
            fs::write(&cut, &bytes[..part]).unwrap();
            assert!(matches!(run_wic(&cut, Format::Png), Err(Error::Unreadable { .. })), "{ext} {part}");
        }
    }
}

#[test]
fn a_path_longer_than_260_characters() {
    let folder = Folder::new();
    let mut deep = folder.0.clone();
    for _ in 0..6 {
        deep.push("a".repeat(50));
    }
    fs::create_dir_all(&deep).unwrap();
    let path = deep.join("in.png");
    gradient(8, 8, false).save(&path).unwrap();
    for format in [Format::Png, Format::Pdf] {
        let out = run_wic(&path, format).unwrap_or_else(|e| panic!("{}: {e}", format.label()));
        assert!(out.exists());
    }
}

/// FILE_ATTRIBUTE_OFFLINE is the one of the three that a program may set, so it can be tried.
#[test]
fn an_online_only_file_is_refused_unread() {
    #[link(name = "kernel32")]
    extern "system" {
        fn SetFileAttributesW(name: *const u16, attributes: u32) -> i32;
    }
    let folder = Folder::new();
    let path = folder.path("cloud.png");
    gradient(8, 8, false).save(&path).unwrap();
    let wide: Vec<u16> = path.to_str().unwrap().encode_utf16().chain([0]).collect();
    // SAFETY: a NUL-terminated name.
    assert!(unsafe { SetFileAttributesW(wide.as_ptr(), 0x1000) } != 0);
    use std::os::windows::fs::MetadataExt;
    if fs::metadata(&path).unwrap().file_attributes() & 0x1000 == 0 {
        assert!(under_wine(), "the attribute did not stick");
        eprintln!("SKIPPED an_online_only_file_is_refused_unread: Wine does not keep the attribute");
        return;
    }
    for format in [Format::Jpeg, Format::Pdf] {
        let e = run_wic(&path, format).unwrap_err();
        assert!(matches!(e, Error::OnlineOnly { .. }), "{e:?}");
    }
    assert_eq!(folder.names(), ["cloud.png"]);
    let options = Options { download: true, ..Default::default() };
    convert(&path, Format::Jpeg, &WicDecoder, &options, &AtomicBool::new(false), &mut |_| {}).unwrap();
}

/// What Windows' own readers find of the date and the camera in `path`: None where Windows has no
/// reader for the kind.
fn read_by_windows(path: &Path) -> Option<(Option<String>, bool)> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Foundation::GENERIC_READ;
    use windows::Win32::Graphics::Imaging::{CLSID_WICImagingFactory, IWICImagingFactory, WICDecodeMetadataCacheOnDemand};
    use windows::Win32::System::Com::StructuredStorage::{PropVariantToStringAlloc, PROPVARIANT};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
    // SAFETY: COM on this test's own thread; the returned string is freed.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).unwrap();
        let decoder = factory.CreateDecoderFromFilename(&HSTRING::from(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand).ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let Ok(reader) = frame.GetMetadataQueryReader() else { return Some((None, false)) };
        let find = |names: &[&str]| {
            names.iter().find_map(|name| {
                let name = HSTRING::from(*name);
                let mut value = PROPVARIANT::default();
                reader.GetMetadataByName(PCWSTR(name.as_ptr()), &mut value).ok()?;
                let text = PropVariantToStringAlloc(&value).ok()?;
                let out = text.to_string().ok();
                CoTaskMemFree(Some(text.0 as *const _));
                out
            })
        };
        let camera = find(&["System.Photo.CameraManufacturer", "/app1/ifd/{ushort=271}", "/ifd/{ushort=271}"]);
        let dated = find(&["System.Photo.DateTaken", "/app1/ifd/exif/{ushort=36867}", "/ifd/exif/{ushort=36867}"]).is_some();
        Some((camera, dated))
    }
}

/// Windows reads the date and the camera back from what was made. Run with --nocapture to see which
/// other kinds its readers find them in.
#[test]
fn windows_reads_the_camera_notes_back() {
    if under_wine() {
        eprintln!("SKIPPED windows_reads_the_camera_notes_back: Wine reads no EXIF from a JPEG");
        return;
    }
    use image::codecs::jpeg::JpegEncoder;
    use image::ImageEncoder;
    // big end first: the camera's maker, and under the camera's list the date taken
    let mut exif = b"MM\0\x2a\0\0\0\x08\0\x02".to_vec();
    exif.extend_from_slice(&[1, 0x0F, 0, 2, 0, 0, 0, 5, 0, 0, 0, 38]);
    exif.extend_from_slice(&[0x87, 0x69, 0, 4, 0, 0, 0, 1, 0, 0, 0, 44]);
    exif.extend_from_slice(&[0; 4]);
    exif.extend_from_slice(b"ACME\0\0");
    exif.extend_from_slice(&[0, 1, 0x90, 0x03, 0, 2, 0, 0, 0, 20, 0, 0, 0, 62, 0, 0, 0, 0]);
    exif.extend_from_slice(b"2001:02:03 04:05:06\0");
    let folder = Folder::new();
    let mut bytes = Vec::new();
    let mut encoder = JpegEncoder::new(&mut bytes);
    encoder.set_exif_metadata(exif).unwrap();
    encoder.write_image(&[128u8; 80 * 40 * 3], 80, 40, image::ExtendedColorType::Rgb8).unwrap();
    let path = folder.path("photo.jpg");
    fs::write(&path, bytes).unwrap();
    for format in [Format::Jpeg, Format::Tiff, Format::Png, Format::Webp, Format::Avif, Format::Jxl] {
        let found = read_by_windows(&run_wic(&path, format).unwrap());
        println!("{}: {found:?}", format.label());
        if matches!(format, Format::Jpeg | Format::Tiff | Format::Png) {
            let (camera, dated) = found.expect("Windows reads it");
            assert_eq!((camera.as_deref(), dated), (Some("ACME"), true), "{}", format.label());
        }
    }
}
