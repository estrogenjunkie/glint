//! Windows' own imaging (WIC): reads the sources and writes JPEG.

use std::fs::File;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use windows::core::{w, Result as WinResult, GUID, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HGLOBAL, WINCODEC_ERR_COMPONENTNOTFOUND};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::StructuredStorage::{CreateStreamOnHGlobal, IPropertyBag2, PropVariantGetElementCount, PropVariantToBuffer, PropVariantToUInt32, PROPBAG2, PROPVARIANT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IStream, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, STREAM_SEEK_END, STREAM_SEEK_SET,
};
use windows::Win32::System::Variant::VARIANT;

use crate::encode::Cancel;
use crate::pixels::{self, Picture, Pixels};
use crate::{Decoder, Error, Format};

/// Rows handed to the writer between two looks at the cancel flag.
const BAND: u32 = 256;

/// COM, started for as long as this lives. A thread that already has it keeps its own kind.
struct Com(bool);

impl Com {
    fn start() -> Com {
        // SAFETY: balanced by the drop below when it succeeds.
        Com(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: this thread's own successful start.
            unsafe { CoUninitialize() }
        }
    }
}

fn factory() -> WinResult<IWICImagingFactory> {
    // SAFETY: plain COM object creation.
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
}

/// Reads sources with Windows' codecs: the first frame (of an icon, the largest).
pub struct WicDecoder;

impl Decoder for WicDecoder {
    fn decode(&self, path: &Path, max_pixels: u64, cancel: &AtomicBool) -> Result<Picture, Error> {
        let cancel = Cancel(cancel);
        let unreadable = |why: String| Error::Unreadable { path: path.to_path_buf(), why };
        // (no reader for it: Windows' words for that, "The component cannot be found", explain nothing)
        let win = |e: windows::core::Error| unreadable(if e.code() == WINCODEC_ERR_COMPONENTNOTFOUND { String::new() } else { e.message() });
        // opened here, so that long paths work
        let file = File::open(path).map_err(|e| unreadable(e.to_string()))?;
        if file.metadata().is_ok_and(|m| m.len() == 0) {
            return Err(unreadable("the file is empty".into()));
        }
        cancel.check()?;
        // declared before every COM object, so dropped after them
        let _com = Com::start();
        // SAFETY: `file` outlives the decoder; every buffer has the size passed with it.
        unsafe {
            let factory = factory().map_err(win)?;
            let decoder = factory
                .CreateDecoderFromFileHandle(file.as_raw_handle() as usize, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
                .map_err(win)?;
            let container = decoder.GetContainerFormat().map_err(win)?;
            let mut index = 0;
            if container == GUID_ContainerFormatIco {
                let mut best = 0u64;
                for i in 0..decoder.GetFrameCount().map_err(win)?.min(256) {
                    let (mut w, mut h) = (0u32, 0u32);
                    if decoder.GetFrame(i).and_then(|f| f.GetSize(&mut w, &mut h)).is_ok() && w as u64 * h as u64 > best {
                        (best, index) = (w as u64 * h as u64, i);
                    }
                }
            }
            let frame = decoder.GetFrame(index).map_err(win)?;
            let (mut width, mut height) = (0u32, 0u32);
            frame.GetSize(&mut width, &mut height).map_err(win)?;
            // a GIF's first frame may cover only part of its canvas
            let mut place = None;
            if container == GUID_ContainerFormatGif {
                let number = |reader: WinResult<IWICMetadataQueryReader>, name: PCWSTR| -> Option<u32> {
                    let mut value = PROPVARIANT::default();
                    reader.ok()?.GetMetadataByName(name, &mut value).ok()?;
                    PropVariantToUInt32(&value).ok()
                };
                let canvas = (number(decoder.GetMetadataQueryReader(), w!("/logscrdesc/Width")), number(decoder.GetMetadataQueryReader(), w!("/logscrdesc/Height")));
                if let (Some(cw), Some(ch)) = canvas {
                    let left = number(frame.GetMetadataQueryReader(), w!("/imgdesc/Left")).unwrap_or(0);
                    let top = number(frame.GetMetadataQueryReader(), w!("/imgdesc/Top")).unwrap_or(0);
                    if cw > 0 && ch > 0 && (cw, ch, left, top) != (width, height, 0, 0) {
                        place = Some((cw, ch, left, top));
                    }
                }
            }
            let (all_w, all_h) = place.map_or((width, height), |p| (p.0.max(width), p.1.max(height)));
            let count = all_w as u64 * all_h as u64;
            let too_large = || Error::TooLarge { path: path.to_path_buf(), width: all_w, height: all_h, limit: max_pixels };
            if count > max_pixels || count.saturating_mul(8) > u32::MAX as u64 {
                return Err(too_large());
            }
            if count == 0 {
                return Err(unreadable("it has no pixels".into()));
            }

            let stored = frame.GetPixelFormat().map_err(win)?;
            let mut profile = profile(&factory, &frame);
            // CMYK is converted here, with its profile; anything else is read as it is
            let cmyk = if stored == GUID_WICPixelFormat32bppCMYK || stored == GUID_WICPixelFormat64bppCMYK {
                read_cmyk(&frame, stored == GUID_WICPixelFormat64bppCMYK, profile.as_deref(), width, height)?
            } else {
                None
            };
            let (mut bytes, deep) = match cmyk {
                Some(converted) => {
                    profile = None;
                    converted
                }
                None => read_frame(&factory, &frame, &stored, width, height).map_err(|e| match e {
                    ReadError::Memory => Error::OutOfMemory,
                    ReadError::Windows(e) => win(e),
                })?,
            };
            let stride = width as usize * if deep { 8 } else { 4 };
            cancel.check()?;

            if let Some((cw, ch, left, top)) = place {
                let px = if deep { 8 } else { 4 };
                let mut canvas: Vec<u8> = pixels::reserve(all_w as usize * all_h as usize * px)?;
                canvas.resize(all_w as usize * all_h as usize * px, 0);
                let (left, top) = (left.min(cw.saturating_sub(1)), top.min(ch.saturating_sub(1)));
                for (y, line) in bytes.chunks_exact(stride).enumerate().take((all_h - top.min(all_h)) as usize) {
                    let at = ((top as usize + y) * all_w as usize + left as usize) * px;
                    let n = line.len().min((all_w - left) as usize * px);
                    canvas[at..at + n].copy_from_slice(&line[..n]);
                }
                bytes = canvas;
                (width, height) = (all_w, all_h);
            }

            let pixels = if deep {
                let mut words = pixels::reserve(bytes.len() / 2)?;
                words.extend(bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])));
                Pixels::Sixteen(words)
            } else {
                Pixels::Eight(bytes)
            };
            Ok(Picture { width, height, pixels, orientation: orientation(&frame), profile })
        }
    }
}

enum ReadError {
    Memory,
    Windows(windows::core::Error),
}

impl From<windows::core::Error> for ReadError {
    fn from(e: windows::core::Error) -> Self {
        ReadError::Windows(e)
    }
}

/// The frame as RGBA: 16 bits a channel (true) when it is stored so, else 8.
///
/// # Safety
/// COM must be started; `width` and `height` are the frame's, and `width * height * 8` fits in u32.
unsafe fn read_frame(
    factory: &IWICImagingFactory,
    frame: &IWICBitmapFrameDecode,
    stored: &GUID,
    width: u32,
    height: u32,
) -> Result<(Vec<u8>, bool), ReadError> {
    let pixels = width as usize * height as usize;
    let room = |len: usize| {
        let mut v: Vec<u8> = pixels::reserve(len).map_err(|_| ReadError::Memory)?;
        v.resize(len, 0);
        Ok::<_, ReadError>(v)
    };
    // The usual 16-bit layouts are taken as they are and filled out here.
    let channels = if *stored == GUID_WICPixelFormat64bppRGBA {
        Some(4)
    } else if *stored == GUID_WICPixelFormat48bppRGB {
        Some(3)
    } else if *stored == GUID_WICPixelFormat16bppGray {
        Some(1)
    } else {
        None
    };
    if let Some(channels) = channels {
        let mut raw = room(pixels * channels * 2)?;
        frame.CopyPixels(std::ptr::null(), width * channels as u32 * 2, &mut raw)?;
        if channels == 4 {
            return Ok((raw, true));
        }
        let mut out = room(pixels * 8)?;
        for (from, to) in raw.chunks_exact(channels * 2).zip(out.chunks_exact_mut(8)) {
            for (c, value) in to[..6].chunks_exact_mut(2).enumerate() {
                value.copy_from_slice(&from[if channels == 1 { 0..2 } else { c * 2..c * 2 + 2 }]);
            }
            to[6..].fill(0xFF);
        }
        return Ok((out, true));
    }
    let convert = |target: &GUID| -> WinResult<IWICFormatConverter> {
        let converter = factory.CreateFormatConverter()?;
        converter.Initialize(frame, target, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        Ok(converter)
    };
    let other_deep = [GUID_WICPixelFormat48bppBGR, GUID_WICPixelFormat64bppBGRA, GUID_WICPixelFormat64bppPRGBA, GUID_WICPixelFormat64bppPBGRA].contains(stored);
    // a codec set without that conversion reads 8 bits
    let (converter, deep) = match other_deep.then(|| convert(&GUID_WICPixelFormat64bppRGBA)) {
        Some(Ok(c)) => (c, true),
        _ => (convert(&GUID_WICPixelFormat32bppRGBA)?, false),
    };
    let stride = width * if deep { 8 } else { 4 };
    let mut out = room(stride as usize * height as usize)?;
    converter.CopyPixels(std::ptr::null(), stride, &mut out)?;
    Ok((out, deep))
}

/// A CMYK frame as RGBA in sRGB, through its printer profile (or Windows' own for print): 16 bits
/// a channel (true) when it is stored so. None when no profile can be used, and Windows' own rough
/// conversion has to do.
///
/// # Safety
/// COM must be started; `width` and `height` are the frame's, and `width * height * 8` fits in u32.
unsafe fn read_cmyk(frame: &IWICBitmapFrameDecode, deep: bool, icc: Option<&[u8]>, width: u32, height: u32) -> Result<Option<(Vec<u8>, bool)>, Error> {
    // (a CMYK picture's profile says so; another kind is no use for these pixels)
    let icc = icc.filter(|p| p.get(16..20) == Some(b"CMYK".as_slice()));
    let pixels = width as usize * height as usize;
    let bytes = if deep { 8 } else { 4 };
    let mut raw: Vec<u8> = pixels::reserve(pixels * bytes)?;
    raw.resize(pixels * bytes, 0);
    if frame.CopyPixels(std::ptr::null(), width * bytes as u32, &mut raw).is_err() {
        return Ok(None);
    }
    let mut cmyk: Vec<u16> = pixels::reserve(pixels * 4)?;
    if deep {
        cmyk.extend(raw.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])));
    } else {
        cmyk.extend(raw.iter().map(|&b| u16::from(b) * 257));
    }
    drop(raw);
    let mut rgb: Vec<u16> = pixels::reserve(pixels * 3)?;
    rgb.resize(pixels * 3, 0);
    if !crate::colour::cmyk_to_srgb(icc, &cmyk, &mut rgb) {
        return Ok(None);
    }
    drop(cmyk);
    let mut out: Vec<u8> = pixels::reserve(pixels * if deep { 8 } else { 4 })?;
    for p in rgb.chunks_exact(3) {
        if deep {
            out.extend(p.iter().chain(&[u16::MAX]).flat_map(|v| v.to_le_bytes()));
        } else {
            out.extend(p.iter().map(|&v| ((u32::from(v) * 255 + 32_767) / 65_535) as u8));
            out.push(u8::MAX);
        }
    }
    Ok(Some((out, deep)))
}

/// The frame's EXIF orientation, 1 when it says none.
///
/// # Safety
/// COM must be started.
unsafe fn orientation(frame: &IWICBitmapFrameDecode) -> u8 {
    let Ok(reader) = frame.GetMetadataQueryReader() else { return 1 };
    for name in [w!("/app1/ifd/{ushort=274}"), w!("/ifd/{ushort=274}")] {
        let mut value = PROPVARIANT::default();
        if reader.GetMetadataByName(name, &mut value).is_ok() {
            if let Some(n) = PropVariantToUInt32(&value).ok().filter(|n| (1..=8).contains(n)) {
                return n as u8;
            }
        }
    }
    1
}

/// The frame's embedded colour profile. A file that only names a colour space in its camera
/// notes has none here.
///
/// # Safety
/// COM must be started.
unsafe fn profile(factory: &IWICImagingFactory, frame: &IWICBitmapFrameDecode) -> Option<Vec<u8>> {
    let mut count = 0u32;
    frame.GetColorContexts(&mut [], &mut count).ok()?;
    let mut contexts = Vec::new();
    for _ in 0..count.min(4) {
        contexts.push(Some(factory.CreateColorContext().ok()?));
    }
    frame.GetColorContexts(&mut contexts, &mut count).ok()?;
    for context in contexts.iter().flatten() {
        if context.GetType().ok() != Some(WICColorContextProfile) {
            continue;
        }
        // (asked without room for it, Windows says how big it is, and calls that a failure)
        let mut size = 0u32;
        let _ = context.GetProfileBytes(&mut [], &mut size);
        // (a profile is small: a few kilobytes, a printer's a few megabytes)
        if size == 0 || size > 16 << 20 {
            continue;
        }
        let mut bytes = vec![0; size as usize];
        context.GetProfileBytes(&mut bytes, &mut size).ok()?;
        return Some(bytes);
    }
    tiff_profile(frame)
}

/// The profile of a TIFF that Windows doesn't count as a colour context: one written as plain
/// bytes.
///
/// # Safety
/// COM must be started.
unsafe fn tiff_profile(frame: &IWICBitmapFrameDecode) -> Option<Vec<u8>> {
    let mut value = PROPVARIANT::default();
    frame.GetMetadataQueryReader().ok()?.GetMetadataByName(w!("/ifd/{ushort=34675}"), &mut value).ok()?;
    let count = PropVariantGetElementCount(&value) as usize;
    if count == 0 || count > 16 << 20 {
        return None;
    }
    let mut bytes = vec![0; count];
    PropVariantToBuffer(&value, bytes.as_mut_ptr().cast(), count as u32).ok()?;
    Some(bytes)
}

/// Writes the RGB pixels as a JPEG file.
pub(crate) fn jpeg(width: u32, height: u32, rgb: &[u8], quality: u8, cancel: Cancel) -> Result<Vec<u8>, Error> {
    let format = Format::Jpeg;
    let fail = |e: windows::core::Error| Error::Encode { format, why: e.to_string() };
    cancel.check()?;
    // the writer takes blue first
    let mut bgr: Vec<u8> = pixels::reserve(rgb.len())?;
    for p in rgb.chunks_exact(3) {
        bgr.extend_from_slice(&[p[2], p[1], p[0]]);
    }
    if bgr.len() > u32::MAX as usize {
        return Err(Error::TooBigForFormat { format, width, height });
    }
    let stride = width as usize * 3;
    let _com = Com::start();
    // SAFETY: `bgr` holds `height` rows of `stride` bytes; every object is an owned wrapper.
    unsafe {
        let factory = factory().map_err(fail)?;
        let (stream, encoder, frame) = start(&factory, quality).map_err(fail)?;
        frame.SetSize(width, height).map_err(fail)?;
        let mut layout = GUID_WICPixelFormat24bppBGR;
        frame.SetPixelFormat(&mut layout).map_err(fail)?;
        if layout != GUID_WICPixelFormat24bppBGR {
            return Err(Error::Encode { format, why: "the writer does not take 24-bit colour".into() });
        }
        for rows in bgr.chunks(stride * BAND as usize) {
            cancel.check()?;
            frame.WritePixels((rows.len() / stride) as u32, stride as u32, rows).map_err(fail)?;
        }
        frame.Commit().map_err(fail)?;
        encoder.Commit().map_err(fail)?;
        read_back(&stream, format)
    }
}

/// A memory stream, a JPEG encoder on it and its one frame, ready for the size.
///
/// # Safety
/// COM must be started.
unsafe fn start(factory: &IWICImagingFactory, quality: u8) -> WinResult<(IStream, IWICBitmapEncoder, IWICBitmapFrameEncode)> {
    let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true)?;
    let encoder = factory.CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())?;
    encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
    let mut frame = None;
    let mut options: Option<IPropertyBag2> = None;
    encoder.CreateNewFrame(&mut frame, &mut options)?;
    let frame = frame.ok_or_else(windows::core::Error::empty)?;
    if let Some(bag) = &options {
        let mut name: Vec<u16> = "ImageQuality".encode_utf16().chain([0]).collect();
        let property = PROPBAG2 { pstrName: PWSTR(name.as_mut_ptr()), ..Default::default() };
        bag.Write(1, &property, &VARIANT::from(f32::from(quality) / 100.0))?;
    }
    frame.Initialize(options.as_ref())?;
    Ok((stream, encoder, frame))
}

/// Everything written into the stream.
///
/// # Safety
/// `stream` must be a live memory stream.
unsafe fn read_back(stream: &IStream, format: Format) -> Result<Vec<u8>, Error> {
    let fail = |e: windows::core::Error| Error::Encode { format, why: e.to_string() };
    let mut size = 0u64;
    stream.Seek(0, STREAM_SEEK_END, Some(&mut size)).map_err(fail)?;
    stream.Seek(0, STREAM_SEEK_SET, None).map_err(fail)?;
    let size = usize::try_from(size).map_err(|_| Error::OutOfMemory)?;
    let mut out: Vec<u8> = pixels::reserve(size)?;
    out.resize(size, 0);
    let mut done = 0;
    while done < size {
        let mut got = 0u32;
        let want = (size - done).min(1 << 20) as u32;
        stream.Read(out[done..].as_mut_ptr().cast(), want, Some(&mut got)).ok().map_err(fail)?;
        if got == 0 {
            return Err(Error::Encode { format, why: "the written data is cut short".into() });
        }
        done += got as usize;
    }
    Ok(out)
}
