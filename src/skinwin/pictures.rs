//! The pictures the skin editor shows: the ones next to a skin to pick a wallpaper from, and the
//! wallpapers themselves, read small in the background.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::mini::Wall;
use crate::preview::thumbs::{self, Picture};
use crate::shell;
use crate::skin;
use crate::ui::Rect;

/// As many pictures as are offered.
pub const MOST: usize = 8;

/// A picture read small, and blurred as much as it's shown.
pub struct Small {
    pixels: Vec<u8>,
    size: (u32, u32),
    /// Its size on disk.
    full: (f32, f32),
    sharp: Arc<Picture>,
    blurred: Option<(usize, Arc<Picture>)>,
}

impl std::fmt::Debug for Small {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Small({:?} of {:?})", self.size, self.full)
    }
}

impl Small {
    fn new(d: thumbs::Decoded) -> Option<Small> {
        let sharp = Picture::new(d.width, d.height, d.pixels.clone(), false)?;
        Some(Small { pixels: d.pixels, size: (d.width, d.height), full: (d.original.0 as f32, d.original.1 as f32), sharp, blurred: None })
    }

    pub fn sharp(&self) -> Wall {
        Wall { pic: self.sharp.clone(), full: self.full }
    }

    /// Blurred as the whole picture is with `blur` of its own pixels.
    pub fn blurred(&mut self, blur: u32, tiled: bool) -> Wall {
        let (w, h) = (self.size.0 as usize, self.size.1 as usize);
        let radius = thumbs::blur_at(blur, self.size.0, self.full.0 as u32);
        if radius == 0 {
            return self.sharp();
        }
        if self.blurred.as_ref().is_none_or(|(r, p)| *r != radius || p.is_lost()) {
            let mut pixels = self.pixels.clone();
            thumbs::blur_pixels(&mut pixels, w, h, radius, tiled);
            self.blurred = Picture::new(self.size.0, self.size.1, pixels, false).map(|p| (radius, p));
        }
        Wall { pic: self.blurred.as_ref().map_or_else(|| self.sharp.clone(), |b| b.1.clone()), full: self.full }
    }

    /// Its copy for the screen went with the graphics device: made again.
    pub fn restore(&mut self) {
        if self.sharp.is_lost() {
            if let Some(p) = Picture::new(self.size.0, self.size.1, self.pixels.clone(), false) {
                self.sharp = p;
            }
        }
    }
}

/// Reads the picture at `path` no bigger than `side` (in the background). Also whether it's too big for
/// a wallpaper (then it isn't read). One on another computer isn't read: a server that's away would
/// hold this up.
pub fn read_small(path: &str, side: u32) -> (Option<Small>, bool) {
    if path.is_empty() || skin::on_network(path) {
        return (None, false);
    }
    let _com = shell::ComGuard::init();
    let Some(wic) = thumbs::wic_factory() else { return (None, false) };
    if thumbs::too_big_for_wallpaper(&wic, path) {
        return (None, true);
    }
    (thumbs::decode(&wic, path, side, u64::from(side) * u64::from(side), thumbs::FILE_ORIENTATION).and_then(Small::new), false)
}

/// The part of a picture `pic` big (pixels) that fills `dest` big without being pulled out of
/// shape: its middle, cut to `dest`'s shape.
pub fn cover_src(pic: (f32, f32), dest: (f32, f32)) -> Rect {
    let (pw, ph) = (pic.0.max(1.0), pic.1.max(1.0));
    let k = (dest.0 / pw).max(dest.1 / ph).max(0.0001);
    let (sw, sh) = ((dest.0 / k).min(pw), (dest.1 / k).min(ph));
    Rect::new((pw - sw) / 2.0, (ph - sh) / 2.0, sw, sh)
}

/// Whether `a` and `b` name the same file (as Windows reads names: any capitals, either slash).
pub fn same_path(a: &Path, b: &str) -> bool {
    let tidy = |t: &str| t.replace('/', "\\").trim_end_matches('\\').to_lowercase();
    !b.is_empty() && tidy(&a.to_string_lossy()) == tidy(b)
}

/// The pictures in `dir` (not in its folders), newest first, at most `most`.
pub fn nearby_pictures(dir: &Path, most: usize) -> Vec<PathBuf> {
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| thumbs::is_picture(&x.to_string_lossy().to_lowercase())))
        .map(|p| (std::fs::metadata(&p).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), p))
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    found.into_iter().take(most).map(|(_, p)| p).collect()
}

/// How the skin names a picture picked with the folder button: by its file name when it's next to the skin
/// (in `skin_dir`, else the skins folder `skins`, where a skin without a folder of its own is);
/// anywhere else by its full path - a bare name would find a picture of that name next to the
/// skin first, not the one picked.
pub fn written_picture(path: &Path, skin_dir: Option<&Path>, skins: &Path) -> String {
    let same = |a: &Path, b: &Path| {
        let tidy = |p: &Path| p.to_string_lossy().trim_end_matches(['\\', '/']).replace('/', "\\").to_lowercase();
        tidy(a) == tidy(b)
    };
    match (path.parent(), path.file_name()) {
        (Some(dir), Some(name)) if same(skin_dir.unwrap_or(skins), dir) => name.to_string_lossy().into_owned(),
        _ => path.to_string_lossy().into_owned(),
    }
}
