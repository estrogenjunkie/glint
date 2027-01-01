//! The camera's notes (EXIF: date, camera, place) and XMP, read from a source and put into the new
//! file.
//!
//! The source's own bytes are read, whatever the reader of the pixels is. They are anyone's bytes:
//! every offset and length is checked, every list and value is limited, and anything odd is left
//! out. A picture never fails over its notes.
//!
//! The EXIF block is not copied but written anew, tag by tag, so that it says what is true of the
//! new pixels: upright, sRGB, their own size. The small picture of the old one (the thumbnail) is
//! left out, and so is the maker's private block, which points into the old file.

use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::Path;

/// The most one value may take, and all of them together.
const MOST_A_VALUE: u64 = 60_000;
const MOST_IN_ALL: u64 = 200_000;
/// The largest EXIF block written: what still fits a JPEG's one segment for it.
const MOST_BLOCK: usize = 65_500;
/// The largest XMP carried, for the same reason.
const MOST_XMP: usize = 65_000;
/// The largest EXIF block taken out of another file.
const MOST_READ: u64 = 4 << 20;

const EXIF_LIST: u16 = 0x8769;
const GPS_LIST: u16 = 0x8825;
const ORIENTATION: u16 = 0x0112;
const XMP_TAG: u16 = 0x02BC;
const MAKER: u16 = 0x010F;
const MODEL: u16 = 0x0110;
const DATE_TAKEN: u16 = 0x9003;
const COLOUR_SPACE: u16 = 0xA001;
const PIXEL_WIDTH: u16 = 0xA002;
const PIXEL_HEIGHT: u16 = 0xA003;

/// Tags of the first list that describe the photograph. The rest of that list describes how the
/// old file stored its pixels, which in a TIFF is most of it.
const FIRST_LIST: [u16; 18] = [
    0x010E, // description
    0x010F, // camera maker
    0x0110, // camera model
    ORIENTATION,
    0x011A, // resolution across
    0x011B, // resolution down
    0x0128, // resolution unit
    0x0131, // software
    0x0132, // date
    0x013B, // artist
    0x013C, // computer
    0x8298, // copyright
    0x4746, // rating
    0x9C9B, // Windows: title
    0x9C9C, // Windows: comment
    0x9C9D, // Windows: author
    0x9C9E, // Windows: keywords
    0x9C9F, // Windows: subject
];

/// Tags of the camera's list that are left out.
const NOT_CARRIED: [u16; 10] = [
    0x927C, // the maker's private block
    0xA005, // the list that names the old colour space
    0x9101, // how the old JPEG ordered its channels
    0x9102, // how hard the old JPEG was packed
    0x9214, // a place in the old pixels (turned since)
    0xA214, // another
    0xA500, // the old gamma
    0xEA1C, // padding
    PIXEL_WIDTH,
    PIXEL_HEIGHT,
];

/// One tag's value, its numbers little end first.
#[derive(Clone, Debug, PartialEq)]
struct Entry {
    tag: u16,
    kind: u16,
    count: u32,
    data: Vec<u8>,
}

#[derive(Debug, Default)]
pub(crate) struct Notes {
    first: Vec<Entry>,
    camera: Vec<Entry>,
    place: Vec<Entry>,
    xmp: Option<Vec<u8>>,
}

/// The bytes one value of this TIFF type takes, and the width of the numbers in it.
fn sizes(kind: u16) -> Option<(u64, usize)> {
    Some(match kind {
        1 | 2 | 6 | 7 => (1, 1),
        3 | 8 => (2, 2),
        4 | 9 | 11 | 13 => (4, 4),
        5 | 10 => (8, 4),
        12 => (8, 8),
        _ => return None,
    })
}

trait Source: Read + Seek {}
impl<T: Read + Seek> Source for T {}

/// `length` bytes at `offset`, if they are there.
fn at(source: &mut dyn Source, offset: u64, length: u64) -> Option<Vec<u8>> {
    if length > MOST_READ {
        return None;
    }
    source.seek(SeekFrom::Start(offset)).ok()?;
    let mut out = Vec::new();
    source.take(length).read_to_end(&mut out).ok()?;
    (out.len() as u64 == length).then_some(out)
}

fn be16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

/// A TIFF structure (a whole .tif, or an EXIF block), `big` end first or not.
struct Tiff<'a> {
    source: &'a mut dyn Source,
    big: bool,
    /// How much has been taken from it.
    taken: u64,
}

impl Tiff<'_> {
    fn short(&self, b: [u8; 2]) -> u16 {
        if self.big { u16::from_be_bytes(b) } else { u16::from_le_bytes(b) }
    }

    fn long(&self, b: [u8; 4]) -> u32 {
        if self.big { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) }
    }

    /// The entries of the list at `offset` whose tags `wanted` takes.
    fn list(&mut self, offset: u64, wanted: impl Fn(u16) -> bool) -> Vec<Entry> {
        let mut out: Vec<Entry> = Vec::new();
        let Some(count) = at(self.source, offset, 2) else { return out };
        let count = u64::from(self.short([count[0], count[1]])).min(1000);
        for i in 0..count {
            let Some(e) = at(self.source, offset + 2 + i * 12, 12) else { break };
            let tag = self.short([e[0], e[1]]);
            if !wanted(tag) || out.iter().any(|o| o.tag == tag) {
                continue;
            }
            let kind = self.short([e[2], e[3]]);
            let count = self.long([e[4], e[5], e[6], e[7]]);
            let Some((each, width)) = sizes(kind) else { continue };
            let length = u64::from(count).saturating_mul(each);
            if length > MOST_A_VALUE || self.taken + length > MOST_IN_ALL {
                continue;
            }
            let mut data = if length <= 4 {
                e[8..8 + length as usize].to_vec()
            } else {
                let there = self.long([e[8], e[9], e[10], e[11]]);
                let Some(data) = at(self.source, there.into(), length) else { continue };
                data
            };
            self.taken += length;
            if self.big {
                data.chunks_exact_mut(width).for_each(<[u8]>::reverse);
                // a comment in UTF-16 is in the block's own byte order
                if tag == 0x9286 && data.starts_with(b"UNICODE\0") {
                    data[8..].chunks_exact_mut(2).for_each(<[u8]>::reverse);
                }
            }
            out.push(Entry { tag, kind, count, data });
        }
        out
    }
}

/// The number in a pointer entry.
fn pointer(list: &[Entry], tag: u16) -> Option<u64> {
    let e = list.iter().find(|e| e.tag == tag)?;
    match (e.kind, e.data.len()) {
        (4 | 13, 4) => Some(u32::from_le_bytes([e.data[0], e.data[1], e.data[2], e.data[3]]).into()),
        _ => None,
    }
}

impl Notes {
    /// Reads the three lists (and a .tif's XMP) of a TIFF structure into `self`.
    fn tiff(&mut self, source: &mut dyn Source) {
        let Some(head) = at(source, 0, 8) else { return };
        let big = match &head[..2] {
            b"MM" => true,
            b"II" => false,
            _ => return,
        };
        let mut tiff = Tiff { source, big, taken: 0 };
        if tiff.short([head[2], head[3]]) != 42 {
            return;
        }
        let start = u64::from(tiff.long([head[4], head[5], head[6], head[7]]));
        let mut first = tiff.list(start, |tag| FIRST_LIST.contains(&tag) || matches!(tag, EXIF_LIST | GPS_LIST | XMP_TAG));
        if let Some(there) = pointer(&first, EXIF_LIST) {
            self.camera = tiff.list(there, |tag| !NOT_CARRIED.contains(&tag));
        }
        if let Some(there) = pointer(&first, GPS_LIST) {
            self.place = tiff.list(there, |_| true);
        }
        if self.xmp.is_none() {
            self.xmp = first.iter().find(|e| e.tag == XMP_TAG).map(|e| e.data.clone());
        }
        first.retain(|e| !matches!(e.tag, EXIF_LIST | GPS_LIST | XMP_TAG));
        self.first = first;
    }

    fn block_of(&mut self, tiff: &[u8]) {
        self.tiff(&mut Cursor::new(tiff));
    }

    fn jpeg(&mut self, file: &mut dyn Source) -> Option<()> {
        let mut here = 2;
        for _ in 0..1000 {
            let head = at(file, here, 4)?;
            // the picture data starts: no more notes
            if head[0] != 0xFF || head[1] == 0xDA {
                break;
            }
            if head[1] == 0xFF {
                here += 1;
                continue;
            }
            let length = u64::from(u16::from_be_bytes([head[2], head[3]]));
            if head[1] == 0xE1 {
                let data = at(file, here + 4, length.checked_sub(2)?)?;
                if let Some(tiff) = data.strip_prefix(b"Exif\0\0") {
                    if self.first.is_empty() && self.camera.is_empty() {
                        self.block_of(tiff);
                    }
                } else if let Some(xmp) = data.strip_prefix(b"http://ns.adobe.com/xap/1.0/\0") {
                    self.xmp = Some(xmp.to_vec());
                }
            }
            here += 2 + length.max(2);
        }
        Some(())
    }

    fn png(&mut self, file: &mut dyn Source) -> Option<()> {
        let mut here = 8;
        for _ in 0..200_000 {
            let head = at(file, here, 8)?;
            let length = u64::from(be32(&head, 0)?);
            match &head[4..] {
                b"IEND" => break,
                b"eXIf" => {
                    if let Some(data) = at(file, here + 8, length) {
                        self.block_of(&data);
                    }
                }
                b"iTXt" if length <= MOST_READ => {
                    let data = at(file, here + 8, length)?;
                    // name, not packed, no language
                    if let Some(rest) = data.strip_prefix(b"XML:com.adobe.xmp\0\0\0") {
                        let text = rest.splitn(3, |&b| b == 0).nth(2)?;
                        self.xmp = Some(text.to_vec());
                    }
                }
                _ => {}
            }
            here += 12 + length;
        }
        Some(())
    }

    fn webp(&mut self, file: &mut dyn Source) -> Option<()> {
        let mut here = 12;
        for _ in 0..10_000 {
            let head = at(file, here, 8)?;
            let length = u64::from(u32::from_le_bytes([head[4], head[5], head[6], head[7]]));
            match &head[..4] {
                b"EXIF" => {
                    if let Some(data) = at(file, here + 8, length) {
                        self.block_of(data.strip_prefix(b"Exif\0\0").unwrap_or(&data));
                    }
                }
                b"XMP " => self.xmp = at(file, here + 8, length),
                _ => {}
            }
            here += 8 + length + (length & 1);
        }
        Some(())
    }

    /// The boxes of a HEIC, AVIF or JPEG XL file: where each one's content is, and how long.
    fn boxes(file: &mut dyn Source) -> Vec<([u8; 4], u64, u64)> {
        let mut out = Vec::new();
        let Ok(end) = file.seek(SeekFrom::End(0)) else { return out };
        let mut here: u64 = 0;
        for _ in 0..1000 {
            let Some(head) = at(file, here, 8) else { break };
            let mut size = u64::from(u32::from_be_bytes([head[0], head[1], head[2], head[3]]));
            let kind = [head[4], head[5], head[6], head[7]];
            let mut skip = 8;
            if size == 1 {
                let Some(long) = at(file, here + 8, 8) else { break };
                size = long.iter().fold(0, |n, &b| n << 8 | u64::from(b));
                skip = 16;
            } else if size == 0 {
                size = end - here;
            }
            if size < skip || size > end - here {
                break;
            }
            out.push((kind, here + skip, size - skip));
            here += size;
        }
        out
    }

    fn jxl(&mut self, file: &mut dyn Source) {
        for (kind, start, length) in Self::boxes(file) {
            match &kind {
                b"Exif" => {
                    if let Some(data) = at(file, start, length) {
                        if let Some(tiff) = exif_item(&data) {
                            self.block_of(tiff);
                        }
                    }
                }
                b"xml " => self.xmp = at(file, start, length),
                _ => {}
            }
        }
    }

    /// HEIC and AVIF: the notes are items of the "meta" box.
    fn heif(&mut self, file: &mut dyn Source) -> Option<()> {
        let (_, start, length) = Self::boxes(file).into_iter().find(|b| &b.0 == b"meta")?;
        let meta = at(file, start, length)?;
        // after its version and flags
        let mut inside = Cursor::new(meta.get(4..)?);
        let children = Self::boxes(&mut inside);
        let child = |name: &[u8; 4]| {
            let (_, start, length) = children.iter().find(|b| &b.0 == name)?;
            let start = 4 + *start as usize;
            meta.get(start..start.checked_add(*length as usize)?)
        };
        let items = items(child(b"iinf")?)?;
        let places = places(child(b"iloc")?)?;
        for (id, is_xmp) in items {
            let Some(place) = places.iter().find(|p| p.id == id) else { continue };
            let mut data = Vec::new();
            for &(offset, length) in &place.parts {
                if length.saturating_add(data.len() as u64) > MOST_READ {
                    return None;
                }
                let offset = place.base.checked_add(offset)?;
                match place.method {
                    // in the file
                    0 => data.extend(at(file, offset, length)?),
                    // in the meta box's own data
                    1 => {
                        let from = usize::try_from(offset).ok()?;
                        data.extend(child(b"idat")?.get(from..from.checked_add(length as usize)?)?);
                    }
                    _ => return None,
                }
            }
            if is_xmp {
                self.xmp = Some(data);
            } else if let Some(tiff) = exif_item(&data) {
                self.block_of(tiff);
            }
        }
        Some(())
    }

    /// Makes the notes true of the new pixels, `width` by `height`, upright and in sRGB.
    fn adjust(&mut self, width: u32, height: u32) {
        let short = |tag, v: u16| Entry { tag, kind: 3, count: 1, data: v.to_le_bytes().to_vec() };
        let long = |tag, v: u32| Entry { tag, kind: 4, count: 1, data: v.to_le_bytes().to_vec() };
        if let Some(turn) = self.first.iter_mut().find(|e| e.tag == ORIENTATION) {
            *turn = short(ORIENTATION, 1);
        }
        if !self.camera.is_empty() {
            self.camera.retain(|e| !matches!(e.tag, COLOUR_SPACE | PIXEL_WIDTH | PIXEL_HEIGHT));
            self.camera.extend([short(COLOUR_SPACE, 1), long(PIXEL_WIDTH, width), long(PIXEL_HEIGHT, height)]);
        }
        // (a block that only ever said which way up is nothing to carry)
        if self.camera.is_empty() && self.place.is_empty() && self.first.iter().all(|e| matches!(e.tag, ORIENTATION | 0x011A | 0x011B | 0x0128)) {
            self.first.clear();
        }
        self.xmp = self.xmp.take().and_then(|xmp| adjusted_xmp(xmp, width, height));
    }

    /// The EXIF block (a TIFF structure, without the "Exif" mark), if there is anything to say.
    pub(crate) fn exif(&self) -> Option<Vec<u8>> {
        let mut notes = (self.first.clone(), self.camera.clone(), self.place.clone());
        if notes.0.is_empty() && notes.1.is_empty() && notes.2.is_empty() {
            return None;
        }
        loop {
            let mut out = b"II*\0\x08\0\0\0".to_vec();
            append_lists(&mut out, &notes.0, &notes.1, &notes.2);
            if out.len() <= MOST_BLOCK {
                return Some(out);
            }
            // too long: the longest value goes (a comment, as a rule)
            let longest = [&notes.0, &notes.1, &notes.2].iter().flat_map(|list| list.iter()).map(|e| e.data.len()).max()?;
            for list in [&mut notes.0, &mut notes.1, &mut notes.2] {
                list.retain(|e| e.data.len() < longest);
            }
        }
    }

    pub(crate) fn xmp(&self) -> Option<&[u8]> {
        self.xmp.as_deref()
    }

    /// The XMP with the date, the maker and the model in it as well, where it doesn't say them
    /// itself: Windows reads a PNG's XMP, but not its EXIF.
    fn xmp_with_camera(&self) -> Option<Vec<u8>> {
        let old = self.xmp().and_then(|x| std::str::from_utf8(x).ok());
        let text = |list: &[Entry], tag| {
            let e = list.iter().find(|e| e.tag == tag && e.kind == 2)?;
            let text = String::from_utf8_lossy(e.data.split(|&b| b == 0).next()?).into_owned();
            let text: String = text.chars().filter(|c| !c.is_control() && !matches!(c, '\u{FFFE}' | '\u{FFFF}')).collect();
            let text = text.trim();
            (!text.is_empty()).then(|| text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;"))
        };
        let values = [
            ("exif:DateTimeOriginal", text(&self.camera, DATE_TAKEN).and_then(|date| xmp_date(&date))),
            ("tiff:Make", text(&self.first, MAKER)),
            ("tiff:Model", text(&self.first, MODEL)),
        ];
        let said: String = values
            .into_iter()
            .filter(|(name, _)| old.is_none_or(|old| !old.contains(name)))
            .filter_map(|(name, value)| value.map(|value| format!("<{name}>{value}</{name}>")))
            .collect();
        let as_it_was = || self.xmp().map(<[u8]>::to_vec);
        if said.is_empty() {
            return as_it_was();
        }
        let part = |about: &str| {
            format!(
                "<rdf:Description rdf:about={about} xmlns:tiff=\"http://ns.adobe.com/tiff/1.0/\" \
                 xmlns:exif=\"http://ns.adobe.com/exif/1.0/\">{said}</rdf:Description>"
            )
        };
        let Some(old) = old else {
            let part = part("\"\"");
            let new = format!(
                "<?xpacket begin=\"\u{FEFF}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?><x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\
                 <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">{part}</rdf:RDF></x:xmpmeta><?xpacket end=\"w\"?>"
            );
            return Some(new.into_bytes());
        };
        // first in the list of descriptions, about the same thing as the others
        let Some(place) = after_tag(old, "<rdf:RDF") else { return as_it_was() };
        let about = old.split_once("rdf:about=").and_then(|(_, rest)| {
            let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            rest.get(..rest[1..].find(quote)? + 2)
        });
        let new = [&old[..place], &part(about.unwrap_or("\"\"")), &old[place..]].concat();
        if new.len() <= MOST_XMP { Some(new.into_bytes()) } else { as_it_was() }
    }

    /// The JPEG file with the notes in it.
    pub(crate) fn into_jpeg(&self, file: Vec<u8>) -> Vec<u8> {
        // after the start mark and the JFIF segment, if there is one
        let mut after = 2;
        if file.get(2..4) == Some(&[0xFF, 0xE0]) {
            after = be16(&file, 4).map_or(2, |length| 4 + usize::from(length));
        }
        if file.get(..2) != Some(&[0xFF, 0xD8]) || after > file.len() {
            return file;
        }
        let mut notes = Vec::new();
        let mut segment = |mark: &[u8], data: &[u8]| {
            let Ok(length) = u16::try_from(2 + mark.len() + data.len()) else { return };
            notes.extend([0xFF, 0xE1]);
            notes.extend(length.to_be_bytes());
            notes.extend_from_slice(mark);
            notes.extend_from_slice(data);
        };
        if let Some(exif) = self.exif() {
            segment(b"Exif\0\0", &exif);
        }
        if let Some(xmp) = self.xmp() {
            segment(b"http://ns.adobe.com/xap/1.0/\0", xmp);
        }
        let mut out = file;
        out.splice(after..after, notes);
        out
    }

    /// The PNG file with the notes in it.
    pub(crate) fn into_png(&self, file: Vec<u8>) -> Vec<u8> {
        // after the signature and the header chunk
        const AFTER: usize = 8 + 25;
        if file.len() < AFTER {
            return file;
        }
        let mut notes = Vec::new();
        let mut chunk = |kind: &[u8; 4], data: &[u8]| {
            notes.extend((data.len() as u32).to_be_bytes());
            let from = notes.len();
            notes.extend_from_slice(kind);
            notes.extend_from_slice(data);
            let sum = crc32fast::hash(&notes[from..]);
            notes.extend(sum.to_be_bytes());
        };
        if let Some(exif) = self.exif() {
            chunk(b"eXIf", &exif);
        }
        if let Some(xmp) = self.xmp_with_camera() {
            chunk(b"iTXt", &[b"XML:com.adobe.xmp\0\0\0\0\0".as_slice(), &xmp].concat());
        }
        let mut out = file;
        out.splice(AFTER..AFTER, notes);
        out
    }

    /// The JPEG XL codestream in a container with the notes (a bare codestream has no room for
    /// them).
    pub(crate) fn into_jxl(&self, file: Vec<u8>) -> Vec<u8> {
        let (exif, xmp) = (self.exif(), self.xmp());
        if (exif.is_none() && xmp.is_none()) || !file.starts_with(&[0xFF, 0x0A]) {
            return file;
        }
        let mut out = b"\0\0\0\x0cJXL \r\n\x87\n\0\0\0\x14ftypjxl \0\0\0\0jxl ".to_vec();
        let mut part = |kind: &[u8; 4], data: &[&[u8]]| {
            let length: usize = data.iter().map(|d| d.len()).sum();
            out.extend((8 + length as u32).to_be_bytes());
            out.extend_from_slice(kind);
            data.iter().for_each(|d| out.extend_from_slice(d));
        };
        if let Some(exif) = &exif {
            // (how far after these four bytes the block starts: at once)
            part(b"Exif", &[&[0; 4], exif]);
        }
        if let Some(xmp) = xmp {
            part(b"xml ", &[xmp]);
        }
        part(b"jxlc", &[&file]);
        out
    }

    /// The TIFF file, as the writer here makes it (little end first, one picture), with the notes
    /// in its list: a new list is put at the end, with the old one's entries.
    pub(crate) fn into_tiff(&self, mut file: Vec<u8>) -> Vec<u8> {
        if self.first.is_empty() && self.camera.is_empty() && self.place.is_empty() && self.xmp.is_none() {
            return file;
        }
        let old = || -> Option<Vec<[u8; 12]>> {
            if !file.starts_with(b"II*\0") {
                return None;
            }
            let start = u32::from_le_bytes(file.get(4..8)?.try_into().ok()?) as usize;
            let count = usize::from(u16::from_le_bytes(file.get(start..start.checked_add(2)?)?.try_into().ok()?));
            let entries = file.get(start + 2..start + 2 + count * 12)?;
            Some(entries.chunks_exact(12).filter_map(|e| e.try_into().ok()).collect())
        };
        // (TIFF's offsets are 32 bits)
        let Some(old) = old().filter(|_| file.len() < u32::MAX as usize - (1 << 20)) else { return file };
        let tag_of = |e: &[u8; 12]| u16::from_le_bytes([e[0], e[1]]);
        let mut first: Vec<Entry> = self.first.iter().filter(|n| old.iter().all(|o| tag_of(o) != n.tag)).cloned().collect();
        if let Some(xmp) = self.xmp() {
            first.push(Entry { tag: XMP_TAG, kind: 1, count: xmp.len() as u32, data: xmp.to_vec() });
        }
        if file.len() % 2 == 1 {
            file.push(0);
        }
        let start = append_lists_with(&mut file, &old, &first, &self.camera, &self.place);
        file[4..8].copy_from_slice(&start.to_le_bytes());
        file
    }
}

/// The TIFF block in an "Exif" item or box: after how far on it starts.
fn exif_item(data: &[u8]) -> Option<&[u8]> {
    let from = (be32(data, 0)? as usize).checked_add(4)?;
    data.get(from..)
}

/// The wanted items of an "iinf" box: their number, and whether it is the XMP one.
fn items(iinf: &[u8]) -> Option<Vec<(u32, bool)>> {
    let first = if *iinf.first()? == 0 { 6 } else { 8 };
    let mut out = Vec::new();
    let mut entries = Cursor::new(iinf.get(first..)?);
    for (kind, start, length) in Notes::boxes(&mut entries) {
        let entry = iinf.get(first + start as usize..)?.get(..length as usize)?;
        let version = *entry.first()?;
        if &kind != b"infe" || !(2..=3).contains(&version) {
            continue;
        }
        let (id, after) = if version == 2 { (u32::from(be16(entry, 4)?), 6) } else { (be32(entry, 4)?, 8) };
        let typ = entry.get(after + 2..after + 6)?;
        let rest = entry.get(after + 6..)?;
        if typ == b"Exif" {
            out.push((id, false));
        } else if typ == b"mime" && rest.split(|&b| b == 0).nth(1) == Some(b"application/rdf+xml".as_slice()) {
            out.push((id, true));
        }
        if out.len() > 8 {
            break;
        }
    }
    Some(out)
}

/// Where an item of a HEIF file is.
struct Place {
    id: u32,
    method: u16,
    base: u64,
    parts: Vec<(u64, u64)>,
}

/// The places an "iloc" box lists.
fn places(iloc: &[u8]) -> Option<Vec<Place>> {
    let version = *iloc.first()?;
    let widths = be16(iloc, 4)?;
    let (offset, length, base, index) = (widths >> 12, widths >> 8 & 15, widths >> 4 & 15, if version > 0 { widths & 15 } else { 0 });
    let mut here = 6;
    // a number of `width` bytes, going on
    let mut number = |width: u16| -> Option<u64> {
        let bytes = iloc.get(here..here + usize::from(width.min(8)))?;
        here += usize::from(width);
        Some(bytes.iter().fold(0, |n, &b| n << 8 | u64::from(b)))
    };
    let count = number(if version < 2 { 2 } else { 4 })?.min(10_000);
    let mut out = Vec::new();
    for _ in 0..count {
        let id = number(if version < 2 { 2 } else { 4 })? as u32;
        let method = if version > 0 { number(2)? as u16 & 15 } else { 0 };
        number(2)?;
        let base = number(base)?;
        let mut parts = Vec::new();
        for _ in 0..number(2)?.min(64) {
            number(index)?;
            parts.push((number(offset)?, number(length)?));
        }
        out.push(Place { id, method, base, parts });
    }
    Some(out)
}

/// One list written at the end of `out`: its entries, then the values that don't fit in them.
/// `raw` are entries of a list already in `out`, whose values stay where they are.
fn append_list(out: &mut Vec<u8>, raw: &[[u8; 12]], entries: &[Entry]) -> u32 {
    let start = out.len();
    let count = raw.len() + entries.len();
    let mut table: Vec<[u8; 12]> = raw.to_vec();
    let mut values = Vec::new();
    let values_at = start + 2 + count * 12 + 4;
    for e in entries {
        let mut row = [0; 12];
        row[..2].copy_from_slice(&e.tag.to_le_bytes());
        row[2..4].copy_from_slice(&e.kind.to_le_bytes());
        row[4..8].copy_from_slice(&e.count.to_le_bytes());
        if e.data.len() <= 4 {
            row[8..8 + e.data.len()].copy_from_slice(&e.data);
        } else {
            row[8..].copy_from_slice(&((values_at + values.len()) as u32).to_le_bytes());
            values.extend_from_slice(&e.data);
            // (each starts on an even byte)
            values.resize(values.len().next_multiple_of(2), 0);
        }
        table.push(row);
    }
    // a list is in the order of its tags
    table.sort_by_key(|row| u16::from_le_bytes([row[0], row[1]]));
    out.extend((count as u16).to_le_bytes());
    table.iter().for_each(|row| out.extend_from_slice(row));
    // no further list (the thumbnail's would be here)
    out.extend([0; 4]);
    out.extend(values);
    start as u32
}

/// The first list with the camera's and the place's under it, at the end of `out`. Returns where
/// the first one starts.
fn append_lists_with(out: &mut Vec<u8>, raw: &[[u8; 12]], first: &[Entry], camera: &[Entry], place: &[Entry]) -> u32 {
    let mut first = first.to_vec();
    // the lists under the first one are written before it, so that their places are known
    for (tag, list) in [(EXIF_LIST, camera), (GPS_LIST, place)] {
        if !list.is_empty() {
            let there = append_list(out, &[], list);
            first.push(Entry { tag, kind: 4, count: 1, data: there.to_le_bytes().to_vec() });
        }
    }
    append_list(out, raw, &first)
}

/// [`append_lists_with`] for a block of its own, whose header already says the first list is at 8:
/// so that one comes first.
fn append_lists(out: &mut Vec<u8>, first: &[Entry], camera: &[Entry], place: &[Entry]) {
    let lists = [(EXIF_LIST, camera), (GPS_LIST, place)];
    let pointers = lists.iter().filter(|(_, list)| !list.is_empty()).map(|&(tag, _)| Entry { tag, kind: 4, count: 1, data: vec![0; 4] });
    let mut first: Vec<Entry> = first.iter().cloned().chain(pointers).collect();
    // written once to learn how long it is, then again with the places filled in
    let mut there = out.clone();
    append_list(&mut there, &[], &first);
    for (tag, list) in lists {
        if !list.is_empty() {
            let at = append_list(&mut there, &[], list);
            if let Some(e) = first.iter_mut().find(|e| e.tag == tag) {
                e.data = at.to_le_bytes().to_vec();
            }
        }
    }
    append_list(out, &[], &first);
    for (_, list) in lists {
        if !list.is_empty() {
            append_list(out, &[], list);
        }
    }
}

/// XMP made true of the new pixels, or nothing: one that speaks of other things inside the old file
/// (a small picture, a video, a second picture for brightness) is left out whole.
fn adjusted_xmp(mut xmp: Vec<u8>, width: u32, height: u32) -> Option<Vec<u8>> {
    // (a zero byte ends it in some files)
    while xmp.last() == Some(&0) {
        xmp.pop();
    }
    let text = String::from_utf8(xmp).ok()?;
    let others = ["xmp:Thumbnails", "Container:Directory", "MicroVideo", "MotionPhoto", "hdrgm:", "GImage:Data", "GDepth:Data"];
    if text.is_empty() || others.iter().any(|o| text.contains(o)) {
        return None;
    }
    let (width, height) = (width.to_string(), height.to_string());
    let text = [
        ("tiff:Orientation", "1"),
        ("tiff:ImageWidth", &width),
        ("tiff:ImageLength", &height),
        ("exif:PixelXDimension", &width),
        ("exif:PixelYDimension", &height),
        ("exif:ColorSpace", "1"),
        ("photoshop:ICCProfile", "sRGB IEC61966-2.1"),
    ]
    .iter()
    .fold(text, |text, &(name, value)| with_value(&text, name, value));
    (text.len() <= MOST_XMP).then(|| text.into_bytes())
}

/// EXIF's "2001:02:03 04:05:06" the way XMP writes it, if it is a date.
fn xmp_date(date: &str) -> Option<String> {
    let like = b"0000:00:00 00:00:00";
    let fits = date.len() == like.len() && date.bytes().zip(like).all(|(d, l)| if *l == b'0' { d.is_ascii_digit() } else { d == *l });
    (fits && !date.starts_with("0000")).then(|| format!("{}-{}-{}T{}", &date[..4], &date[5..7], &date[8..10], &date[11..]))
}

/// Where the first opening tag that starts with `tag` ends, unless it closes itself.
fn after_tag(text: &str, tag: &str) -> Option<usize> {
    let from = text.find(tag)? + tag.len();
    let mut quote = None;
    for (n, b) in text.bytes().enumerate().skip(from) {
        match quote {
            Some(q) if q == b => quote = None,
            Some(_) => {}
            None if matches!(b, b'"' | b'\'') => quote = Some(b),
            None if b == b'>' => return (text.as_bytes()[n - 1] != b'/').then_some(n + 1),
            None => {}
        }
    }
    None
}

/// Every value of `name`, written as an attribute (name="...") or an element (<name>...</name>),
/// made `value`.
fn with_value(text: &str, name: &str, value: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(found) = rest.find(name) {
        let (before, after) = rest.split_at(found + name.len());
        out.push_str(before);
        rest = after;
        let end = if let Some(quote) = after.strip_prefix("=\"") {
            quote.find('"').map(|n| (2, n))
        } else if let Some(quote) = after.strip_prefix("='") {
            quote.find('\'').map(|n| (2, n))
        } else if let Some(inside) = after.strip_prefix('>').filter(|_| before[..found].ends_with('<')) {
            inside.find('<').map(|n| (1, n))
        } else {
            None
        };
        if let Some((open, length)) = end {
            out.push_str(&after[..open]);
            out.push_str(value);
            rest = &after[open + length..];
        }
    }
    out.push_str(rest);
    out
}

/// The notes of the picture file at `source`, for new pixels of `width` by `height`. Empty when it
/// has none, or they can't be made out.
pub(crate) fn read(source: &Path, width: u32, height: u32) -> Notes {
    let mut notes = match File::open(source) {
        Ok(file) => of(&mut BufReader::new(file)),
        Err(_) => Notes::default(),
    };
    notes.adjust(width, height);
    notes
}

fn of(file: &mut dyn Source) -> Notes {
    let mut notes = Notes::default();
    let Some(start) = at(file, 0, 12) else { return notes };
    match &start[..] {
        [0xFF, 0xD8, ..] => {
            notes.jpeg(file);
        }
        [0x89, b'P', b'N', b'G', ..] => {
            notes.png(file);
        }
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P'] => {
            notes.webp(file);
        }
        [b'I', b'I', 42, 0, ..] | [b'M', b'M', 0, 42, ..] => notes.tiff(file),
        [0, 0, 0, 12, b'J', b'X', b'L', b' ', ..] => notes.jxl(file),
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => {
            notes.heif(file);
        }
        _ => {}
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(tag: u16, kind: u16, data: &[u8]) -> Entry {
        let (each, _) = sizes(kind).unwrap();
        Entry { tag, kind, count: data.len() as u32 / each as u32, data: data.to_vec() }
    }

    /// Notes with a camera, a date, a place, a turn and a maker's block.
    fn sample() -> Notes {
        Notes {
            first: vec![entry(0x010F, 2, b"Maker\0"), entry(ORIENTATION, 3, &6u16.to_le_bytes())],
            camera: vec![entry(0x9003, 2, b"2001:02:03 04:05:06\0"), entry(0x829A, 5, &[1, 0, 0, 0, 100, 0, 0, 0])],
            place: vec![entry(0x0001, 2, b"N\0"), entry(0x0002, 5, &[7; 24])],
            xmp: None,
        }
    }

    /// The sample's block big end first.
    fn big_block() -> Vec<u8> {
        let mut out = b"MM\0*\0\0\0\x08".to_vec();
        out.extend(2u16.to_be_bytes());
        // make, at 38, and the turn
        out.extend([1, 0x0F, 0, 2, 0, 0, 0, 6, 0, 0, 0, 38]);
        out.extend([1, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0]);
        out.extend([0; 4]);
        out.resize(38, 0);
        out.extend(b"Maker\0");
        out
    }

    #[test]
    fn a_block_is_read_back_as_written() {
        let mut notes = sample();
        notes.adjust(40, 80);
        let block = notes.exif().unwrap();
        let mut back = Notes::default();
        back.block_of(&block);
        let sorted = |mut v: Vec<Entry>| {
            v.sort_by_key(|e| e.tag);
            v
        };
        assert_eq!(back.first, sorted(notes.first));
        assert_eq!(back.camera, sorted(notes.camera.into_iter().filter(|e| !NOT_CARRIED.contains(&e.tag)).collect()));
        assert_eq!(back.place, sorted(notes.place));
        // upright now
        assert_eq!(back.first[1].data, [1, 0]);
    }

    #[test]
    fn the_big_end_first_is_turned_round() {
        let mut notes = Notes::default();
        notes.block_of(&big_block());
        assert_eq!(notes.first, [entry(0x010F, 2, b"Maker\0"), entry(ORIENTATION, 3, &[6, 0])]);
    }

    #[test]
    fn the_new_size_and_colours_are_said_and_the_thumbnail_goes() {
        let mut notes = sample();
        notes.camera.push(entry(PIXEL_WIDTH, 4, &999u32.to_le_bytes()));
        notes.camera.push(entry(COLOUR_SPACE, 3, &0xFFFFu16.to_le_bytes()));
        notes.adjust(40, 80);
        let value = |tag| notes.camera.iter().find(|e| e.tag == tag).unwrap().data.clone();
        assert_eq!((value(PIXEL_WIDTH), value(PIXEL_HEIGHT), value(COLOUR_SPACE)), (vec![40, 0, 0, 0], vec![80, 0, 0, 0], vec![1, 0]));
        // no list follows the first
        let block = notes.exif().unwrap();
        let count = usize::from(u16::from_le_bytes([block[8], block[9]]));
        assert_eq!(&block[10 + count * 12..14 + count * 12], [0; 4]);
        // a block that only said which way up says nothing worth keeping
        let mut turn = Notes { first: vec![entry(ORIENTATION, 3, &[6, 0])], ..Default::default() };
        turn.adjust(1, 1);
        assert!(turn.exif().is_none());
    }

    #[test]
    fn a_block_too_long_loses_its_longest_value() {
        let mut notes = sample();
        notes.camera.push(entry(0x9286, 7, &vec![b'x'; 40_000]));
        notes.first.push(entry(0x010E, 2, &vec![b'y'; 30_000]));
        let block = notes.exif().unwrap();
        assert!(block.len() <= MOST_BLOCK);
        let mut back = Notes::default();
        back.block_of(&block);
        assert!(back.camera.iter().all(|e| e.tag != 0x9286));
        assert!(back.first.iter().any(|e| e.tag == 0x010E));
    }

    #[test]
    fn xmp_says_upright_and_the_new_size_or_is_left_out() {
        let xmp = r#"<x tiff:Orientation="6" exif:PixelXDimension='9'><tiff:Orientation>8</tiff:Orientation><dc:title>ü</dc:title></x>"#;
        let out = String::from_utf8(adjusted_xmp(xmp.into(), 40, 80).unwrap()).unwrap();
        assert_eq!(out, "<x tiff:Orientation=\"1\" exif:PixelXDimension='40'><tiff:Orientation>1</tiff:Orientation><dc:title>ü</dc:title></x>");
        assert!(adjusted_xmp(b"<a hdrgm:Version='1'/>".to_vec(), 1, 1).is_none());
        assert!(adjusted_xmp(vec![0xFF, 0xFE], 1, 1).is_none());
        assert_eq!(with_value("tiff:Orientation", "tiff:Orientation", "1"), "tiff:Orientation");
        assert_eq!(with_value("tiff:Orientation=\"", "tiff:Orientation", "1"), "tiff:Orientation=\"");
    }

    #[test]
    fn a_png_says_the_date_and_the_camera_in_xmp_too() {
        let mut notes = sample();
        notes.first.push(entry(MODEL, 2, b"A<B & C\0"));
        let said = |notes: &Notes| notes.xmp_with_camera().map(|x| String::from_utf8(x).unwrap());
        let all = "<exif:DateTimeOriginal>2001-02-03T04:05:06</exif:DateTimeOriginal><tiff:Make>Maker</tiff:Make><tiff:Model>A&lt;B &amp; C</tiff:Model>";
        assert!(said(&notes).unwrap().contains(all));
        // put beside what is there, about the same thing, and only what is not said yet
        notes.xmp = Some(br#"<rdf:RDF a='>'><rdf:Description rdf:about='me' tiff:Make="Own"/></rdf:RDF>"#.to_vec());
        let out = said(&notes).unwrap();
        assert!(out.starts_with("<rdf:RDF a='>'><rdf:Description rdf:about='me' xmlns:tiff="), "{out}");
        assert!(out.ends_with(r#"</rdf:Description><rdf:Description rdf:about='me' tiff:Make="Own"/></rdf:RDF>"#), "{out}");
        assert!(out.contains("2001-02-03T") && out.contains("<tiff:Model>") && !out.contains("<tiff:Make>"), "{out}");
        // odd XMP stays as it is
        for odd in ["<x/>", "<rdf:RDF/>", "<rdf:RDF a='"] {
            notes.xmp = Some(odd.into());
            assert_eq!(said(&notes).unwrap(), odd);
        }
        // what is no date is not said, and without a camera there is nothing to say
        assert_eq!((xmp_date("2001:02:03"), xmp_date("0000:00:00 00:00:00"), xmp_date("    :  :     :  :  ")), (None, None, None));
        assert_eq!(said(&Notes::default()), None);
    }

    /// A HEIF file's boxes with the sample's block as an "Exif" item and an XMP item.
    fn heif(block: &[u8]) -> Vec<u8> {
        let part = |kind: &[u8; 4], data: &[u8]| [&(8 + data.len() as u32).to_be_bytes()[..], kind, data].concat();
        let exif = [&[0, 0, 0, 6][..], b"Exif\0\0", block].concat();
        let xmp = b"<x/>";
        let infe = |id: u8, typ: &[u8], rest: &[u8]| part(b"infe", &[&[2, 0, 0, 0, 0, id, 0, 0][..], typ, b"\0", rest].concat());
        let iinf = part(b"iinf", &[&[0, 0, 0, 0, 0, 2][..], &infe(1, b"Exif", b""), &infe(2, b"mime", b"application/rdf+xml\0")].concat());
        let meta = |first: u32| {
            let item = |id: u8, method: u8, offset: u32, length: usize| {
                [&[0, id, 0, method, 0, 0, 0, 1][..], &offset.to_be_bytes(), &(length as u32).to_be_bytes()].concat()
            };
            // the EXIF in the file, the XMP in the meta box itself
            let iloc = part(b"iloc", &[&[1, 0, 0, 0, 0x44, 0, 0, 2][..], &item(1, 0, first, exif.len()), &item(2, 1, 0, xmp.len())].concat());
            part(b"meta", &[&[0; 4][..], &iinf, &iloc, &part(b"idat", xmp)].concat())
        };
        let ftyp = part(b"ftyp", b"heic\0\0\0\0");
        let first = (ftyp.len() + meta(0).len() + 8) as u32;
        [ftyp, meta(first), part(b"mdat", &exif)].concat()
    }

    /// One of each kind of source that holds the sample.
    fn sources() -> Vec<(&'static str, Vec<u8>)> {
        let mut notes = sample();
        notes.xmp = Some(b"<x/>".to_vec());
        let block = notes.exif().unwrap();
        let jpeg = notes.into_jpeg(vec![0xFF, 0xD8, 0xFF, 0xDA, 0, 2, 0, 0, 0, 0, 0xFF, 0xD9]);
        let png = notes.into_png([&b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR"[..], &[0; 17], b"\0\0\0\0IEND\0\0\0\0"].concat());
        let chunk = |kind: &[u8; 4], data: &[u8]| {
            let mut out = [&kind[..], &(data.len() as u32).to_le_bytes(), data].concat();
            out.resize(out.len().next_multiple_of(2), 0);
            out
        };
        let webp = [&b"RIFF\0\0\0\0WEBP"[..], &chunk(b"VP8 ", b"x"), &chunk(b"EXIF", &block), &chunk(b"XMP ", b"<x/>")].concat();
        let tiff = notes.into_tiff(b"II*\0\x08\0\0\0\0\0\0\0\0\0".to_vec());
        let jxl = notes.into_jxl(vec![0xFF, 0x0A, 0]);
        vec![("jpeg", jpeg), ("png", png), ("webp", webp), ("tiff", tiff), ("jxl", jxl), ("heif", heif(&block))]
    }

    #[test]
    fn every_kind_of_source_gives_them() {
        for (name, bytes) in sources() {
            let notes = of(&mut Cursor::new(&bytes));
            assert!(notes.first.iter().any(|e| e.data == b"Maker\0"), "{name}");
            assert!(notes.camera.iter().any(|e| e.data == b"2001:02:03 04:05:06\0"), "{name}");
            assert!(notes.place.iter().any(|e| e.data == [7; 24]), "{name}");
            assert_eq!(notes.xmp(), Some(&b"<x/>"[..]), "{name}");
        }
    }

    #[test]
    fn broken_notes_are_left_out_without_harm() {
        // an item said to be as long as a number can say
        let mut long = heif(b"II*\0\x08\0\0\0\0\0");
        let at = long.windows(4).position(|w| w == b"iloc").unwrap();
        // lengths of 8 bytes, one item of two parts
        long[at + 8] = 0x08;
        long[at + 10..at + 12].copy_from_slice(&1u16.to_be_bytes());
        long[at + 18..at + 20].copy_from_slice(&2u16.to_be_bytes());
        long[at + 20..at + 36].fill(0);
        long[at + 20..at + 28].copy_from_slice(&1u64.to_be_bytes());
        long[at + 28..at + 36].fill(0xFF);
        of(&mut Cursor::new(&long));
        let mut seed = 0x2545_F491u32;
        let mut random = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as usize % n.max(1)
        };
        for (_, bytes) in sources() {
            // cut anywhere
            for n in 0..bytes.len() {
                let mut notes = of(&mut Cursor::new(&bytes[..n]));
                notes.adjust(3, 4);
                notes.exif();
            }
            // and with bytes changed, lengths and offsets among them
            for _ in 0..3000 {
                let mut bytes = bytes.clone();
                for _ in 0..1 + random(4) {
                    let at = random(bytes.len());
                    bytes[at] = [0, 1, 0x7F, 0x80, 0xFF, random(256) as u8][random(6)];
                }
                let mut notes = of(&mut Cursor::new(&bytes));
                notes.adjust(3, 4);
                notes.exif();
                notes.into_tiff(b"II*\0\x08\0\0\0\0\0\0\0\0\0".to_vec());
            }
        }
    }
}
