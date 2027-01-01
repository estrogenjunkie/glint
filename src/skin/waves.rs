//! A skin's waves (`waves`): two silk ribbons of thin wavy lines across the window, with a soft
//! glow along them and small sparkles, over the background and the wallpaper and under the bars
//! and panels (window.rs paints them first).
//!
//! Moving waves drift slowly only while Glint is the app in front, the window isn't minimised and
//! Windows' animations are on (Settings > Accessibility > Visual effects); otherwise they stay
//! where they are and nothing is drawn again for them. While moving, the window is painted 60
//! times a second.

use std::cell::{Cell, RefCell};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::InvalidateRect;

use crate::render::Renderer;
use crate::theme::{Color, WaveMode, Waves};
use crate::ui::{Point, Rect};

/// How long between two frames while the waves move: 60 a second.
const FRAME: Duration = Duration::from_nanos(16_666_667);

/// The height the shapes below were made for: the waves grow and shrink with the window's height.
const MADE_FOR: f32 = 926.0;
/// Space between a line's points, in the shape's own units: the curves are so gentle that the
/// straight pieces between them stay within a tenth of a pixel of them.
const STEP: f32 = 12.0;

thread_local! {
    /// How far the waves have drifted (seconds of moving), and when that was last brought forward
    /// (the window's clock; None: not moving last frame).
    static DRIFT: Cell<(f64, Option<f64>)> = const { Cell::new((0.0, None)) };
}

thread_local! {
    /// The thread that wakes the window for the next frame (a window timer is too coarse for 60 a
    /// second), and when the last frame asked for is due.
    static WAKER: RefCell<Option<Sender<(isize, Instant)>>> = const { RefCell::new(None) };
    static DUE: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// When the frame after the one due at `last` is due, asked at `now`. None: that one is still to
/// come. A frame that came a little late doesn't move the ones after it; after a pause they start
/// afresh.
fn next_due(last: Option<Instant>, now: Instant) -> Option<Instant> {
    match last {
        Some(last) if last > now => None,
        Some(last) if now - last < FRAME * 2 => Some(last + FRAME),
        _ => Some(now + FRAME),
    }
}

/// Paints `hwnd` again when the waves' next frame is due: once, so nothing runs on when the window
/// isn't painted any more. Called at the end of every frame while the waves move.
pub fn ask_next_frame(hwnd: HWND) {
    let Some(due) = next_due(DUE.get(), Instant::now()) else { return };
    DUE.set(Some(due));
    WAKER.with(|w| {
        let mut w = w.borrow_mut();
        let ask = (hwnd.0 as isize, due);
        if w.as_ref().is_some_and(|tx| tx.send(ask).is_ok()) {
            return;
        }
        let (tx, rx) = channel();
        let _ = tx.send(ask);
        *w = std::thread::Builder::new().name("wave frames".into()).stack_size(64 * 1024).spawn(move || wake(rx)).is_ok().then_some(tx);
    });
}

/// The waking thread: waits until each frame asked for is due, then marks its window for painting
/// (which stays on the window's own thread). Between them it sleeps.
fn wake(rx: Receiver<(isize, Instant)>) {
    let timer = crate::preview::video::FineTimer::new();
    for (hwnd, due) in rx {
        let wait = due.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            timer.wait(wait);
        }
        // SAFETY: only asks for a repaint, allowed from any thread; a window that's gone is refused.
        unsafe {
            let _ = InvalidateRect(Some(HWND(hwnd as *mut _)), None, false);
        }
    }
}

/// Brings the drift forward to `now` (the window's clock, seconds) when `moving`, and gives it.
/// A gap (Glint behind another app, a slow frame) doesn't jump: at most a tenth of a second counts.
pub fn advance(now: f64, moving: bool) -> f32 {
    DRIFT.with(|d| {
        let (mut t, last) = d.get();
        if moving {
            if let Some(last) = last {
                t += (now - last).clamp(0.0, 0.1);
            }
            d.set((t, Some(now)));
        } else {
            d.set((t, None));
        }
        t as f32
    })
}

/// Whether skin `w` has waves that should move now: they're `moving`, Glint is in front, and
/// Windows' animations are on.
pub fn moving(w: &Waves, in_front: bool) -> bool {
    w.mode == WaveMode::Moving && in_front && crate::kit::animations_on()
}

/// How far the waves have drifted, as the main window last drew them (Settings draws them the same).
pub fn drift() -> f32 {
    DRIFT.with(|d| d.get().0 as f32)
}

/// One ribbon: where it lies (as a part of the height), how far it swings, its start, how many
/// lines, how strong, how far its lines spread apart, and how fast it drifts.
struct Ribbon {
    at: f32,
    swing: f32,
    start: f32,
    lines: usize,
    strength: f32,
    spread: f32,
    speed: f32,
}

const RIBBONS: [Ribbon; 2] = [
    Ribbon { at: 0.56, swing: 70.0, start: 0.3, lines: 60, strength: 1.0, spread: 110.0, speed: 0.22 },
    Ribbon { at: 0.62, swing: 55.0, start: 2.1, lines: 40, strength: 0.7, spread: 80.0, speed: -0.17 },
];

/// The height of line `t` (0 to 1 across the ribbon) at `x` (in the shape's own units), `drift`
/// seconds in.
fn height(r: &Ribbon, x: f32, t: f32, drift: f32) -> f32 {
    let ph = r.start + drift * r.speed;
    let breathe = drift * 0.13;
    r.at * MADE_FOR
        + r.swing * (x * 0.0042 + ph + t * 1.3).sin()
        + r.swing * 0.55 * (x * 0.0091 + ph * 1.7 - t * 2.1).sin()
        + r.spread * (t - 0.5) * (x * 0.003 + t * 3.0 + ph + breathe).sin()
}

thread_local! {
    static MASK: RefCell<Mask> = const { RefCell::new(Mask { clear: Vec::new(), strength: Vec::new() }) };
}

/// Lets go of the memory the waves are drawn in (a skin without them is in use).
pub fn forget(r: &mut Renderer) {
    MASK.with(|m| {
        if m.borrow().strength.capacity() > 0 {
            *m.borrow_mut() = Mask { clear: Vec::new(), strength: Vec::new() };
            r.drop_masks();
        }
    });
}

/// A line to draw, in pixels: its heights, one every step across, how strong it is (0 to 1) and how
/// thick.
struct Line {
    ys: Vec<f32>,
    strength: f32,
    thick: f32,
}

/// The side of the squares the glow is worked out in, in pixels.
const GLOW_SIZE: f32 = 3.0;

/// How strong the lines are in each pixel of the rows they're in.
struct Mask {
    /// How much still shows through, 65535 for all of it.
    clear: Vec<u16>,
    /// The rest, 0 to 255.
    strength: Vec<u8>,
}

impl Mask {
    /// Draws `lines` (their heights at `x0`, `x0 + step`...) over each other in a picture `width` x
    /// `height`. Gives the first row they're in and how many rows there are (None: none of them
    /// shows).
    fn draw(&mut self, lines: &[Line], x0: f32, step: f32, width: usize, height: usize) -> Option<(usize, usize)> {
        // (A line reaches half its thickness up and down, a steep one more.)
        let (low, high) = lines.iter().flat_map(|l| l.ys.iter().map(|y| (y - l.thick, y + l.thick))).fold((f32::MAX, f32::MIN), |(a, b), (y0, y1)| (a.min(y0), b.max(y1)));
        let top = (low - 2.0).max(0.0) as usize;
        let bottom = ((high + 2.0).max(0.0) as usize).min(height);
        if width == 0 || bottom <= top || step <= 0.0 {
            return None;
        }
        let rows = bottom - top;
        self.clear.clear();
        self.clear.resize(width * rows, u16::MAX);
        for Line { ys, strength, thick } in lines {
            let a = strength.clamp(0.0, 1.0) * 65535.0;
            for (n, pair) in ys.windows(2).enumerate() {
                let from = x0 + n as f32 * step;
                let slope = (pair[1] - pair[0]) / step;
                let half = thick * (1.0 + slope * slope).sqrt() / 2.0;
                // The pixels whose middle is on this piece.
                let first = (from - 0.5).ceil().max(0.0) as usize;
                let last = ((from + step - 0.5).ceil().max(0.0) as usize).min(width);
                let start = pair[0] - slope * (from - 0.5) - top as f32;
                for x in first..last {
                    let y = start + slope * x as f32;
                    // (Nothing above the first row: a line up there covers less than none of it.)
                    let (y0, y1) = ((y - half).max(0.0), y + half);
                    let mut row = y0 as usize;
                    let mut edge = row as f32;
                    while edge < y1 && row < rows {
                        // As much of the pixel as the line covers.
                        let part = y1.min(edge + 1.0) - y0.max(edge);
                        let at = &mut self.clear[row * width + x];
                        *at = ((*at as u32 * (65535 - (a * part) as u32)) >> 16) as u16;
                        row += 1;
                        edge += 1.0;
                    }
                }
            }
        }
        self.strength.clear();
        self.strength.extend(self.clear.iter().map(|c| 255 - (c >> 8) as u8));
        Some((top, rows))
    }
}

/// Draws skin `w`'s waves over `area` (the whole window), `drift` seconds in.
pub fn paint(r: &mut Renderer, w: &Waves, area: Rect, drift: f32) {
    if w.mode == WaveMode::None || area.w <= 0.0 || area.h <= 0.0 {
        return;
    }
    let s = area.h / MADE_FOR;
    let step = STEP * s;
    let xs: Vec<f32> = {
        let n = (area.w / step).ceil() as usize + 2;
        (0..=n).map(|i| area.x - step + i as f32 * step).collect()
    };
    // All of it is worked out here, pixel by pixel: shapes this long take Direct2D several times as
    // long.
    let px = r.scale();
    let (across, down) = ((area.right() * px).round(), (area.bottom() * px).round());
    let mut draw = |place: usize, lines: &[Line], size: f32, color: Color| {
        MASK.with(|m| {
            let mut m = m.borrow_mut();
            let (w, h) = ((across / size).ceil() as usize, (down / size).ceil() as usize);
            if let Some((top, rows)) = m.draw(lines, xs[0] * px / size, step * px / size, w, h) {
                r.fill_mask(place, &m.strength, w as u32, rows as u32, top as u32, size as u32, color.with_alpha(1.0));
            }
        });
    };
    let heights = |rb: &Ribbon, t: f32, size: f32| -> Vec<f32> { xs.iter().map(|&x| (area.y + s * height(rb, (x - area.x) / s, t, drift)) * px / size).collect() };
    // The glow: wide soft strokes along each ribbon's middle, laid over each other (in squares of
    // 3 x 3 pixels: it has no detail to lose).
    if w.glow.a > 0.0 {
        let strokes = |rb: &Ribbon| [150.0, 95.0, 55.0, 24.0].map(|wide| Line { ys: heights(rb, 0.5, GLOW_SIZE), strength: w.glow.a * rb.strength * 0.28, thick: wide * s * px / GLOW_SIZE });
        draw(0, &RIBBONS.iter().flat_map(strokes).collect::<Vec<_>>(), GLOW_SIZE, w.glow);
    }
    // The lines: brightest in the ribbon's middle, fading at its edges.
    let mut lines: Vec<Line> = Vec::with_capacity(RIBBONS.iter().map(|rb| rb.lines).sum());
    for rb in &RIBBONS {
        for i in 0..rb.lines {
            let t = i as f32 / rb.lines as f32;
            let a = w.line.a * rb.strength * (0.4 + 0.6 * (t * std::f32::consts::PI).sin());
            lines.push(Line { ys: heights(rb, t, 1.0), strength: a, thick: px });
        }
    }
    draw(1, &lines, 1.0, w.line);
    // Sparkles in the middle band: each drifts slowly sideways and twinkles.
    let mut seed: u32 = 7;
    let mut next = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / (1u32 << 24) as f32
    };
    let spark = if w.line.lightness() > 0.5 { Color::hex(0xffffff) } else { w.line.with_alpha(1.0) };
    for _ in 0..70 {
        let (fx, fy, size, bright, speed, phase) = (next(), next(), next(), next(), next(), next());
        let x = area.x + ((fx * area.w + drift * (4.0 + speed * 10.0) * s) % area.w);
        let y = area.y + area.h * (0.35 + fy * 0.5);
        let twinkle = 0.65 + 0.35 * (drift * (0.6 + speed) + phase * 6.283).sin();
        let a = (0.3 + bright * 0.5) * twinkle * (w.line.a / 0.22).min(1.0).max(0.45);
        let rad = (size * 1.4 + 0.3) * s;
        r.fill_ellipse(Point::new(x, y), rad * 3.0, rad * 3.0, spark.with_alpha(a * 0.12));
        r.fill_ellipse(Point::new(x, y), rad, rad, spark.with_alpha(a));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_as_strong_as_they_cover() {
        let mut m = Mask { clear: Vec::new(), strength: Vec::new() };
        let line = |ys: &[f32], strength: f32, thick: f32| Line { ys: ys.to_vec(), strength, thick };
        let at = |m: &Mask, width: usize, top: usize, x: usize, y: usize| m.strength[(y - top) * width + x];
        // Level, over the whole of row 10: only that row, at its strength.
        let (top, rows) = m.draw(&[line(&[10.5; 5], 0.5, 1.0)], -10.0, 10.0, 20, 40).unwrap();
        assert_eq!(m.strength.len(), 20 * rows);
        for x in 0..20 {
            assert!((126..=129).contains(&at(&m, 20, top, x, 10)), "{x}");
            assert!(at(&m, 20, top, x, 9) <= 1 && at(&m, 20, top, x, 11) <= 1);
        }
        // Between two rows: half on each. Two lines over each other: 1 - 0.5 x 0.5.
        let (top, _) = m.draw(&[line(&[11.0; 5], 0.5, 1.0)], -10.0, 10.0, 20, 40).unwrap();
        assert!((62..=66).contains(&at(&m, 20, top, 5, 10)) && (62..=66).contains(&at(&m, 20, top, 5, 11)));
        let twice = || line(&[10.5; 5], 0.5, 1.0);
        let (top, _) = m.draw(&[twice(), twice()], -10.0, 10.0, 20, 40).unwrap();
        assert!((189..=193).contains(&at(&m, 20, top, 5, 10)));
        // Partly or wholly outside, or nowhere: never past the ends.
        assert!(m.draw(&[line(&[-3.0, 50.0, -3.0, 50.0], 1.0, 1.5)], -10.0, 10.0, 20, 40).is_some());
        assert!(m.draw(&[line(&[-50.0; 5], 1.0, 1.0)], -10.0, 10.0, 20, 40).is_none());
        assert!(m.draw(&[line(&[90.0; 5], 1.0, 1.0)], -10.0, 10.0, 20, 40).is_none());
        assert!(m.draw(&[], 0.0, 10.0, 20, 40).is_none());
        assert!(m.draw(&[line(&[5.0; 5], 1.0, 1.0)], 0.0, 10.0, 0, 0).is_none());
    }

    /// How long the lines take in a full ultrawide window (run by hand, with --release).
    #[test]
    #[ignore]
    fn timing_of_a_wide_window() {
        let s = 1392.0 / MADE_FOR;
        let step = STEP * s;
        let n = (3440.0 / step) as usize + 3;
        let mut m = Mask { clear: Vec::new(), strength: Vec::new() };
        for _ in 0..5 {
            let t0 = Instant::now();
            let lines: Vec<Line> =
                RIBBONS.iter().flat_map(|rb| (0..rb.lines).map(move |i| Line { ys: (0..n).map(|k| s * height(rb, (k as f32 - 1.0) * STEP, i as f32 / rb.lines as f32, 3.0)).collect(), strength: 0.1, thick: 1.0 })).collect();
            let t1 = Instant::now();
            let got = m.draw(&lines, -step, step, 3440, 1392);
            println!("heights {:?}, drawing {:?}, rows {got:?}", t1 - t0, t1.elapsed());
        }
    }

    #[test]
    fn frames_keep_to_60_a_second() {
        let start = Instant::now();
        let first = next_due(None, start).unwrap();
        assert_eq!(first, start + FRAME);
        // Painted again before it's due (the mouse moved): the same frame is still to come.
        assert_eq!(next_due(Some(first), start + FRAME / 2), None);
        // Each painted some milliseconds late: a second still has 60.
        let (mut due, mut frames) = (first, 1);
        while due < start + Duration::from_secs(1) {
            due = next_due(Some(due), due + Duration::from_millis(5)).unwrap();
            frames += 1;
        }
        assert_eq!(frames, 60);
        // After a pause: from now on, not all the frames missed at once.
        let later = due + Duration::from_secs(60);
        assert_eq!(next_due(Some(due), later), Some(later + FRAME));
    }
}
