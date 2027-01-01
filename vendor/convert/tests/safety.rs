//! Broken files, names, cancelling and folders that cannot be written.

mod common;
use common::*;
use convert::{convert, images_to_pdf, Error, Format, Options};
use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};

fn picture(folder: &Folder, name: &str) -> std::path::PathBuf {
    let path = folder.path(name);
    gradient(40, 30, false).save(&path).unwrap();
    path
}

#[test]
fn broken_files_give_an_error_and_leave_nothing() {
    let folder = Folder::new();
    let good = fs::read(picture(&folder, "good.png")).unwrap();
    fs::write(folder.path("cut.png"), &good[..good.len() / 2]).unwrap();
    fs::write(folder.path("noise.jpg"), (0..5000u32).map(|i| (i * 7919 % 251) as u8).collect::<Vec<_>>()).unwrap();
    fs::write(folder.path("empty.webp"), b"").unwrap();
    fs::remove_file(folder.path("good.png")).unwrap();
    for name in ["cut.png", "noise.jpg", "empty.webp", "missing.png"] {
        for format in [Format::Jpeg, Format::Pdf] {
            let e = run(&folder.path(name), format).unwrap_err();
            assert!(matches!(e, Error::Unreadable { .. }), "{name}: {e:?}");
            assert!(e.to_string().contains(name), "{e}");
        }
    }
    assert_eq!(folder.names(), ["cut.png", "empty.webp", "noise.jpg"]);
}

#[test]
fn a_huge_declared_size_is_refused() {
    let folder = Folder::new();
    // a BMP header saying 60000 x 60000, with no pixels behind it
    let mut bmp = b"BM".to_vec();
    for v in [54u32, 0, 54, 40, 60_000, 60_000] {
        bmp.extend_from_slice(&v.to_le_bytes());
    }
    bmp.extend_from_slice(&[1, 0, 24, 0]);
    bmp.extend_from_slice(&[0; 24]);
    let path = folder.path("huge.bmp");
    fs::write(&path, bmp).unwrap();
    assert!(matches!(run(&path, Format::Png), Err(Error::TooLarge { width: 60_000, .. })));
    // and the limit is the caller's
    let small = picture(&folder, "small.png");
    let options = Options { max_pixels: 1000, ..Default::default() };
    let e = convert(&small, Format::Jpeg, &RustDecoder, &options, &AtomicBool::new(false), &mut |_| {});
    assert!(matches!(e, Err(Error::TooLarge { .. })));
    assert_eq!(folder.names(), ["huge.bmp", "small.png"]);
}

#[test]
fn the_heavy_formats_have_their_own_limit() {
    // 65 million pixels of one colour: taken by the light writers, refused by AVIF and JPEG XL
    struct Big;
    impl convert::Decoder for Big {
        fn decode(&self, _: &std::path::Path, _: u64, _: &AtomicBool) -> Result<convert::Picture, Error> {
            Ok(convert::Picture { width: 8125, height: 8000, pixels: convert::Pixels::Eight(vec![255; 8125 * 8000 * 4]), orientation: 1, profile: None })
        }
    }
    let folder = Folder::new();
    for format in [Format::Avif, Format::Jxl] {
        let e = convert(&folder.path("a.png"), format, &Big, &Options::default(), &AtomicBool::new(false), &mut |_| {});
        assert!(matches!(e, Err(Error::TooBigForFormat { .. })), "{e:?}");
    }
    assert!(folder.names().is_empty());
    convert(&folder.path("a.png"), Format::Qoi, &Big, &Options::default(), &AtomicBool::new(false), &mut |_| {}).unwrap();
}

#[test]
fn a_decoder_whose_data_does_not_fit_is_refused() {
    struct Wrong;
    impl convert::Decoder for Wrong {
        fn decode(&self, _: &std::path::Path, _: u64, _: &AtomicBool) -> Result<convert::Picture, Error> {
            Ok(convert::Picture { width: 10, height: 10, pixels: convert::Pixels::Eight(vec![0; 12]), orientation: 6, profile: None })
        }
    }
    let folder = Folder::new();
    let e = convert(&folder.path("a.png"), Format::Png, &Wrong, &Options::default(), &AtomicBool::new(false), &mut |_| {});
    assert!(matches!(e, Err(Error::Unreadable { .. })));
    assert!(folder.names().is_empty());
}

#[test]
fn a_taken_name_gets_a_number_and_nothing_is_replaced() {
    let folder = Folder::new();
    let source = picture(&folder, "photo.png");
    fs::write(folder.path("photo.jpg"), b"mine").unwrap();
    fs::create_dir(folder.path("photo (2).jpg")).unwrap();
    let a = run(&source, Format::Jpeg).unwrap();
    let b = run(&source, Format::Jpeg).unwrap();
    assert_eq!(a.file_name().unwrap(), "photo (3).jpg");
    assert_eq!(b.file_name().unwrap(), "photo (4).jpg");
    assert_eq!(fs::read(folder.path("photo.jpg")).unwrap(), b"mine");
    // to its own format: the original stays
    let before = fs::read(&source).unwrap();
    assert_eq!(run(&source, Format::Png).unwrap().file_name().unwrap(), "photo (2).png");
    assert_eq!(fs::read(&source).unwrap(), before);
}

#[cfg(unix)]
#[test]
fn a_link_with_the_new_name_is_not_followed() {
    let folder = Folder::new();
    let source = picture(&folder, "photo.png");
    std::os::unix::fs::symlink(folder.path("nowhere"), folder.path("photo.qoi")).unwrap();
    assert_eq!(run(&source, Format::Qoi).unwrap().file_name().unwrap(), "photo (2).qoi");
    assert!(!folder.path("nowhere").exists());
}

#[test]
fn runs_at_the_same_time_take_different_names() {
    let folder = Folder::new();
    let source = picture(&folder, "photo.png");
    let mut made: Vec<_> = std::thread::scope(|s| {
        let threads: Vec<_> = (0..16).map(|_| s.spawn(|| run(&source, Format::Bmp).unwrap())).collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    made.sort();
    made.dedup();
    assert_eq!(made.len(), 16);
    assert_eq!(folder.names().len(), 17, "{:?}", folder.names());
    let size = fs::metadata(&made[0]).unwrap().len();
    assert!(made.iter().all(|p| fs::metadata(p).unwrap().len() == size));
}

#[test]
fn cancel_leaves_nothing() {
    for format in Format::ALL {
        // before the start, and at each step the progress reports
        for at in [None, Some(0), Some(40), Some(90), Some(99)] {
            let folder = Folder::new();
            let source = picture(&folder, "photo.png");
            let cancel = AtomicBool::new(at.is_none());
            let mut seen = Vec::new();
            let result = convert(&source, format, &RustDecoder, &Options::default(), &cancel, &mut |p| {
                seen.push(p);
                if at == Some(p) {
                    cancel.store(true, Ordering::Relaxed);
                }
            });
            let fired = at.is_none_or(|a| seen.contains(&a));
            if fired {
                assert!(matches!(result, Err(Error::Cancelled)), "{} at {at:?}: {result:?}", format.label());
                assert_eq!(folder.names(), ["photo.png"], "{} at {at:?}", format.label());
            } else {
                result.unwrap();
            }
        }
    }
}

#[test]
fn progress_runs_from_0_to_100() {
    let folder = Folder::new();
    let source = picture(&folder, "photo.png");
    for sources in [1, 3] {
        let list = vec![source.clone(); sources];
        let mut seen = Vec::new();
        images_to_pdf(&list, &RustDecoder, &Options::default(), &AtomicBool::new(false), &mut |p| seen.push(p), &mut Vec::new()).unwrap();
        assert_eq!((seen[0], *seen.last().unwrap()), (0, 100));
        assert!(seen.windows(2).all(|w| w[0] <= w[1]), "{seen:?}");
    }
}

#[test]
fn several_pictures_into_one_pdf() {
    let folder = Folder::new();
    let album = folder.path("Holiday é 写真");
    fs::create_dir(&album).unwrap();
    let sizes = [(30, 20), (20, 30), (3000, 10)];
    let sources: Vec<_> = sizes
        .iter()
        .enumerate()
        .map(|(i, &(w, h))| {
            let path = album.join(format!("{i}.{}", ["png", "jpg", "bmp"][i]));
            image::DynamicImage::ImageRgba8(gradient(w, h, false)).into_rgb8().save(&path).unwrap();
            path
        })
        .collect();
    let options = Options::default();
    let no = AtomicBool::new(false);
    let out = images_to_pdf(&sources, &RustDecoder, &options, &no, &mut |_| {}, &mut Vec::new()).unwrap();
    assert_eq!(out.file_name().unwrap(), "Holiday é 写真.pdf");
    let pages = pdf_pages(&out);
    assert_eq!(pages.iter().map(|p| (p.0, p.1)).collect::<Vec<_>>(), sizes);
    assert!(pages.iter().all(|p| p.2.len() == (p.0 * p.1 * 3) as usize));
    let again = images_to_pdf(&sources, &RustDecoder, &options, &no, &mut |_| {}, &mut Vec::new()).unwrap();
    assert_eq!(again.file_name().unwrap(), "Holiday é 写真 (2).pdf");

    // one broken picture: left out and named
    fs::write(&sources[1], b"not a picture").unwrap();
    let mut skipped = Vec::new();
    let out = images_to_pdf(&sources, &RustDecoder, &options, &no, &mut |_| {}, &mut skipped).unwrap();
    assert_eq!(pdf_pages(&out).len(), 2);
    assert!(skipped.len() == 1 && skipped[0].to_string().contains("1.jpg"), "{skipped:?}");
    // none readable: no PDF, and why
    let before = fs::read_dir(&album).unwrap().count();
    let mut skipped = Vec::new();
    let e = images_to_pdf(&[&sources[1]], &RustDecoder, &options, &no, &mut |_| {}, &mut skipped).unwrap_err();
    assert!(e.to_string().contains("1.jpg") && skipped.is_empty(), "{e} {skipped:?}");
    assert_eq!(fs::read_dir(&album).unwrap().count(), before);

    // cancel between pages
    let cancel = AtomicBool::new(false);
    let e = images_to_pdf(&[&sources[0], &sources[2]], &RustDecoder, &options, &cancel, &mut |p| cancel.store(p > 0, Ordering::Relaxed), &mut Vec::new());
    assert!(matches!(e, Err(Error::Cancelled)));
    assert_eq!(fs::read_dir(&album).unwrap().count(), before);

    assert!(matches!(images_to_pdf::<&str>(&[], &RustDecoder, &options, &no, &mut |_| {}, &mut Vec::new()), Err(Error::NoSources)));
}

#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_written() {
    use std::os::unix::fs::PermissionsExt;
    let folder = Folder::new();
    let source = picture(&folder, "photo.png");
    fs::set_permissions(&folder.0, fs::Permissions::from_mode(0o555)).unwrap();
    // an administrator writes anyway, and there is nothing to test then
    if fs::write(folder.path("probe"), b"").is_ok() {
        fs::remove_file(folder.path("probe")).unwrap();
        fs::set_permissions(&folder.0, fs::Permissions::from_mode(0o755)).unwrap();
        eprintln!("SKIPPED a_folder_that_cannot_be_written: this user can write a read-only folder");
        return;
    }
    for format in [Format::Png, Format::Pdf] {
        match run(&source, format) {
            Err(Error::Write { error, .. }) => assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied),
            other => panic!("{}: {other:?}", format.label()),
        }
    }
    assert_eq!(folder.names(), ["photo.png"]);
    fs::set_permissions(&folder.0, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn online_only_is_told_from_the_attributes() {
    use convert::is_online_only;
    // offline, recall on open, recall on data access (OneDrive's "online only")
    for attributes in [0x1000, 0x4_0000, 0x40_0000, 0x40_0000 | 0x20 | 0x400] {
        assert!(is_online_only(attributes), "{attributes:#x}");
    }
    // normal, archive, hidden, a link, and a cloud file that is kept on this computer (pinned)
    for attributes in [0, 0x80, 0x20, 0x2, 0x400, 0x8_0000 | 0x400 | 0x20] {
        assert!(!is_online_only(attributes), "{attributes:#x}");
    }
}
