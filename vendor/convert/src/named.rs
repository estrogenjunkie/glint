//! Files that only name the colour space their pixels are in, with no profile for it: camera
//! JPEGs marked Adobe RGB in their EXIF notes, and PNGs with gamma, chromaticity or cICP chunks.
//! For these a small profile is made here, and colour.rs converts with it like with any other.
//!
//! The file's own few bytes are looked at, not the reader's metadata, so it works with every
//! reader. Anything odd about them means "names nothing".

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// A colour space's three primaries and white, as CIE x and y.
type Primaries = [(f64, f64); 4];

const D65: (f64, f64) = (0.3127, 0.3290);
const BT709: Primaries = [(0.64, 0.33), (0.30, 0.60), (0.15, 0.06), D65];
const ADOBE: Primaries = [(0.64, 0.33), (0.21, 0.71), (0.15, 0.06), D65];

/// How a stored value becomes light.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Curve {
    Gamma(f64),
    Srgb,
    Bt709,
}

impl Curve {
    fn light(self, v: f64) -> f64 {
        match self {
            Curve::Gamma(g) => v.powf(g),
            Curve::Srgb if v <= 0.040_45 => v / 12.92,
            Curve::Srgb => ((v + 0.055) / 1.055).powf(2.4),
            Curve::Bt709 if v < 0.081 => v / 4.5,
            Curve::Bt709 => ((v + 0.099) / 1.099).powf(1.0 / 0.45),
        }
    }
}

/// The profile to convert `source`'s pixels from, given the one the reader found in the file.
/// Returns that one unchanged when the file names nothing more telling.
pub(crate) fn profile(source: &Path, embedded: Option<Vec<u8>>) -> Option<Vec<u8>> {
    let Ok(mut file) = File::open(source) else { return embedded };
    let mut start = [0; 8];
    if file.read_exact(&mut start).is_err() {
        return embedded;
    }
    if start == *b"\x89PNG\r\n\x1a\n" {
        return png(&mut file, embedded);
    }
    if start[..2] == [0xFF, 0xD8] && embedded.is_none() {
        return jpeg_says_adobe(&mut file).then(adobe_rgb);
    }
    embedded
}

pub(crate) fn adobe_rgb() -> Vec<u8> {
    make(Some(ADOBE), Curve::Gamma(563.0 / 256.0), false)
}

/// PNG's order of say: cICP, then the embedded profile (iCCP), then sRGB, then gAMA and cHRM.
fn png(file: &mut File, embedded: Option<Vec<u8>>) -> Option<Vec<u8>> {
    let Ok(chunks) = png_chunks(file) else { return embedded };
    if let Some([primaries, transfer, ..]) = chunks.cicp {
        let primaries = match primaries {
            1 => Some(BT709),
            5 => Some([(0.64, 0.33), (0.29, 0.60), (0.15, 0.06), D65]),
            6 | 7 => Some([(0.63, 0.34), (0.31, 0.595), (0.155, 0.07), D65]),
            9 => Some([(0.708, 0.292), (0.170, 0.797), (0.131, 0.046), D65]),
            11 => Some([(0.680, 0.320), (0.265, 0.690), (0.150, 0.060), (0.314, 0.351)]),
            12 => Some([(0.680, 0.320), (0.265, 0.690), (0.150, 0.060), D65]),
            _ => None,
        };
        let curve = match transfer {
            1 | 6 | 14 | 15 => Some(Curve::Bt709),
            4 => Some(Curve::Gamma(2.2)),
            5 => Some(Curve::Gamma(2.8)),
            8 => Some(Curve::Gamma(1.0)),
            13 => Some(Curve::Srgb),
            // (PQ and HLG, the HDR ones, are no curve a profile like this can hold)
            _ => None,
        };
        if let (Some(primaries), Some(curve)) = (primaries, curve) {
            if primaries == BT709 && curve == Curve::Srgb {
                return None;
            }
            return Some(make(Some(primaries), curve, chunks.grey));
        }
    }
    if embedded.is_some() || chunks.srgb {
        return embedded;
    }
    let primaries = chunks.chrm.filter(|c| c.iter().all(|&(x, y)| x > 0.0 && y > 0.01 && x + y <= 1.01));
    let gamma = chunks.gamma.filter(|g| (0.1..=10.0).contains(g));
    // What most programs write for plain sRGB pictures (gAMA 1/2.2, and sRGB's primaries): those
    // are shown as they are, as web browsers do.
    let plain_primaries = primaries.is_none_or(|c| c.iter().zip(BT709).all(|(a, b)| (a.0 - b.0).abs() < 0.002 && (a.1 - b.1).abs() < 0.002));
    let plain_gamma = gamma.is_none_or(|g| (2.1..=2.3).contains(&g));
    if plain_primaries && plain_gamma {
        return None;
    }
    let curve = if plain_gamma { Curve::Srgb } else { gamma.map_or(Curve::Srgb, Curve::Gamma) };
    Some(make(Some(primaries.unwrap_or(BT709)), curve, chunks.grey))
}

#[derive(Default)]
struct PngChunks {
    grey: bool,
    srgb: bool,
    /// The power that turns a stored value into light (1 over what gAMA holds).
    gamma: Option<f64>,
    /// Red, green, blue, white.
    chrm: Option<Primaries>,
    cicp: Option<[u8; 4]>,
}

/// The colour chunks before the picture data. `file` stands after the signature.
fn png_chunks(file: &mut File) -> io::Result<PngChunks> {
    let mut out = PngChunks::default();
    for _ in 0..1000 {
        let mut head = [0; 8];
        file.read_exact(&mut head)?;
        let length = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
        let kind = &head[4..];
        if kind == b"IDAT" || kind == b"IEND" {
            break;
        }
        let mut data = [0; 32];
        let wanted = matches!(kind, b"IHDR" | b"sRGB" | b"gAMA" | b"cHRM" | b"cICP") && length <= 32;
        if wanted {
            file.read_exact(&mut data[..length as usize])?;
            let number = |i: usize| f64::from(u32::from_be_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]])) / 100_000.0;
            match kind {
                b"IHDR" => out.grey = matches!(data[9], 0 | 4),
                b"sRGB" => out.srgb = true,
                b"gAMA" if length == 4 => out.gamma = Some(1.0 / number(0)).filter(|g| g.is_finite()),
                // white comes first in the file
                b"cHRM" if length == 32 => out.chrm = Some([(number(8), number(12)), (number(16), number(20)), (number(24), number(28)), (number(0), number(4))]),
                b"cICP" if length == 4 => out.cicp = Some([data[0], data[1], data[2], data[3]]),
                _ => {}
            }
            file.seek(SeekFrom::Current(4))?;
        } else {
            file.seek(SeekFrom::Current(i64::from(length) + 4))?;
        }
    }
    Ok(out)
}

/// Whether a JPEG's EXIF notes say Adobe RGB.
fn jpeg_says_adobe(file: &mut File) -> bool {
    let mut notes = || -> io::Result<Option<Vec<u8>>> {
        file.seek(SeekFrom::Start(2))?;
        for _ in 0..200 {
            let mut head = [0; 4];
            file.read_exact(&mut head)?;
            // the picture data starts: no more notes
            if head[0] != 0xFF || head[1] == 0xDA {
                break;
            }
            let length = u64::from(u16::from_be_bytes([head[2], head[3]])).saturating_sub(2);
            if head[1] == 0xE1 {
                let mut data = Vec::new();
                file.by_ref().take(length).read_to_end(&mut data)?;
                if let Some(tiff) = data.strip_prefix(b"Exif\0\0") {
                    return Ok(Some(tiff.to_vec()));
                }
            } else {
                file.seek(SeekFrom::Current(length as i64))?;
            }
        }
        Ok(None)
    };
    let Ok(Some(tiff)) = notes() else { return false };
    exif_says_adobe(&tiff)
}

/// ColorSpace 2, or "uncalibrated" with the interoperability mark R03 (how cameras write Adobe RGB).
fn exif_says_adobe(tiff: &[u8]) -> bool {
    let big = match tiff.get(..2) {
        Some(b"MM") => true,
        Some(b"II") => false,
        _ => return false,
    };
    let short = |at: usize| tiff.get(at..at.checked_add(2)?).map(|b| if big { u16::from_be_bytes([b[0], b[1]]) } else { u16::from_le_bytes([b[0], b[1]]) });
    let long = |at: usize| tiff.get(at..at.checked_add(4)?).map(|b| if big { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) } else { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) });
    // where a tag's value field is, in the list of tags at `list`
    let find = |list: usize, tag: u16| -> Option<usize> {
        let count = short(list)?.min(500);
        (0..usize::from(count)).map(|i| list + 2 + i * 12).find(|&at| short(at) == Some(tag)).map(|at| at + 8)
    };
    let inner = || -> Option<bool> {
        let first = long(4)? as usize;
        let exif = long(find(first, 0x8769)?)? as usize;
        let space = find(exif, 0xA001).and_then(short)?;
        if space != 0xFFFF {
            return Some(space == 2);
        }
        let interop = long(find(exif, 0xA005)?)? as usize;
        let mark = find(interop, 1)?;
        Some(tiff.get(mark..mark + 3) == Some(b"R03"))
    };
    inner().unwrap_or(false)
}

/// A colour profile (ICC version 2) of these primaries and this curve; a grey one has the curve
/// only.
fn make(primaries: Option<Primaries>, curve: Curve, grey: bool) -> Vec<u8> {
    let mut trc = b"curv\0\0\0\0".to_vec();
    trc.extend(1024u32.to_be_bytes());
    for i in 0..1024 {
        let v = curve.light(f64::from(i) / 1023.0).clamp(0.0, 1.0);
        trc.extend(((v * 65_535.0).round() as u16).to_be_bytes());
    }
    assemble(primaries, trc, grey, 0x0240_0000)
}

/// A grey profile as an RGB one with the same curve: Windows' colour engine takes no grey ones.
pub(crate) fn grey_as_rgb(icc: &[u8]) -> Option<Vec<u8>> {
    let long = |at: usize| icc.get(at..at.checked_add(4)?).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    if icc.get(20..24)? != b"XYZ " {
        return None;
    }
    let tag = (0..long(128)?.min(100) as usize).map(|i| 132 + 12 * i).find(|&at| icc.get(at..at + 4) == Some(b"kTRC".as_slice()))?;
    let (from, size) = (long(tag + 4)? as usize, long(tag + 8)? as usize);
    Some(assemble(None, icc.get(from..from.checked_add(size)?)?.to_vec(), false, long(8)?))
}

/// The profile of these primaries and this ready-made curve.
fn assemble(primaries: Option<Primaries>, trc: Vec<u8>, grey: bool, version: u32) -> Vec<u8> {
    const D50: [f64; 3] = [0.9642, 1.0, 0.8249];
    let fixed = |v: f64| ((v * 65_536.0).round() as i32).to_be_bytes();
    let xyz = |v: [f64; 3]| {
        let mut out = b"XYZ \0\0\0\0".to_vec();
        v.iter().for_each(|&v| out.extend(fixed(v)));
        out
    };
    let mut desc = b"desc\0\0\0\0".to_vec();
    desc.extend(6u32.to_be_bytes());
    desc.extend(b"named\0");
    // (the empty Unicode and Macintosh names the type asks for)
    desc.extend([0; 4 + 4 + 2 + 1 + 67]);
    let mut tags: Vec<(&[u8; 4], Vec<u8>)> = vec![(b"desc", desc), (b"cprt", b"text\0\0\0\0none\0".to_vec()), (b"wtpt", xyz(D50))];
    let primaries = primaries.unwrap_or(BT709);
    if grey {
        tags.push((b"kTRC", trc));
    } else {
        let m = to_d50(primaries);
        for (i, name) in [b"rXYZ", b"gXYZ", b"bXYZ"].into_iter().enumerate() {
            tags.push((name, xyz([m[0][i], m[1][i], m[2][i]])));
        }
        for name in [b"rTRC", b"gTRC", b"bTRC"] {
            tags.push((name, trc.clone()));
        }
    }
    let mut table = (tags.len() as u32).to_be_bytes().to_vec();
    let mut data = Vec::new();
    let start = 128 + 4 + 12 * tags.len();
    for (name, tag) in &tags {
        table.extend(*name);
        table.extend(((start + data.len()) as u32).to_be_bytes());
        table.extend((tag.len() as u32).to_be_bytes());
        data.extend(tag);
        data.resize(data.len().div_ceil(4) * 4, 0);
    }
    let mut out = vec![0; 128];
    let size = (start + data.len()) as u32;
    out[..4].copy_from_slice(&size.to_be_bytes());
    out[8..12].copy_from_slice(&version.to_be_bytes());
    out[12..16].copy_from_slice(b"mntr");
    out[16..20].copy_from_slice(if grey { b"GRAY" } else { b"RGB " });
    out[20..24].copy_from_slice(b"XYZ ");
    out[24..26].copy_from_slice(&2000u16.to_be_bytes());
    out[27] = 1;
    out[29] = 1;
    out[36..40].copy_from_slice(b"acsp");
    for (i, v) in D50.into_iter().enumerate() {
        out[68 + i * 4..72 + i * 4].copy_from_slice(&fixed(v));
    }
    out.extend(table);
    out.extend(data);
    out
}

type Matrix = [[f64; 3]; 3];

fn times(a: Matrix, b: Matrix) -> Matrix {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..3).map(|k| a[r][k] * b[k][c]).sum()))
}

fn apply(m: Matrix, v: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|r| (0..3).map(|k| m[r][k] * v[k]).sum())
}

fn inverse(m: Matrix) -> Matrix {
    let c = |r: usize, k: usize| {
        let (a, b) = ((r + 1) % 3, (r + 2) % 3);
        let (x, y) = ((k + 1) % 3, (k + 2) % 3);
        m[a][x] * m[b][y] - m[a][y] * m[b][x]
    };
    let det: f64 = (0..3).map(|k| m[0][k] * c(0, k)).sum();
    std::array::from_fn(|r| std::array::from_fn(|k| c(k, r) / det))
}

/// The matrix from these primaries' RGB to XYZ, adapted (Bradford) to the profile's white, D50.
fn to_d50(p: Primaries) -> Matrix {
    let xyz = |(x, y): (f64, f64)| [x / y, 1.0, (1.0 - x - y) / y];
    let [r, g, b, white] = p.map(xyz);
    let columns: Matrix = std::array::from_fn(|i| [r[i], g[i], b[i]]);
    let scale = apply(inverse(columns), white);
    let native: Matrix = std::array::from_fn(|i| std::array::from_fn(|k| columns[i][k] * scale[k]));
    let cone: Matrix = [[0.8951, 0.2664, -0.1614], [-0.7502, 1.7135, 0.0367], [0.0389, -0.0685, 1.0296]];
    let (from, to) = (apply(cone, white), apply(cone, [0.9642, 1.0, 0.8249]));
    let gain: Matrix = std::array::from_fn(|r| std::array::from_fn(|c| if r == c { to[r] / from[r] } else { 0.0 }));
    times(times(inverse(cone), times(gain, cone)), native)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// EXIF notes: ColorSpace `space` and, when given, an interoperability mark.
    fn exif(space: u16, mark: Option<&[u8; 3]>) -> Vec<u8> {
        let mut t = b"II*\0\x08\0\0\0".to_vec();
        let tag = |t: &mut Vec<u8>, id: u16, kind: u16, value: [u8; 4]| {
            t.extend(id.to_le_bytes());
            t.extend(kind.to_le_bytes());
            t.extend(1u32.to_le_bytes());
            t.extend(value);
        };
        t.extend(1u16.to_le_bytes());
        tag(&mut t, 0x8769, 4, 26u32.to_le_bytes());
        t.extend(0u32.to_le_bytes());
        // at 26: the camera's list, two tags, ending at 56
        t.extend(2u16.to_le_bytes());
        tag(&mut t, 0xA001, 3, [space as u8, (space >> 8) as u8, 0, 0]);
        tag(&mut t, if mark.is_some() { 0xA005 } else { 0 }, 4, 56u32.to_le_bytes());
        t.extend(0u32.to_le_bytes());
        t.extend(1u16.to_le_bytes());
        let m = mark.copied().unwrap_or(*b"R98");
        tag(&mut t, 1, 2, [m[0], m[1], m[2], 0]);
        t
    }

    #[test]
    fn exif_notes_name_adobe_rgb_two_ways() {
        assert!(exif_says_adobe(&exif(2, None)));
        assert!(exif_says_adobe(&exif(0xFFFF, Some(b"R03"))));
        assert!(!exif_says_adobe(&exif(0xFFFF, Some(b"R98"))));
        assert!(!exif_says_adobe(&exif(0xFFFF, None)));
        assert!(!exif_says_adobe(&exif(1, Some(b"R03"))));
        // cut anywhere: no panic
        let whole = exif(0xFFFF, Some(b"R03"));
        for n in 0..whole.len() {
            exif_says_adobe(&whole[..n]);
        }
    }

    #[test]
    fn the_made_profiles_hold_the_published_numbers() {
        // Adobe RGB's columns in D50, as Adobe's own profile has them
        let m = to_d50(ADOBE);
        let near = |a: f64, b: f64| assert!((a - b).abs() < 0.001, "{a} {b}");
        near(m[0][0], 0.6097);
        near(m[1][0], 0.3111);
        near(m[1][1], 0.6257);
        near(m[2][2], 0.7446);
        let profile = make(Some(ADOBE), Curve::Gamma(2.2), false);
        assert_eq!(u32::from_be_bytes(profile[..4].try_into().unwrap()) as usize, profile.len());
        assert_eq!((&profile[16..20], &profile[36..40]), (&b"RGB "[..], &b"acsp"[..]));
        assert_eq!(&make(None, Curve::Srgb, true)[16..20], b"GRAY");
    }
}
