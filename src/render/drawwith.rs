//! "Draw with" while Glint runs: what should draw now, one answer for all its windows, and for
//! Automatic the thread that reads how busy the graphics card and the processor are. The rules
//! themselves are in drawpolicy.rs; render.rs moves each window when it next draws.
//!
//! The thread only exists after trouble (slow frames) and ends or sleeps as the rules say, so an
//! idle Glint uses nothing.
//!
//! For testing without a game, GLINT_TEST_LOAD names a text file that is read instead of the real
//! loads: "card processor [frame]", for example "99 20 80" (card 99 %, processor 20 %, and every
//! frame counted as 80 ms). "-" for a load that cannot be read. An empty or missing file: the real
//! figures.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::BOOL;
use windows::Win32::Foundation::{FILETIME, HWND, LPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetCompositionTimingInfo, DWM_TIMING_INFO};
use windows::Win32::Graphics::Gdi::{RedrawWindow, RDW_ALLCHILDREN, RDW_INVALIDATE};
use windows::Win32::System::Threading::{GetCurrentThreadId, GetSystemTimes};
use windows::Win32::UI::WindowsAndMessaging::EnumThreadWindows;

use crate::log;
use crate::render::drawpolicy::{Device, Load, Next, Policy, SAMPLE_EVERY};
use crate::settings::DrawWith;

struct Runtime {
    choice: DrawWith,
    policy: Policy,
}

static RUNTIME: Mutex<Option<Runtime>> = Mutex::new(None);
/// What the windows should draw with (read on every frame, so without the lock).
static PROCESSOR_WANTED: AtomicBool = AtomicBool::new(false);
static AUTOMATIC: AtomicBool = AtomicBool::new(false);
/// Goes up with every change of the choice: ends the thread of the choice before, and lets a
/// window that had to fall back to the processor try the card again.
static EPOCH: AtomicU32 = AtomicU32::new(0);
/// What the last frame was really drawn with (a card that cannot be used falls back).
static LAST_ON_PROCESSOR: AtomicBool = AtomicBool::new(false);

fn runtime() -> std::sync::MutexGuard<'static, Option<Runtime>> {
    RUNTIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Time for the rules: since the first time it was asked.
fn now() -> Duration {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed()
}

/// The setting's value from now on (at start, and whenever it changes): every window of this Glint
/// draws again, moving if it has to.
pub fn set_choice(choice: DrawWith) {
    {
        let mut rt = runtime();
        if rt.as_ref().is_some_and(|r| r.choice == choice) {
            return;
        }
        // Automatic starts on the card.
        *rt = Some(Runtime { choice, policy: Policy::new(Device::Card) });
        EPOCH.fetch_add(1, Ordering::SeqCst);
        AUTOMATIC.store(choice == DrawWith::Auto, Ordering::SeqCst);
        PROCESSOR_WANTED.store(choice == DrawWith::Cpu, Ordering::SeqCst);
    }
    // SAFETY: a plain query.
    redraw(unsafe { GetCurrentThreadId() });
}

/// What should draw now.
pub fn wanted() -> Device {
    if PROCESSOR_WANTED.load(Ordering::SeqCst) { Device::Processor } else { Device::Card }
}

pub fn epoch() -> u32 {
    EPOCH.load(Ordering::SeqCst)
}

/// Whether frames are to be timed.
pub fn automatic() -> bool {
    AUTOMATIC.load(Ordering::Relaxed)
}

/// What draws now, as Settings names it (System info).
pub fn drawing_now() -> &'static str {
    if LAST_ON_PROCESSOR.load(Ordering::Relaxed) { "Processor" } else { "Graphics card" }
}

/// A frame is on screen, drawn with `on`.
pub fn drew(on: Device) {
    LAST_ON_PROCESSOR.store(on == Device::Processor, Ordering::Relaxed);
}

/// Automatic: a frame took `took` to draw and hand to the screen.
pub fn frame(took: Duration) {
    let took = test_load().and_then(|t| t.1).unwrap_or(took);
    let mut rt = runtime();
    let Some(r) = rt.as_mut().filter(|r| r.choice == DrawWith::Auto) else { return };
    if r.policy.frame(now(), took) {
        let epoch = epoch();
        // SAFETY: a plain query. (Frames are drawn on the thread that has the windows.)
        let windows = unsafe { GetCurrentThreadId() };
        if !crate::shell::background("draw with: loads", move || watch(epoch, windows)) {
            r.policy = Policy::new(r.policy.device());
        }
    }
}

/// A frame the processor drew is on screen, and the one before was at `last`: the next may start
/// once the screen can show it. (The graphics card waits for that by itself; the processor would
/// draw several times as many frames as the screen shows, on every core.)
pub fn wait_for_screen(last: &mut Option<Instant>) {
    let refresh = refresh_time();
    if let Some(rest) = last.and_then(|l| refresh.checked_sub(l.elapsed())) {
        std::thread::sleep(rest);
    }
    *last = Some(Instant::now());
}

/// How long the screen shows one picture.
fn refresh_time() -> Duration {
    let mut info = DWM_TIMING_INFO { cbSize: std::mem::size_of::<DWM_TIMING_INFO>() as u32, ..Default::default() };
    // SAFETY: a valid out-struct with its size set; no window means the whole desktop.
    let rate = match unsafe { DwmGetCompositionTimingInfo(HWND::default(), &mut info) } {
        Ok(()) => info.rateRefresh,
        Err(_) => return refresh_of(0, 0),
    };
    refresh_of(rate.uiNumerator, rate.uiDenominator)
}

/// The same from the rate Windows gives (a fraction); 60 a second when it says nothing sensible.
fn refresh_of(pictures: u32, seconds: u32) -> Duration {
    let rate = f64::from(pictures) / f64::from(seconds);
    Duration::from_secs_f64(1.0 / if (20.0..=1000.0).contains(&rate) { rate } else { 60.0 })
}

/// The load thread: a sample every half second until the rules say to sleep or stop.
fn watch(started: u32, windows: u32) {
    let mut loads = Loads::open();
    log::line("draw with: watching the graphics card and the processor");
    loop {
        std::thread::sleep(SAMPLE_EVERY);
        let load = test_load().map_or_else(|| loads.read(), |t| t.0);
        let mut rt = runtime();
        let Some(r) = rt.as_mut().filter(|_| epoch() == started) else { return };
        match r.policy.sample(now(), load) {
            Next::Keep => {}
            Next::Move(to) => {
                r.policy.moved(to);
                PROCESSOR_WANTED.store(to == Device::Processor, Ordering::SeqCst);
                drop(rt);
                let percent = |v: Option<f32>| v.map_or_else(|| "unknown".to_string(), |v| format!("{v:.0} %"));
                log::line(&format!(
                    "draw with: moved to the {} (card {}, processor {})",
                    if to == Device::Processor { "processor" } else { "graphics card" },
                    percent(load.card),
                    percent(load.processor)
                ));
                redraw(windows);
            }
            Next::Sleep => {
                log::line("draw with: nothing drawn lately, watching sleeps until the next frame");
                return;
            }
            Next::Stop => {
                log::line("draw with: calm, watching stopped");
                return;
            }
        }
    }
}

/// Every window of the thread `windows` (and the windows inside them) draws again.
fn redraw(windows: u32) {
    unsafe extern "system" fn one(hwnd: HWND, _: LPARAM) -> BOOL {
        // SAFETY: asking for a repaint is allowed from any thread; a window just gone fails.
        unsafe {
            let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_ALLCHILDREN);
        }
        true.into()
    }
    // SAFETY: the callback above is valid for the whole call.
    unsafe {
        let _ = EnumThreadWindows(windows, Some(one), LPARAM(0));
    }
}

/// GLINT_TEST_LOAD (see the top of this file), read afresh each time.
fn test_load() -> Option<(Load, Option<Duration>)> {
    static PATH: OnceLock<Option<std::ffi::OsString>> = OnceLock::new();
    let path = PATH.get_or_init(|| std::env::var_os("GLINT_TEST_LOAD").filter(|p| !p.is_empty())).as_ref()?;
    parse_test_load(&std::fs::read_to_string(path).ok()?)
}

fn parse_test_load(text: &str) -> Option<(Load, Option<Duration>)> {
    let mut words = text.split_whitespace();
    let card = words.next()?.parse().ok();
    let processor = words.next()?.parse().ok();
    let frame = words.next().and_then(|w| w.parse().ok()).map(Duration::from_millis);
    Some((Load { card, processor }, frame))
}

// ---------------------------------------------------------------- the loads

// The performance counters (pdh.dll).
windows_core::link!("pdh.dll" "system" fn PdhOpenQueryW(source: *const u16, user: usize, query: *mut isize) -> u32);
windows_core::link!("pdh.dll" "system" fn PdhAddEnglishCounterW(query: isize, path: *const u16, user: usize, counter: *mut isize) -> u32);
windows_core::link!("pdh.dll" "system" fn PdhCollectQueryData(query: isize) -> u32);
windows_core::link!("pdh.dll" "system" fn PdhGetFormattedCounterArrayW(counter: isize, format: u32, size: *mut u32, count: *mut u32, items: *mut CounterItem) -> u32);
windows_core::link!("pdh.dll" "system" fn PdhCloseQuery(query: isize) -> u32);

const PDH_FMT_DOUBLE: u32 = 0x200;
const PDH_MORE_DATA: u32 = 0x8000_07D2;

/// PDH_FMT_COUNTERVALUE_ITEM_W with a double.
#[repr(C)]
#[derive(Clone, Copy)]
struct CounterItem {
    name: *const u16,
    status: u32,
    value: f64,
}

/// What the load thread reads with; dropped when it ends.
struct Loads {
    /// The query and its counter; None when the card's load cannot be read here.
    card: Option<(isize, isize)>,
    /// GetSystemTimes as last read: idle, kernel (which holds idle), user.
    times: Option<[u64; 3]>,
}

impl Loads {
    fn open() -> Loads {
        let path: Vec<u16> = "\\GPU Engine(*engtype_3D)\\Utilization Percentage".encode_utf16().chain(Some(0)).collect();
        let (mut query, mut counter) = (0isize, 0isize);
        // SAFETY: valid out-pointers and a NUL-ended path; the query is closed in `drop`, or here.
        let card = unsafe {
            if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
                None
            } else if PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) != 0 || PdhCollectQueryData(query) != 0 {
                // (The first collection: a percentage needs two.)
                PdhCloseQuery(query);
                None
            } else {
                Some((query, counter))
            }
        };
        Loads { card, times: system_times() }
    }

    fn read(&mut self) -> Load {
        let times = system_times();
        let processor = self.times.zip(times).and_then(|(a, b)| processor_load(a, b));
        self.times = times;
        Load { card: self.card.and_then(|(q, c)| card_load(q, c)), processor }
    }
}

impl Drop for Loads {
    fn drop(&mut self) {
        if let Some((query, _)) = self.card {
            // SAFETY: our own query, closed once.
            unsafe { PdhCloseQuery(query) };
        }
    }
}

/// The busiest 3D engine now, this process's own use left out.
fn card_load(query: isize, counter: isize) -> Option<f32> {
    // SAFETY: the buffer is as long as PDH asked for (and aligned for its items); the items and
    // the names they point to lie inside it and are read only while it lives.
    unsafe {
        if PdhCollectQueryData(query) != 0 {
            return None;
        }
        let (mut size, mut count) = (0u32, 0u32);
        let asked = PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, std::ptr::null_mut());
        if asked != PDH_MORE_DATA {
            return (asked == 0).then_some(0.0);
        }
        let mut buf = vec![0u64; (size as usize).div_ceil(8)];
        let items = buf.as_mut_ptr() as *mut CounterItem;
        if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, items) != 0 {
            return None;
        }
        let items = std::slice::from_raw_parts(items, count as usize);
        // (Status 0 or 1: the value is good.)
        let engines: Vec<(String, f64)> = items
            .iter()
            .filter(|i| i.status <= 1 && !i.name.is_null())
            .filter_map(|i| windows::core::PCWSTR(i.name).to_string().ok().map(|n| (n, i.value)))
            .collect();
        Some(busiest(engines.iter().map(|(n, v)| (n.as_str(), *v)), std::process::id()))
    }
}

/// Each process's use of each engine ("pid_1234_luid_..._phys_0_eng_0_engtype_3D"), summed per
/// engine without `own`'s; the highest sum.
fn busiest<'a>(uses: impl Iterator<Item = (&'a str, f64)>, own: u32) -> f32 {
    let mut engines: HashMap<&str, f64> = HashMap::new();
    for (name, percent) in uses {
        let Some((pid, engine)) = name.strip_prefix("pid_").and_then(|r| r.split_once('_')) else { continue };
        if pid.parse() != Ok(own) {
            *engines.entry(engine).or_default() += percent;
        }
    }
    engines.values().fold(0.0f64, |a, &b| a.max(b)).min(100.0) as f32
}

fn system_times() -> Option<[u64; 3]> {
    let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    // SAFETY: three valid out-structs.
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    Some([idle, kernel, user].map(|t| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)))
}

/// All processors together between two readings of [`system_times`], in percent.
fn processor_load(before: [u64; 3], after: [u64; 3]) -> Option<f32> {
    let [idle, kernel, user] = [0, 1, 2].map(|i| after[i].saturating_sub(before[i]));
    let all = kernel + user;
    (all > 0).then(|| (all.saturating_sub(idle) as f64 / all as f64 * 100.0) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_busiest_engine_counts_without_our_own_use() {
        let uses = [
            ("pid_10_luid_0x0_0x1_phys_0_eng_0_engtype_3D", 40.0),
            ("pid_11_luid_0x0_0x1_phys_0_eng_0_engtype_3D", 30.0),
            ("pid_7_luid_0x0_0x1_phys_0_eng_0_engtype_3D", 25.0),
            ("pid_12_luid_0x0_0x2_phys_0_eng_0_engtype_3D", 60.0),
            ("something else", 99.0),
        ];
        assert_eq!(busiest(uses.into_iter(), 7), 70.0);
        assert_eq!(busiest(uses.into_iter(), 0), 95.0);
        assert_eq!(busiest([].into_iter(), 7), 0.0);
        assert_eq!(busiest([(uses[3].0, 80.0), (uses[3].0, 80.0)].into_iter(), 7), 100.0);
    }

    #[test]
    fn a_frame_lasts_as_long_as_the_screen_shows_it() {
        assert_eq!(refresh_of(100, 1), Duration::from_millis(10));
        assert_eq!(refresh_of(180_000, 1000).as_micros(), 5555);
        for (n, d) in [(0, 0), (1, 1), (60, 0), (5000, 1)] {
            assert_eq!(refresh_of(n, d).as_micros(), 16666, "{n}/{d}");
        }
        // a frame long after the last one doesn't wait, the next one does
        let mut last = Instant::now().checked_sub(Duration::from_secs(1));
        let start = Instant::now();
        wait_for_screen(&mut last);
        let first = start.elapsed();
        wait_for_screen(&mut last);
        assert!(start.elapsed() - first >= refresh_time() / 2 && first < Duration::from_millis(500));
    }

    #[test]
    fn processor_load_is_the_part_not_idle() {
        assert_eq!(processor_load([0, 0, 0], [50, 80, 20]), Some(50.0));
        assert_eq!(processor_load([5, 5, 5], [5, 5, 5]), None);
    }

    #[test]
    fn the_test_file_gives_loads_and_a_frame_time() {
        let (load, frame) = parse_test_load("99 20 80\r\n").unwrap();
        assert_eq!((load.card, load.processor, frame), (Some(99.0), Some(20.0), Some(Duration::from_millis(80))));
        let (load, frame) = parse_test_load("- 5").unwrap();
        assert_eq!((load.card, load.processor, frame), (None, Some(5.0), None));
        assert!(parse_test_load("").is_none() && parse_test_load("99").is_none());
    }
}
