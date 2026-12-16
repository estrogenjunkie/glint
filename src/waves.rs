//! A skin's waves (`waves`): two silk ribbons of thin wavy lines across the window, with a soft
//! glow along them and small sparkles, over the background and the wallpaper and under the bars
//! and panels (window.rs paints them first).
//!
//! Moving waves drift slowly only while Glint is the app in front, the window isn't minimised and
//! Windows' animations are on (Settings > Accessibility > Visual effects); otherwise they stay
//! where they are and nothing is drawn again for them. While moving, the window is painted about
//! 30 times a second.

use std::cell::Cell;

use crate::render::Renderer;
use crate::theme::{Color, WaveMode, Waves};
use crate::ui::{Point, Rect};

/// How long between two frames while the waves move, in milliseconds.
pub const FRAME_MS: u32 = 33;

/// The height the shapes below were made for: the waves grow and shrink with the window's height.
const MADE_FOR: f32 = 926.0;
/// Space between a line's points, in DIPs.
const STEP: f32 = 6.0;

thread_local! {
    /// How far the waves have drifted (seconds of moving), and when that was last brought forward
    /// (the window's clock; None: not moving last frame).
    static DRIFT: Cell<(f64, Option<f64>)> = const { Cell::new((0.0, None)) };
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

/// Draws skin `w`'s waves over `area` (the whole window), `drift` seconds in.
pub fn paint(r: &mut Renderer, w: &Waves, area: Rect, drift: f32) {
    if w.mode == WaveMode::None || area.w <= 0.0 || area.h <= 0.0 {
        return;
    }
    let s = area.h / MADE_FOR;
    let xs: Vec<f32> = {
        let n = (area.w / STEP).ceil() as usize + 2;
        (0..=n).map(|i| area.x - STEP + i as f32 * STEP).collect()
    };
    let line_at = |rb: &Ribbon, t: f32| -> Vec<Point> {
        xs.iter().map(|&x| Point::new(x, area.y + s * height(rb, (x - area.x) / s, t, drift))).collect()
    };
    // The glow: wide soft strokes along each ribbon's middle, laid over each other.
    if w.glow.a > 0.0 {
        for rb in &RIBBONS {
            let mid = line_at(rb, 0.5);
            for width in [150.0, 95.0, 55.0, 24.0] {
                r.polyline(&mid, width * s, w.glow.with_alpha(w.glow.a * rb.strength * 0.28));
            }
        }
    }
    // The lines: brightest in the ribbon's middle, fading at its edges.
    for rb in &RIBBONS {
        for i in 0..rb.lines {
            let t = i as f32 / rb.lines as f32;
            let a = w.line.a * rb.strength * (0.4 + 0.6 * (t * std::f32::consts::PI).sin());
            r.polyline(&line_at(rb, t), 1.0, w.line.with_alpha(a));
        }
    }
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
