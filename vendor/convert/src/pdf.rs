//! A PDF with one picture to a page, written page by page so that many pictures never wait in
//! memory together.
//!
//! The page layout follows `PicturePdf` in Rusty Files (crates/rf-convert/src/pdf.rs): 96 pixels
//! to the inch, the long side no longer than A4's, JPEG or deflated pixels inside.
//! MIT License, Copyright (c) 2026 Özer Güzel (gelenmedya). See licenses/rusty-files.txt.

use std::io::{self, Write};

use flate2::{write::ZlibEncoder, Compression};

/// How a page's picture is stored.
pub(crate) enum Stored<'a> {
    /// A whole JPEG file, RGB.
    Jpeg(&'a [u8]),
    /// RGB pixels, kept exactly.
    Exact(&'a [u8]),
}

pub(crate) struct Pdf<W: Write> {
    out: W,
    at: u64,
    /// Where each object starts; object 1 is at index 0. 1, 2 and 3 are written last.
    offsets: Vec<u64>,
    pages: Vec<usize>,
}

impl<W: Write> Pdf<W> {
    pub(crate) fn new(out: W) -> io::Result<Self> {
        let mut pdf = Pdf { out, at: 0, offsets: vec![0; 3], pages: Vec::new() };
        pdf.put(b"%PDF-1.5\n%\xE2\xE3\xCF\xD3\n")?;
        Ok(pdf)
    }

    fn put(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.out.write_all(bytes)?;
        self.at += bytes.len() as u64;
        Ok(())
    }

    fn object(&mut self, id: usize, dict: &str, stream: Option<&[u8]>) -> io::Result<()> {
        self.offsets[id - 1] = self.at;
        self.put(format!("{id} 0 obj\n").as_bytes())?;
        match stream {
            None => self.put(format!("<< {dict} >>").as_bytes())?,
            Some(data) => {
                self.put(format!("<< {dict} /Length {} >>\nstream\n", data.len()).as_bytes())?;
                self.put(data)?;
                self.put(b"\nendstream")?;
            }
        }
        self.put(b"\nendobj\n")
    }

    fn next_id(&mut self) -> usize {
        self.offsets.push(0);
        self.offsets.len()
    }

    pub(crate) fn page(&mut self, width: u32, height: u32, picture: Stored) -> io::Result<()> {
        let image = self.next_id();
        let dict = format!("/Type /XObject /Subtype /Image /Width {width} /Height {height} /ColorSpace /DeviceRGB /BitsPerComponent 8");
        match picture {
            Stored::Jpeg(jpeg) => self.object(image, &format!("{dict} /Filter /DCTDecode"), Some(jpeg))?,
            Stored::Exact(rgb) => {
                let mut packer = ZlibEncoder::new(Vec::new(), Compression::default());
                packer.write_all(rgb)?;
                let packed = packer.finish()?;
                self.object(image, &format!("{dict} /Filter /FlateDecode"), Some(&packed))?;
            }
        }
        let (mut w, mut h) = (width as f32 * 0.75, height as f32 * 0.75);
        let long = w.max(h);
        if long > 841.89 {
            w *= 841.89 / long;
            h *= 841.89 / long;
        }
        let (w, h) = (w.max(8.0), h.max(8.0));
        let content = self.next_id();
        self.object(content, "", Some(format!("q {w:.2} 0 0 {h:.2} 0 0 cm /Im0 Do Q\n").as_bytes()))?;
        let page = self.next_id();
        self.object(
            page,
            &format!("/Type /Page /Parent 2 0 R /MediaBox [0 0 {w:.2} {h:.2}] /Resources << /XObject << /Im0 {image} 0 R >> >> /Contents {content} 0 R"),
            None,
        )?;
        self.pages.push(page);
        Ok(())
    }

    pub(crate) fn finish(mut self, title: &str) -> io::Result<()> {
        let kids: String = self.pages.iter().map(|i| format!("{i} 0 R ")).collect();
        let count = self.pages.len();
        self.object(1, "/Type /Catalog /Pages 2 0 R", None)?;
        self.object(2, &format!("/Type /Pages /Kids [{kids}] /Count {count}"), None)?;
        // UTF-16 with its mark, as hex: any name fits
        let hex: String = title.encode_utf16().map(|u| format!("{u:04X}")).collect();
        self.object(3, &format!("/Title <FEFF{hex}>"), None)?;
        let xref = self.at;
        let total = self.offsets.len() + 1;
        let mut table = format!("xref\n0 {total}\n0000000000 65535 f \n");
        for offset in &self.offsets {
            table.push_str(&format!("{offset:010} 00000 n \n"));
        }
        table.push_str(&format!("trailer\n<< /Size {total} /Root 1 0 R /Info 3 0 R >>\nstartxref\n{xref}\n%%EOF\n"));
        self.put(table.as_bytes())?;
        self.out.flush()
    }
}
