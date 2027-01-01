//! Finds pictures whose file ends too early, such as a broken-off download. Windows reads what is
//! there of a PNG, JPEG or GIF and leaves the rest blank without a word.

use std::fs::File;
use std::io::{self, BufReader, ErrorKind, Read, Seek, SeekFrom};
use std::path::Path;

/// Whether the first picture in the file at `path` isn't all there. False for any other kind of
/// file, and for one that can't be looked into.
pub(crate) fn cut_short(path: &Path) -> bool {
    let whole = || -> io::Result<()> {
        let mut file = BufReader::new(File::open(path)?);
        let mut start = [0; 6];
        file.read_exact(&mut start)?;
        match &start {
            b"\x89PNG\r\n" => png(&mut file),
            b"GIF87a" | b"GIF89a" => gif(&mut file),
            [0xFF, 0xD8, ..] => jpeg(&mut file),
            _ => Ok(()),
        }
    };
    whole().is_err_and(|e| e.kind() == ErrorKind::UnexpectedEof)
}

fn byte(file: &mut impl Read) -> io::Result<u8> {
    let mut b = [0];
    file.read_exact(&mut b)?;
    Ok(b[0])
}

/// Goes `n` bytes on; an error when the file ends before.
fn skip(file: &mut (impl Read + Seek), n: u64) -> io::Result<()> {
    if n > 0 {
        file.seek_relative(n as i64 - 1)?;
        byte(file)?;
    }
    Ok(())
}

/// Up to the end of the last part with picture data.
fn png(file: &mut (impl Read + Seek)) -> io::Result<()> {
    file.seek(SeekFrom::Start(8))?;
    let mut data = false;
    loop {
        let mut head = [0; 8];
        match file.read_exact(&mut head) {
            // (only the closing mark is missing)
            Err(_) if data => return Ok(()),
            other => other?,
        }
        if &head[4..] == b"IEND" {
            return Ok(());
        }
        data |= &head[4..] == b"IDAT";
        skip(file, u64::from(u32::from_be_bytes([head[0], head[1], head[2], head[3]])) + 4)?;
    }
}

/// Up to the end mark after the picture data.
fn jpeg(file: &mut (impl Read + Seek)) -> io::Result<()> {
    file.seek(SeekFrom::Start(2))?;
    loop {
        // (a small picture inside the camera's notes has an end mark too, so those are skipped)
        let mut head = [0; 4];
        file.read_exact(&mut head)?;
        if head[0] != 0xFF {
            return Ok(());
        }
        if head[1] == 0xFF {
            file.seek_relative(-3)?;
            continue;
        }
        if head[1] == 0xDA {
            break;
        }
        skip(file, u64::from(u16::from_be_bytes([head[2], head[3]])).saturating_sub(2))?;
    }
    let mut before = 0;
    loop {
        let b = byte(file)?;
        if before == 0xFF && b == 0xD9 {
            return Ok(());
        }
        before = b;
    }
}

/// Up to the end of the first picture.
fn gif(file: &mut (impl Read + Seek)) -> io::Result<()> {
    let table = |flags: u8| if flags & 0x80 != 0 { 3u64 << ((flags & 7) + 1) } else { 0 };
    let mut head = [0; 7];
    file.read_exact(&mut head)?;
    skip(file, table(head[4]))?;
    loop {
        let kind = byte(file)?;
        match kind {
            b'!' => skip(file, 1)?,
            b',' => {
                let mut place = [0; 9];
                file.read_exact(&mut place)?;
                skip(file, table(place[8]) + 1)?;
            }
            _ => return Ok(()),
        }
        loop {
            match byte(file)? {
                0 => break,
                n => skip(file, n.into())?,
            }
        }
        if kind == b',' {
            return Ok(());
        }
    }
}
