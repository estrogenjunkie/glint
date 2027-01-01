//! What the processor draws a cheaper way (the card does all this for nearly nothing):
//!
//! - The wallpaper and the ground under it (`Renderer::backdrop`): scaled, faded and blended once,
//!   then copied back as they are, until something about them changes. The copy is taken from
//!   what was just drawn, so it shows exactly the same.
//! - Round panel corners (`push_round_clip`): instead of drawing the panel into a layer of its own,
//!   the few pixels at its corners are saved first and put back outside the round shape after.

use windows::core::Interface;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_FILL_MODE_ALTERNATE, D2D_POINT_2U, D2D_RECT_F, D2D_RECT_U, D2D_SIZE_U};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1BitmapBrush, ID2D1Geometry, ID2D1GeometryGroup, D2D1_ANTIALIAS_MODE, D2D1_ANTIALIAS_MODE_ALIASED, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_BITMAP_BRUSH_PROPERTIES, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, D2D1_BITMAP_PROPERTIES, D2D1_EXTEND_MODE_CLAMP, D2D1_ROUNDED_RECT,
    D2D1_TEXT_ANTIALIAS_MODE, D2D1_TEXT_ANTIALIAS_MODE_ALIASED, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};

use super::drawpolicy::Device;
use super::Renderer;
use crate::ui::{Point, Rect};

/// A rectangle in whole screen pixels: left, top, right, bottom.
type Pixels = [u32; 4];

/// A kept copy of what lies behind a part.
pub(super) struct Backdrop {
    /// Everything that decides how it looks.
    key: String,
    at: Pixels,
    /// None after the first frame that looked like this: it is kept once it shows again, so what
    /// changes every frame (a window being resized, a GIF with nothing else moving) costs no copy.
    copy: Option<ID2D1Bitmap>,
    /// Asked for in this frame.
    used: bool,
}

/// A part kept as it was drawn (`Renderer::keep`): what decides how it looks, and its picture.
pub(super) struct Kept {
    key: String,
    picture: ID2D1Bitmap,
}

/// More kept parts than this and they start over (the skins page shows some dozen).
const MOST_KEPT: usize = 60;

/// What saving the corners of one round shape takes. Kept from frame to frame: making it costs more
/// than using it.
pub(super) struct CornerKit {
    /// The box, its radius (DIPs) and its corners' squares.
    key: (Rect, f32, [Pixels; 4]),
    /// Everything outside the round shape.
    outside: ID2D1GeometryGroup,
    /// Room for the pixels of each square, and a brush that paints them where they were.
    saved: Vec<(ID2D1Bitmap, ID2D1BitmapBrush)>,
    /// Asked for in this frame.
    used: bool,
}

/// What `push_round_clip` saved, for `pop_round_clip` to put back.
pub(super) struct Corners {
    kit: CornerKit,
    /// The clips in force before.
    depth: usize,
    text: D2D1_TEXT_ANTIALIAS_MODE,
}

/// The four squares at the corners of `r` (DIPs, `scale` pixels each) that a round corner of
/// `radius` can touch, in pixels, within a target `size` big. None when the box is too small for
/// four squares apart.
fn corner_squares(r: Rect, radius: f32, scale: f32, size: (u32, u32)) -> Option<[Pixels; 4]> {
    let (l, t) = ((r.x * scale).floor().max(0.0) as u32, (r.y * scale).floor().max(0.0) as u32);
    let (right, bottom) = (((r.right() * scale).ceil().max(0.0) as u32).min(size.0), ((r.bottom() * scale).ceil().max(0.0) as u32).min(size.1));
    let side = (radius * scale).ceil().max(0.0) as u32 + 1;
    if right < l.saturating_add(2 * side) || bottom < t.saturating_add(2 * side) {
        return None;
    }
    let square = |x: u32, y: u32| [x, y, x + side, y + side];
    Some([square(l, t), square(right - side, t), square(l, bottom - side), square(right - side, bottom - side)])
}

fn overlap(a: Pixels, b: Pixels) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

/// What moves and zooms everything drawn: from `origin` (in zoomed DIPs), `zoom` times as big.
pub(super) fn world(origin: Point, zoom: f32) -> windows_numerics::Matrix3x2 {
    windows_numerics::Matrix3x2 { M11: zoom, M12: 0.0, M21: 0.0, M22: zoom, M31: origin.x * zoom, M32: origin.y * zoom }
}

impl Renderer {
    /// Whether the processor draws this frame.
    fn by_processor(&self) -> bool {
        self.in_frame && self.target.as_ref().is_some_and(|t| t.on == Device::Processor)
    }

    /// Pixels `at` as a box in DIPs, from the origin in use (`set_origin`).
    fn dips(&self, at: Pixels) -> D2D_RECT_F {
        let (s, o) = (self.scale(), self.origin);
        D2D_RECT_F { left: at[0] as f32 / s - o.x, top: at[1] as f32 / s - o.y, right: at[2] as f32 / s - o.x, bottom: at[3] as f32 / s - o.y }
    }

    /// Paints what lies behind a part, with `draw`: it must cover `area` with nothing see-through
    /// showing what was there before, and return false when not all of it could be drawn. `key`
    /// says everything else that decides how it looks. With the processor drawing, a copy is
    /// kept and put back instead of drawing it all again.
    pub fn backdrop(&mut self, area: Rect, key: impl FnOnce() -> String, draw: impl FnOnce(&mut Renderer) -> bool) {
        let Some(at) = self.by_processor().then(|| self.pixels_of(area)).flatten() else {
            draw(self);
            return;
        };
        let key = format!("{} {}", key(), self.dpi);
        let found = self.backdrops.iter().position(|b| b.at == at && b.key == key);
        if let Some(i) = found {
            self.backdrops[i].used = true;
            if let (Some(bmp), Some(t)) = (&self.backdrops[i].copy, &self.target) {
                let dest = self.dips(at);
                // SAFETY: the bitmap belongs to this target; the rectangle lives across the call.
                unsafe { t.rt.DrawBitmap(bmp, Some(&dest), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None) };
                return;
            }
        } else {
            // (The old copy of this place goes before a new one is made: never two.)
            self.backdrops.retain(|b| !overlap(b.at, at));
        }
        let whole = draw(self);
        match found {
            Some(i) if whole => self.backdrops[i].copy = self.copy_of(at),
            Some(_) => {}
            None => self.backdrops.push(Backdrop { key, at, copy: None, used: true }),
        }
    }

    /// Keeps a part that takes long to draw and seldom changes (a skin's small picture) as number
    /// `n`, for `kept`: drawn once with `draw` in `area`, somewhere wholly in the window, and what was
    /// there put back. It must cover `area`. `key` says everything that decides how it looks. Nothing
    /// is done when it's kept already, or can't be (the part is then drawn as usual).
    pub fn keep(&mut self, n: usize, key: &str, area: Rect, draw: impl FnOnce(&mut Renderer)) {
        // (Wine can't copy from a render target.)
        if !self.in_frame || crate::frame::is_wine() || self.target.as_ref().is_none_or(|t| t.kept.get(&n).is_some_and(|k| k.key == key)) {
            return;
        }
        let (whole, s) = (self.snapped(area), self.scale());
        let size = (((whole.right - whole.left) * s).round() as u32, ((whole.bottom - whole.top) * s).round() as u32);
        let Some(at) = self.pixels_of(area).filter(|at| (at[2] - at[0], at[3] - at[1]) == size) else { return };
        let Some(behind) = self.copy_of(at) else { return };
        draw(self);
        let picture = self.copy_of(at);
        let dest = self.dips(at);
        let Some(t) = self.target.as_mut() else { return };
        // SAFETY: the bitmap belongs to this target; the rectangle lives across the call.
        unsafe { t.rt.DrawBitmap(&behind, Some(&dest), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None) };
        if let Some(picture) = picture {
            if t.kept.len() >= MOST_KEPT {
                t.kept.clear();
            }
            t.kept.insert(n, Kept { key: key.to_string(), picture });
        }
    }

    /// Draws part `n` as kept (see `keep`) over `area`. False when it isn't.
    pub fn kept(&mut self, n: usize, key: &str, area: Rect) -> bool {
        let dest = self.snapped(area);
        let Some(t) = self.target.as_ref().filter(|_| self.in_frame) else { return false };
        let Some(k) = t.kept.get(&n).filter(|k| k.key == key) else { return false };
        // SAFETY: the bitmap belongs to this target; the rectangle lives across the call.
        unsafe { t.rt.DrawBitmap(&k.picture, Some(&dest), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None) };
        true
    }

    /// Lets go of the kept copies (the window is hidden or minimised).
    pub fn drop_backdrops(&mut self) {
        self.backdrops = Vec::new();
        self.corner_kits = Vec::new();
    }

    /// The end of a frame: copies nothing asked for in it go.
    pub(super) fn end_backdrops(&mut self) {
        self.backdrops.retain_mut(|b| std::mem::take(&mut b.used));
        self.corner_kits.retain_mut(|k| std::mem::take(&mut k.used));
    }

    /// The pixels `area` (snapped, and inside the clips in force) covers. None when there are none.
    fn pixels_of(&self, area: Rect) -> Option<Pixels> {
        let t = self.target.as_ref()?;
        // SAFETY: a plain query on a live target.
        let size = unsafe { t.rt.GetPixelSize() };
        let s = self.scale();
        let mut r = self.snapped(area);
        for (c, _, (from, zoom)) in &self.clips {
            // (In the origin and zoom in use.)
            let (k, o) = (zoom / self.zoom, self.origin);
            let (x, y) = (|v: f32| (v + from.x) * k - o.x, |v: f32| (v + from.y) * k - o.y);
            r = D2D_RECT_F { left: r.left.max(x(c.left)), top: r.top.max(y(c.top)), right: r.right.min(x(c.right)), bottom: r.bottom.min(y(c.bottom)) };
        }
        let (px, o) = (|v: f32, most: u32| ((v * s).round().max(0.0) as u32).min(most), self.origin);
        let at = [px(r.left + o.x, size.width), px(r.top + o.y, size.height), px(r.right + o.x, size.width), px(r.bottom + o.y, size.height)];
        (at[2] > at[0] && at[3] > at[1]).then_some(at)
    }

    /// A copy of the pixels `at` as drawn so far.
    fn copy_of(&mut self, at: Pixels) -> Option<ID2D1Bitmap> {
        let copy = self.bitmap_for(at)?;
        self.copy_into(&[(&copy, at)]).then_some(copy)
    }

    /// An empty bitmap as big as the pixels `at`.
    fn bitmap_for(&self, at: Pixels) -> Option<ID2D1Bitmap> {
        let t = self.target.as_ref()?;
        // SAFETY: a plain creation call; the struct lives across it.
        unsafe {
            let props = D2D1_BITMAP_PROPERTIES { pixelFormat: t.rt.GetPixelFormat(), dpiX: self.dpi, dpiY: self.dpi };
            t.rt.CreateBitmap(D2D_SIZE_U { width: at[2] - at[0], height: at[3] - at[1] }, None, 0, &props).ok()
        }
    }

    /// Copies pixels as drawn so far into bitmaps as big. The clips are taken off while it's done
    /// (Direct2D refuses otherwise) and put back.
    fn copy_into(&self, parts: &[(&ID2D1Bitmap, Pixels)]) -> bool {
        let Some(t) = &self.target else { return false };
        if self.round_clips.iter().any(|c| matches!(c, super::RoundClip::Layer(..))) {
            return false;
        }
        // SAFETY: the clips popped are pushed again, in their order; the structs live across the
        // calls; the bitmaps are made for this target, as big as the parts copied.
        unsafe {
            for _ in &self.clips {
                t.rt.PopAxisAlignedClip();
            }
            // (What's drawn so far goes to the pixels first; should that fail, the copy says so.)
            let _ = t.rt.Flush(None, None);
            let done = parts.iter().all(|(bmp, at)| {
                let from = D2D_RECT_U { left: at[0], top: at[1], right: at[2], bottom: at[3] };
                bmp.CopyFromRenderTarget(Some(&D2D_POINT_2U { x: 0, y: 0 }), &t.rt, Some(&from)).is_ok()
            });
            for (rect, mode, (origin, zoom)) in &self.clips {
                t.rt.SetTransform(&world(*origin, *zoom));
                t.rt.PushAxisAlignedClip(rect, *mode);
            }
            t.rt.SetTransform(&world(self.origin, self.zoom));
            done
        }
    }

    /// The kit for the corners of `r` (DIPs, from the origin in use), made if it isn't kept.
    fn corner_kit(&mut self, r: Rect, radius: f32, squares: [Pixels; 4]) -> Option<CornerKit> {
        let key = (r, radius, squares);
        if let Some(i) = self.corner_kits.iter().position(|k| k.key == key) {
            return Some(self.corner_kits.swap_remove(i));
        }
        let shape = D2D_RECT_F { left: r.x, top: r.y, right: r.right(), bottom: r.bottom() };
        let around = D2D_RECT_F { left: r.x - 2.0, top: r.y - 2.0, right: r.right() + 2.0, bottom: r.bottom() + 2.0 };
        // SAFETY: plain creation calls on our own factory, the structs living across them.
        let outside = unsafe {
            let all = self.d2d.CreateRectangleGeometry(&around).ok()?.cast::<ID2D1Geometry>().ok()?;
            let round = self.d2d.CreateRoundedRectangleGeometry(&D2D1_ROUNDED_RECT { rect: shape, radiusX: radius, radiusY: radius }).ok()?;
            self.d2d.CreateGeometryGroup(D2D1_FILL_MODE_ALTERNATE, &[Some(all), Some(round.cast::<ID2D1Geometry>().ok()?)]).ok()?
        };
        let props = D2D1_BITMAP_BRUSH_PROPERTIES { extendModeX: D2D1_EXTEND_MODE_CLAMP, extendModeY: D2D1_EXTEND_MODE_CLAMP, interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR };
        let mut saved = Vec::with_capacity(4);
        for at in squares {
            let (bmp, square) = (self.bitmap_for(at)?, self.dips(at));
            // SAFETY: a brush of a bitmap of this target; the structs live across the calls.
            let brush = unsafe {
                let brush = self.target.as_ref()?.rt.CreateBitmapBrush(&bmp, Some(&props), None).ok()?;
                // (Its pixels are the target's, whatever the zoom.)
                brush.SetTransform(&windows_numerics::Matrix3x2 { M11: 1.0 / self.zoom, M12: 0.0, M21: 0.0, M22: 1.0 / self.zoom, M31: square.left, M32: square.top });
                brush
            };
            saved.push((bmp, brush));
        }
        Some(CornerKit { key, outside, saved, used: false })
    }

    /// The processor's `push_round_clip`: saves the corners and clips to the box. False when it
    /// can't be done this way (the card draws, or the box is too small): a layer then.
    pub(super) fn push_corners(&mut self, r: Rect, radius: f32) -> bool {
        if !self.by_processor() || radius <= 0.0 {
            return false;
        }
        let Some(t) = &self.target else { return false };
        // SAFETY: a plain query on a live target.
        let size = unsafe { t.rt.GetPixelSize() };
        let Some(squares) = corner_squares(Rect::new(r.x + self.origin.x, r.y + self.origin.y, r.w, r.h), radius, self.scale(), (size.width, size.height)) else { return false };
        let Some(mut kit) = self.corner_kit(r, radius, squares) else { return false };
        kit.used = true;
        let parts: Vec<_> = kit.saved.iter().zip(squares).map(|((bmp, _), at)| (bmp, at)).collect();
        if !self.copy_into(&parts) {
            return false;
        }
        let shape = D2D_RECT_F { left: r.x, top: r.y, right: r.right(), bottom: r.bottom() };
        let depth = self.clips.len();
        self.clip_to(shape, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        let Some(t) = &self.target else { return false };
        // SAFETY: plain getter and setter. (Text in a layer is smoothed without ClearType's
        // colours: the same here.)
        let text = unsafe {
            let text = t.rt.GetTextAntialiasMode();
            if text != D2D1_TEXT_ANTIALIAS_MODE_ALIASED {
                t.rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            }
            text
        };
        self.round_clips.push(super::RoundClip::Corners(Corners { kit, depth, text }));
        true
    }

    /// Puts the corners back outside the round shape.
    pub(super) fn pop_corners(&mut self, c: Corners) {
        while self.clips.len() > c.depth {
            self.pop_clip();
        }
        let Some(t) = &self.target else { return };
        for ((_, brush), at) in c.kit.saved.iter().zip(c.kit.key.2) {
            // SAFETY: the brush is of this target; the square lives across the calls, and the clip
            // pushed is popped.
            unsafe {
                t.rt.PushAxisAlignedClip(&self.dips(at), D2D1_ANTIALIAS_MODE_ALIASED);
                t.rt.FillGeometry(&c.kit.outside, brush, None);
                t.rt.PopAxisAlignedClip();
            }
        }
        // SAFETY: a plain setter.
        unsafe { t.rt.SetTextAntialiasMode(c.text) };
        self.corner_kits.push(c.kit);
    }

    /// Pushes a clip and notes it, so `copy_of` can take it off and put it back.
    pub(super) fn clip_to(&mut self, rect: D2D_RECT_F, mode: D2D1_ANTIALIAS_MODE) {
        if let Some(t) = self.target.as_ref().filter(|_| self.in_frame) {
            // SAFETY: balanced by pop_clip (and `end` pops any left over).
            unsafe { t.rt.PushAxisAlignedClip(&rect, mode) };
            self.clips.push((rect, mode, (self.origin, self.zoom)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_round_corner_is_saved_square_by_square() {
        let r = Rect::new(10.0, 20.0, 100.0, 50.0);
        assert_eq!(corner_squares(r, 8.0, 1.0, (500, 500)), Some([[10, 20, 19, 29], [101, 20, 110, 29], [10, 61, 19, 70], [101, 61, 110, 70]]));
        // at 125 %, outwards to whole pixels, and never past the target
        let got = corner_squares(r, 8.0, 1.25, (137, 500)).unwrap();
        assert_eq!((got[0], got[3]), ([12, 25, 23, 36], [126, 77, 137, 88]));
        assert_eq!(corner_squares(Rect::new(0.0, 0.0, 17.0, 90.0), 8.0, 1.0, (500, 500)), None, "too narrow");
        assert_eq!(corner_squares(Rect::new(600.0, 0.0, 50.0, 50.0), 8.0, 1.0, (500, 500)), None, "off the target");
    }

    #[test]
    fn copies_of_places_that_overlap_are_told_apart() {
        assert!(overlap([0, 0, 10, 10], [9, 9, 20, 20]));
        assert!(!overlap([0, 0, 10, 10], [10, 0, 20, 10]));
    }

    /// The window of a test, off screen; None where no window can be made.
    fn window() -> Option<windows::Win32::Foundation::HWND> {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, WS_POPUP};
        // SAFETY: a plain window of a standard class.
        unsafe { CreateWindowExW(Default::default(), windows::core::w!("STATIC"), windows::core::w!("test"), WS_POPUP, 0, 0, 320, 240, None, None, None, None) }.ok()
    }

    /// The whole target's pixels as drawn so far.
    fn shot(r: &mut Renderer) -> Vec<u8> {
        let t = r.target.as_ref().unwrap();
        // SAFETY: a plain query on a live target.
        let size = unsafe { t.rt.GetPixelSize() };
        let copy = r.copy_of([0, 0, size.width, size.height]).expect("a copy of the frame");
        let dc = r.target.as_ref().unwrap().pictures.dc.clone().expect("a device context");
        super::super::read_back(&dc, &copy).expect("its pixels")
    }

    /// The most any colour byte differs.
    fn apart(a: &[u8], b: &[u8]) -> u8 {
        assert_eq!(a.len(), b.len());
        a.iter().zip(b).enumerate().filter(|(i, _)| i % 4 != 3).map(|(_, (a, b))| a.abs_diff(*b)).max().unwrap_or(0)
    }

    /// Windows only: Wine can't copy from a render target (nothing is kept there, so everything
    /// is drawn as before), which leaves nothing to compare.
    #[test]
    fn the_processor_s_cheaper_ways_look_the_same() {
        use crate::preview::thumbs::Picture;
        use crate::render::{drawwith, WallDraw};
        use crate::theme::Color;
        if crate::frame::is_wine() {
            return;
        }
        let Some(hwnd) = window() else { return };
        drawwith::set_choice(crate::settings::DrawWith::Cpu);
        let mut r = Renderer::new(hwnd, 96).unwrap();
        let px: Vec<u8> = (0..64u32 * 48).flat_map(|i| [(i % 251) as u8, (i / 7 % 251) as u8, (i / 64 * 5) as u8, 255]).collect();
        let pic = Picture::new(64, 48, px, false).unwrap();
        let area = Rect::new(20.0, 16.0, 280.0, 200.0);
        let how = WallDraw::Once { dest: area, src: Rect::new(0.0, 0.0, 64.0, 48.0) };
        let ground = |r: &mut Renderer| {
            r.push_clip(area);
            r.fill_rect(area, Color::hex(0x203040));
            let whole = r.wallpaper(&pic, how, area, 0.6, 0.2);
            r.pop_clip();
            whole
        };
        let mut frames = Vec::new();
        for _ in 0..3 {
            assert!(r.begin());
            r.clear(Color::hex(0x804020));
            r.backdrop(area, || "test".into(), ground);
            frames.push(shot(&mut r));
            r.end();
        }
        assert!(r.backdrops.len() == 1 && r.backdrops[0].copy.is_some(), "the second frame's copy is kept");
        assert!(apart(&frames[0], &frames[2]) <= 1, "the copy differs by {}", apart(&frames[0], &frames[2]));
        // Another look: drawn afresh, the old copy gone.
        assert!(r.begin());
        r.clear(Color::hex(0x804020));
        r.backdrop(area, || "other".into(), ground);
        r.end();
        assert!(r.backdrops.len() == 1 && r.backdrops[0].copy.is_none());
        // A frame that doesn't ask lets it go.
        assert!(r.begin());
        r.end();
        assert!(r.backdrops.is_empty());

        // Round corners: what was there outside the shape, the panel inside it.
        assert!(r.begin());
        r.clear(Color::hex(0x804020));
        r.push_round_clip(area, 24.0);
        assert!(matches!(r.round_clips[..], [crate::render::RoundClip::Corners(_)]), "saved corners, no layer");
        r.fill_rect(area, Color::hex(0x10c010));
        r.pop_round_clip();
        let got = shot(&mut r);
        assert!(r.clips.is_empty() && r.round_clips.is_empty());
        r.end();
        assert_eq!(r.corner_kits.len(), 1, "kept for the next frame");
        let at = |x: usize, y: usize| [got[(y * 320 + x) * 4], got[(y * 320 + x) * 4 + 1], got[(y * 320 + x) * 4 + 2]];
        let (behind, panel) = ([0x20, 0x40, 0x80], [0x10, 0xc0, 0x10]);
        for (x, y) in [(20, 16), (299, 16), (20, 215), (299, 215), (10, 100)] {
            assert_eq!(at(x, y), behind, "outside at {x},{y}");
        }
        for (x, y) in [(50, 18), (22, 40), (32, 28), (160, 100), (290, 100), (160, 215)] {
            assert_eq!(at(x, y), panel, "inside at {x},{y}");
        }

        // The same with the origin moved (Settings as a tab): the same picture, in the same place.
        let moved = |v: Rect| Rect::new(v.x + 30.0, v.y + 12.0, v.w, v.h);
        for _ in 0..3 {
            assert!(r.begin());
            r.clear(Color::hex(0x804020));
            r.set_origin(-30.0, -12.0);
            r.push_round_clip(moved(area), 24.0);
            r.backdrop(moved(area), || "moved".into(), |r| {
                r.fill_rect(moved(area), Color::hex(0x10c010));
                true
            });
            r.pop_round_clip();
            r.set_origin(0.0, 0.0);
            let again = shot(&mut r);
            r.end();
            assert!(apart(&got, &again) <= 1, "moved: {}", apart(&got, &again));
        }

        // A part kept and drawn again elsewhere: the same picture, and nothing left where it was made.
        drawwith::set_choice(crate::settings::DrawWith::Cpu);
        let (here, there) = (Rect::new(20.0, 16.0, 60.0, 40.0), Rect::new(150.0, 90.0, 60.0, 40.0));
        let part = |r: &mut Renderer, at: Rect| {
            r.fill_rect(at, Color::hex(0x10c010));
            r.fill_rect(at.inset(12.0, 9.0), Color::hex(0xc01010));
        };
        assert!(r.begin());
        r.clear(Color::hex(0x804020));
        assert!(!r.kept(3, "part", there));
        r.push_clip(here.inset(5.0, 5.0));
        r.keep(3, "part", here, |r| part(r, here));
        r.pop_clip();
        assert!(!r.kept(3, "part", there), "cut off: not kept");
        r.keep(3, "part", here, |r| part(r, here));
        assert!(r.kept(3, "part", there) && !r.kept(3, "other", there));
        let kept = shot(&mut r);
        r.end();
        assert!(r.begin());
        r.clear(Color::hex(0x804020));
        part(&mut r, there);
        let drawn = shot(&mut r);
        r.end();
        assert!(apart(&kept, &drawn) <= 1, "kept: {}", apart(&kept, &drawn));

        // And zoomed, inside clips pushed before the zoom (the skin editor's small pictures).
        let half = |v: Rect| Rect::new((v.x - 6.0) * 2.0, (v.y - 4.0) * 2.0, v.w * 2.0, v.h * 2.0);
        for frame in 0..3 {
            assert!(r.begin());
            r.clear(Color::hex(0x804020));
            r.push_clip(Rect::new(10.0, 8.0, 300.0, 190.0));
            r.set_zoomed(6.0, 4.0, 0.5);
            r.push_round_clip(half(area), 48.0);
            r.backdrop(half(area), || "zoomed".into(), |r| {
                r.fill_rect(half(area), Color::hex(0x10c010));
                true
            });
            r.pop_round_clip();
            r.set_origin(0.0, 0.0);
            r.fill_rect(Rect::new(0.0, 190.0, 320.0, 50.0), Color::hex(0x0000ff));
            r.pop_clip();
            let zoomed = shot(&mut r);
            r.end();
            let at = |x: usize, y: usize| [zoomed[(y * 320 + x) * 4], zoomed[(y * 320 + x) * 4 + 1], zoomed[(y * 320 + x) * 4 + 2]];
            for (x, y) in [(20, 16), (299, 16), (10, 100), (100, 199), (9, 195)] {
                assert_eq!(at(x, y), behind, "zoomed, frame {frame}: outside at {x},{y}");
            }
            for (x, y) in [(50, 18), (22, 40), (32, 28), (160, 100), (290, 100)] {
                assert_eq!(at(x, y), panel, "zoomed, frame {frame}: inside at {x},{y}");
            }
            assert_eq!(at(160, 195), [0xff, 0, 0], "zoomed, frame {frame}: the clip from before the zoom still holds");
        }
        drawwith::set_choice(crate::settings::DrawWith::Gpu);
    }
}
