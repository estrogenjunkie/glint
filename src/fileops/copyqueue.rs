//! The copy queue: big copies and moves run one after another instead of all at once (which only
//! makes each of them slower), in a small list at the bottom right of the window with
//! each one's speed and time left, and Pause and Cancel - like a browser's downloads.
//!
//! A copy or move between drives joins the queue (fileops.rs, `transfer`) and waits on its own
//! thread until it is first; so do Extract and Compress (fileops.rs, archive.rs). A move on the
//! same drive never waits: it's only a rename on the disk. Deleting for good shows in the list too,
//! but takes no turn.
//! While it runs, the copy engine's progress reports (fileops.rs, the sink) come here: they say how
//! far it is, Pause holds the copy right there, and Cancel stops it.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::render::{Align, Renderer, TextStyle};
use crate::theme::Theme;
use crate::ui::{Point, Rect};

/// One copy or move in the queue.
pub struct Task {
    pub id: u64,
    /// "Copying 3 items to Photos".
    pub label: String,
    /// It takes no turn: it runs at once, whatever else does ([`Ticket::join_beside`]).
    beside: bool,
    /// How many bytes it copies (0 until known).
    total: AtomicU64,
    /// How far it is, in millionths (from the copy engine's reports).
    done_ppm: AtomicU64,
    /// Where the reports of its present part start from ([`rest_follows`]).
    floor_ppm: AtomicU64,
    paused: AtomicBool,
    cancelled: AtomicBool,
    /// Its size is being counted ([`Ticket::counting`]): the list says so instead of "Waiting".
    counting: AtomicBool,
    /// When it started running (None while it waits), and how long it has been paused so far.
    timing: Mutex<(Option<Instant>, Duration, Option<Instant>)>,
}

impl Task {
    /// Pauses it, or lets it carry on. The time it was paused is counted here, once: a copy with
    /// several files at once is held in several threads.
    fn pause(&self, on: bool) {
        self.paused.store(on, Ordering::SeqCst);
        let mut timing = self.timing.lock().unwrap_or_else(|e| e.into_inner());
        if on {
            timing.2.get_or_insert_with(Instant::now);
        } else if let (Some(at), Some(started)) = (timing.2.take(), timing.0) {
            // (Paused while it still waited: only the part since its turn came.)
            timing.1 += at.max(started).elapsed();
        }
    }
}

/// What the list shows of a task.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub id: u64,
    pub label: String,
    pub running: bool,
    pub paused: bool,
    /// 0.0 to 1.0, when known.
    pub fraction: Option<f64>,
    /// "12 MB/s · 2 min left", "Waiting", "Paused".
    pub detail: String,
}

struct Queue {
    tasks: Vec<Arc<Task>>,
    next_id: u64,
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue { tasks: Vec::new(), next_id: 1 });
static TURN: Condvar = Condvar::new();
/// Tells the window something changed (it reads `shown` when it paints).
static WAKE: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

thread_local! {
    /// The task this thread is running (the copy engine reports on the job's own thread).
    static CURRENT: std::cell::RefCell<Option<Arc<Task>>> = const { std::cell::RefCell::new(None) };
}

/// How the window is told to paint again (set once, when it exists).
pub fn set_wake(f: impl Fn() + Send + Sync + 'static) {
    let _ = WAKE.set(Box::new(f));
}

fn wake() {
    if let Some(w) = WAKE.get() {
        w();
    }
}

fn lock() -> std::sync::MutexGuard<'static, Queue> {
    QUEUE.lock().unwrap_or_else(|e| e.into_inner())
}

/// A place in the queue. Dropping it leaves the queue (and lets the next one start).
pub struct Ticket(Arc<Task>);

impl Ticket {
    /// Joins the end of the queue (it shows in the list at once).
    pub fn join(label: String) -> Ticket {
        Ticket::add(label, false)
    }

    /// Shows in the list like the others, but neither waits for them nor keeps them waiting
    /// (deleting for good: a long copy before it is no reason to hold it up).
    pub fn join_beside(label: String) -> Ticket {
        Ticket::add(label, true)
    }

    fn add(label: String, beside: bool) -> Ticket {
        let mut q = lock();
        let id = q.next_id;
        q.next_id += 1;
        let task = Arc::new(Task {
            id,
            label,
            beside,
            total: AtomicU64::new(0),
            done_ppm: AtomicU64::new(0),
            floor_ppm: AtomicU64::new(0),
            paused: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            counting: AtomicBool::new(false),
            timing: Mutex::new((None, Duration::ZERO, None)),
        });
        // (First in the list: past the few rows it shows, it only says how many are waiting.)
        let at = if beside { 0 } else { q.tasks.len() };
        q.tasks.insert(at, task.clone());
        drop(q);
        // (Hidden in the background, Glint leaves efficiency mode while it works.)
        crate::shell::work_changed();
        wake();
        Ticket(task)
    }

    /// How many bytes it will copy, once counted (for its speed). Counting is over then.
    pub fn set_total(&self, bytes: u64) {
        self.0.total.store(bytes, Ordering::SeqCst);
        self.0.counting.store(false, Ordering::SeqCst);
        wake();
    }

    /// Its size is being counted (a folder of 200,000 files, or on a network drive, takes a
    /// while): the list says "Counting…" until [`Ticket::set_total`].
    pub fn counting(&self) {
        self.0.counting.store(true, Ordering::SeqCst);
        wake();
    }

    /// Set once CANCEL is clicked (so counting its size can stop too).
    pub fn cancel_flag(&self) -> &AtomicBool {
        &self.0.cancelled
    }

    /// Waits until it is first in the queue (one beside the queue doesn't wait). False: it was cancelled while it waited.
    pub fn wait_turn(&self) -> bool {
        let mut q = lock();
        loop {
            if self.0.cancelled.load(Ordering::SeqCst) {
                return false;
            }
            if self.0.beside || q.tasks.iter().find(|t| !t.beside).is_some_and(|t| t.id == self.0.id) {
                break;
            }
            q = TURN.wait_timeout(q, Duration::from_millis(500)).map(|(g, _)| g).unwrap_or_else(|e| e.into_inner().0);
        }
        drop(q);
        self.0.timing.lock().unwrap_or_else(|e| e.into_inner()).0 = Some(Instant::now());
        CURRENT.with(|c| *c.borrow_mut() = Some(self.0.clone()));
        wake();
        true
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        CURRENT.with(|c| {
            if c.borrow().as_ref().is_some_and(|t| t.id == self.0.id) {
                *c.borrow_mut() = None;
            }
        });
        lock().tasks.retain(|t| t.id != self.0.id);
        TURN.notify_all();
        crate::shell::work_changed();
        wake();
    }
}

/// The task this thread works on, for threads that help it (archive.rs packs a zip's files on
/// several cores): they report to it and hold while it's paused.
#[derive(Clone)]
pub struct Share(Option<Arc<Task>>);

/// This thread's task, to hand to helper threads ([`Share::enter`]).
pub fn share() -> Share {
    Share(CURRENT.with(|c| c.borrow().clone()))
}

impl Share {
    /// The calling (helper) thread works on this task from now on.
    pub fn enter(&self) {
        CURRENT.with(|c| *c.borrow_mut() = self.0.clone());
    }
}

/// The copy engine's (or archive.rs's) report on this thread's task: `so_far` of `total` work
/// done. Holds the copy while it's paused. False: it was cancelled (the engine is told to stop).
pub fn progress(total: u32, so_far: u32) -> bool {
    let Some(task) = CURRENT.with(|c| c.borrow().clone()) else { return true };
    if total > 0 {
        let floor = task.floor_ppm.load(Ordering::SeqCst);
        let ppm = floor + (so_far as u64 * (1_000_000 - floor) / total as u64).min(1_000_000 - floor);
        let before = task.done_ppm.swap(ppm, Ordering::SeqCst);
        // (About four repaints a second at most: the window repaints the list when it's woken.)
        if ppm / 2_500 != before / 2_500 {
            wake();
        }
    }
    still_on(&task)
}

/// Another part of this thread's task starts, whose reports count from nothing again (Windows' copy
/// engine does what the fast way left): the bar goes on from where it is.
pub fn rest_follows() {
    CURRENT.with(|c| {
        if let Some(task) = c.borrow().as_ref() {
            task.floor_ppm.store(task.done_ppm.load(Ordering::SeqCst), Ordering::SeqCst);
        }
    });
}

/// Whether this thread's task is paused now ([`progress`] would hold it).
pub fn is_paused() -> bool {
    CURRENT.with(|c| c.borrow().as_ref().is_some_and(|t| t.paused.load(Ordering::SeqCst) && !t.cancelled.load(Ordering::SeqCst)))
}

/// Between items: holds the copy while it's paused. False: cancelled.
pub fn between_items() -> bool {
    match CURRENT.with(|c| c.borrow().clone()) {
        Some(task) => still_on(&task),
        None => true,
    }
}

fn still_on(task: &Task) -> bool {
    if task.paused.load(Ordering::SeqCst) && !task.cancelled.load(Ordering::SeqCst) {
        while task.paused.load(Ordering::SeqCst) && !task.cancelled.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    !task.cancelled.load(Ordering::SeqCst)
}

/// Pause or carry on (the list's PAUSE / RESUME).
pub fn toggle_pause(id: u64) {
    if let Some(t) = lock().tasks.iter().find(|t| t.id == id) {
        t.pause(!t.paused.load(Ordering::SeqCst));
    }
    wake();
}

/// Stop it (the list's CANCEL): a waiting one leaves the queue, a running one stops.
pub fn cancel(id: u64) {
    if let Some(t) = lock().tasks.iter().find(|t| t.id == id) {
        t.cancelled.store(true, Ordering::SeqCst);
    }
    TURN.notify_all();
    wake();
}

/// Glint is closing: nothing stays paused (the copies finish with no list to resume them from).
pub fn resume_all() {
    for t in &lock().tasks {
        t.pause(false);
    }
}

/// Whether anything is in the queue.
pub fn busy() -> bool {
    !lock().tasks.is_empty()
}

/// What the status bar says when closing Glint is held back while copies run.
pub const CLOSE_HELD: &str = "Copies are still running. Close again to close anyway: they then finish with nothing on screen to follow or stop them.";

/// How long after that note a second close goes through.
const CLOSE_AGAIN: Duration = Duration::from_secs(10);

/// When closing was last held back ([`hold_close`]).
static CLOSE_WARNED: Mutex<Option<Instant>> = Mutex::new(None);

/// A person is closing the window: true while copies are still queued and they haven't just been
/// told so (the window then says [`CLOSE_HELD`] instead of closing). Queued copies run without
/// Windows' own progress window, so once Glint's window is gone nothing shows them, and nothing
/// can pause or cancel them. A second close within CLOSE_AGAIN goes through.
pub fn hold_close() -> bool {
    let mut warned = CLOSE_WARNED.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    let hold = should_hold_close(busy(), *warned, now);
    if hold {
        *warned = Some(now);
    }
    hold
}

fn should_hold_close(busy: bool, warned: Option<Instant>, now: Instant) -> bool {
    busy && warned.is_none_or(|w| now.saturating_duration_since(w) > CLOSE_AGAIN)
}

/// What the list shows, first (running) to last.
pub fn shown() -> Vec<Shown> {
    let q = lock();
    q.tasks
        .iter()
        .map(|t| {
            let (started, paused_for, paused_at) = *t.timing.lock().unwrap_or_else(|e| e.into_inner());
            let running = started.is_some();
            let paused = t.paused.load(Ordering::SeqCst);
            let ppm = t.done_ppm.load(Ordering::SeqCst);
            let fraction = (running && ppm > 0).then_some(ppm as f64 / 1_000_000.0);
            let detail = if t.cancelled.load(Ordering::SeqCst) {
                "Stopping\u{2026}".to_string()
            } else if paused {
                "Paused".to_string()
            } else if t.counting.load(Ordering::SeqCst) {
                "Counting\u{2026}".to_string()
            } else if !running {
                "Waiting".to_string()
            } else {
                let paused_now = paused_at.map(|a| started.map_or(a, |s| a.max(s)).elapsed()).unwrap_or_default();
                let secs = started.map(|s| s.elapsed().saturating_sub(paused_for + paused_now).as_secs_f64()).unwrap_or(0.0);
                speed_and_left(t.total.load(Ordering::SeqCst), fraction.unwrap_or(0.0), secs)
            };
            Shown { id: t.id, label: t.label.clone(), running, paused, fraction, detail }
        })
        .collect()
}

/// "12.5 MB/s · 2 min left", from what's done after `secs` seconds of copying.
fn speed_and_left(total: u64, fraction: f64, secs: f64) -> String {
    if secs < 1.0 || fraction <= 0.0 {
        return "Starting\u{2026}".to_string();
    }
    let left = secs * (1.0 - fraction) / fraction;
    let left = match left.round() as u64 {
        s if s < 60 => format!("{s} sec left"),
        s if s < 3600 => format!("{} min left", s.div_ceil(60)),
        s => format!("{} h {} min left", s / 3600, (s % 3600) / 60),
    };
    if total == 0 {
        return left;
    }
    let per_sec = (total as f64 * fraction / secs) as u64;
    format!("{}/s \u{00b7} {left}", crate::folder::format_size(per_sec))
}

// ---------------------------------------------------------------- its list in the window

// The copy queue's list (copyqueue.rs): a small panel at the bottom right of the file list while
// copies are waiting or running. Each copy has a line saying what it is, a bar for how far it is,
// its speed and time left (or "Waiting"), and PAUSE / RESUME and CANCEL. It goes away by itself
// when the last copy is done.

const WIDTH: f32 = 380.0;
const ROW_H: f32 = 62.0;
const PAD: f32 = 12.0;
const MARGIN: f32 = 14.0;
const BUTTON_W: f32 = 72.0;
const BUTTON_H: f32 = 22.0;
/// Copies shown at most; the others are counted on one line under them.
const MAX_ROWS: usize = 4;
const MORE_H: f32 = 24.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Button {
    Pause(u64),
    Cancel(u64),
}

#[derive(Default)]
pub struct QueueBox {
    panel: Rect,
    buttons: Vec<(Button, Rect)>,
    hover: Option<Button>,
    /// It was on screen at the last paint (so the window paints once more when it goes).
    pub shown: bool,
}

impl QueueBox {
    /// Draws the list at the bottom right of `area` (the file list), if anything is queued.
    pub fn paint(&mut self, r: &mut Renderer, theme: &Theme, area: Rect) {
        let tasks = shown();
        self.buttons.clear();
        self.shown = !tasks.is_empty();
        if tasks.is_empty() {
            self.panel = Rect::default();
            return;
        }
        let rows = tasks.len().min(MAX_ROWS);
        let more = tasks.len() - rows;
        let w = WIDTH.min(area.w - 2.0 * MARGIN).max(200.0);
        let h = rows as f32 * ROW_H + if more > 0 { MORE_H } else { 0.0 } + 4.0;
        let x = area.right() - w - MARGIN;
        let y = (area.bottom() - h - MARGIN).max(area.y);
        self.panel = Rect::new(x, y, w, h);
        r.fill_round_rect(self.panel, 5.0, theme.toolbar);
        r.stroke_round_rect(self.panel.inset(0.5, 0.5), 4.5, 1.0, theme.line);

        let label_style = TextStyle::new(theme.text_strong).semibold();
        let detail_style = TextStyle::new(theme.muted);
        let button_style = TextStyle::new(theme.text).semibold().size(11.0).align(Align::Center);
        for (i, t) in tasks.iter().take(rows).enumerate() {
            let ry = y + 4.0 + i as f32 * ROW_H;
            if i > 0 {
                r.fill_rect(Rect::new(x + PAD, ry, w - 2.0 * PAD, 1.0), theme.line);
            }
            let inner = w - 2.0 * PAD;
            let percent = t.fraction.map(|f| format!("{}%", (f * 100.0).floor() as u32)).unwrap_or_default();
            let pw = if percent.is_empty() { 0.0 } else { 44.0 };
            r.text(&t.label, Rect::new(x + PAD, ry + 6.0, inner - pw, 20.0), &label_style);
            if !percent.is_empty() {
                r.text(&percent, Rect::new(x + w - PAD - pw, ry + 6.0, pw, 20.0), &detail_style.clone().align(Align::Right));
            }
            // The bar (empty while it waits).
            let bar = Rect::new(x + PAD, ry + 29.0, inner, 4.0);
            r.fill_rect(bar, theme.line);
            if let Some(f) = t.fraction {
                r.fill_rect(Rect::new(bar.x, bar.y, (bar.w * f as f32).max(1.0), bar.h), if t.paused { theme.muted } else { theme.accent });
            }
            let by = ry + 37.0;
            let cancel = Rect::new(x + w - PAD - BUTTON_W, by, BUTTON_W, BUTTON_H);
            let pause = Rect::new(cancel.x - 6.0 - BUTTON_W, by, BUTTON_W, BUTTON_H);
            r.text(&t.detail, Rect::new(x + PAD, by, (pause.x - x - PAD - 6.0).max(0.0), BUTTON_H), &detail_style);
            let mut button = |r: &mut Renderer, b: Button, rect: Rect, text: &str| {
                let fill = if self.hover == Some(b) { theme.chip_hover } else { theme.chip };
                r.fill_round_rect(rect, 3.0, fill);
                r.text(text, rect, &button_style);
                self.buttons.push((b, rect));
            };
            if t.running {
                button(r, Button::Pause(t.id), pause, if t.paused { "RESUME" } else { "PAUSE" });
            }
            button(r, Button::Cancel(t.id), cancel, "CANCEL");
        }
        if more > 0 {
            let text = if more == 1 { "1 more waiting".to_string() } else { format!("{more} more waiting") };
            r.text(&text, Rect::new(x + PAD, y + 4.0 + rows as f32 * ROW_H, w - 2.0 * PAD, MORE_H - 4.0), &detail_style);
        }
    }

    /// Whether `p` is on the list (it takes the mouse there).
    pub fn contains(&self, p: Point) -> bool {
        self.shown && self.panel.contains(p)
    }

    fn button_at(&self, p: Point) -> Option<Button> {
        self.buttons.iter().find(|(_, r)| r.contains(p)).map(|(b, _)| *b)
    }

    /// The mouse moved: true when the hover changed (paint again).
    pub fn mouse_move(&mut self, p: Point) -> bool {
        let hover = if self.contains(p) { self.button_at(p) } else { None };
        let changed = hover != self.hover;
        self.hover = hover;
        changed
    }

    /// A click on the list: PAUSE / RESUME or CANCEL.
    pub fn click(&mut self, p: Point) {
        match self.button_at(p) {
            Some(Button::Pause(id)) => toggle_pause(id),
            Some(Button::Cancel(id)) => cancel(id),
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_while_copies_run_asks_for_a_second_close() {
        let now = Instant::now();
        assert!(!should_hold_close(false, None, now), "nothing queued: it closes");
        assert!(should_hold_close(true, None, now), "copies queued: held back the first time");
        assert!(!should_hold_close(true, Some(now - Duration::from_secs(3)), now), "closed again soon after: it goes");
        assert!(should_hold_close(true, Some(now - Duration::from_secs(60)), now), "long after: told again");
    }

    #[test]
    fn copies_take_turns_and_a_waiting_one_can_be_cancelled() {
        let first = Ticket::join("one".into());
        let second = Ticket::join("two".into());
        assert!(first.wait_turn());
        let shown = shown();
        let mine: Vec<_> = shown.iter().filter(|s| s.id == first.0.id || s.id == second.0.id).collect();
        assert!(mine[0].running && !mine[1].running);
        assert_eq!(mine[1].detail, "Waiting");
        cancel(second.0.id);
        assert!(!second.wait_turn(), "cancelled while waiting");
        drop(first);
        drop(second);
    }

    #[test]
    fn one_beside_the_queue_neither_waits_nor_holds_the_others() {
        let first = Ticket::join("queue test: running".into());
        assert!(first.wait_turn());
        let beside = Ticket::join_beside("queue test: beside".into());
        let next = Ticket::join("queue test: next".into());
        assert!(beside.wait_turn(), "at once");
        let at = |t: &Ticket| shown().into_iter().find(|s| s.id == t.0.id).unwrap();
        assert!(at(&first).running && at(&beside).running && !at(&next).running);
        drop(first);
        assert!(next.wait_turn(), "with the one beside still going");
        cancel(beside.0.id);
        assert!(!beside.wait_turn());
    }

    #[test]
    fn a_pause_is_counted_once_however_many_threads_it_holds() {
        let t = Ticket::join("queue test: many threads".into());
        *t.0.timing.lock().unwrap() = (Some(Instant::now()), Duration::ZERO, None);
        toggle_pause(t.0.id);
        let held: Vec<_> = (0..8)
            .map(|_| {
                let share = Share(Some(t.0.clone()));
                std::thread::spawn(move || {
                    share.enter();
                    between_items()
                })
            })
            .collect();
        std::thread::sleep(Duration::from_millis(300));
        assert!(held.iter().all(|h| !h.is_finished()), "all held");
        let before = Instant::now();
        toggle_pause(t.0.id);
        assert!(held.into_iter().all(|h| h.join().unwrap()));
        let paused_for = t.0.timing.lock().unwrap().1;
        assert!(paused_for >= Duration::from_millis(300), "{paused_for:?}");
        assert!(paused_for < Duration::from_millis(1200) + before.elapsed(), "once, not eight times: {paused_for:?}");
    }

    #[test]
    fn a_second_part_goes_on_from_where_the_first_stopped() {
        let t = Ticket::join("queue test: two parts".into());
        Share(Some(t.0.clone())).enter();
        let done = || t.0.done_ppm.load(Ordering::SeqCst);
        assert!(progress(100, 80));
        rest_follows();
        assert!(progress(10, 0));
        assert_eq!(done(), 800_000, "never back to the start");
        assert!(progress(10, 5));
        assert_eq!(done(), 900_000);
        assert!(progress(10, 20));
        assert_eq!(done(), 1_000_000);
    }

    #[test]
    fn a_copy_counting_its_size_says_so() {
        let t = Ticket::join("counting".into());
        t.counting();
        let detail = |t: &Ticket| shown().into_iter().find(|s| s.id == t.0.id).unwrap().detail;
        assert_eq!(detail(&t), "Counting\u{2026}");
        t.set_total(10);
        assert_ne!(detail(&t), "Counting\u{2026}");
    }

    #[test]
    fn speed_and_time_left_read_plainly() {
        assert_eq!(speed_and_left(100 * 1024 * 1024, 0.5, 10.0), "5.0 MB/s \u{00b7} 10 sec left");
        assert_eq!(speed_and_left(0, 0.25, 60.0), "3 min left");
    }

    #[test]
    fn speed_and_time_left_with_nothing_or_very_little_to_go_on() {
        // Under a second in, or nothing done yet: no guess (and no dividing by nothing).
        assert_eq!(speed_and_left(1_000_000, 0.5, 0.9), "Starting\u{2026}");
        assert_eq!(speed_and_left(1_000_000, 0.0, 30.0), "Starting\u{2026}");
        assert_eq!(speed_and_left(0, 0.0, 0.0), "Starting\u{2026}");
        // Only empty files (no bytes to go by): the time left alone.
        assert_eq!(speed_and_left(0, 0.5, 4.0), "4 sec left");
        // A few bytes, all done.
        assert_eq!(speed_and_left(3, 1.0, 1.0), "3 B/s \u{00b7} 0 sec left");
        assert_eq!(speed_and_left(1024, 1.0, 1.0), "1 KB/s \u{00b7} 0 sec left");
        // The minute and the hour, either side.
        assert_eq!(speed_and_left(0, 0.5, 59.4), "59 sec left");
        assert_eq!(speed_and_left(0, 0.5, 59.6), "1 min left");
        assert_eq!(speed_and_left(0, 0.5, 90.0), "2 min left");
        assert_eq!(speed_and_left(0, 0.5, 3600.0), "1 h 0 min left");
        assert_eq!(speed_and_left(0, 0.25, 3000.0), "2 h 30 min left");
        // A millionth done after a second: a long time, but a number.
        assert_eq!(speed_and_left(0, 0.000_001, 1.0), "277 h 46 min left");
    }

    /// A copy on a thread of its own (the copy engine reports on the job's own thread): it waits
    /// its turn, then makes each report it is handed, sending back what the report said.
    struct Copy {
        id: u64,
        report: std::sync::mpsc::Sender<(u32, u32)>,
        said: std::sync::mpsc::Receiver<bool>,
        thread: std::thread::JoinHandle<()>,
    }

    impl Copy {
        fn start(label: &str) -> Copy {
            let ticket = Ticket::join(label.into());
            let id = ticket.0.id;
            let (report, reports) = std::sync::mpsc::channel::<(u32, u32)>();
            let (tell, said) = std::sync::mpsc::channel();
            let (turn, got_turn) = std::sync::mpsc::channel();
            let thread = std::thread::spawn(move || {
                turn.send(ticket.wait_turn()).unwrap();
                for (total, so_far) in reports {
                    tell.send(progress(total, so_far)).unwrap();
                }
            });
            assert_eq!(got_turn.recv_timeout(Duration::from_secs(10)), Ok(true));
            Copy { id, report, said, thread }
        }

        /// Hands the copy a report and waits (up to `wait`) for what it said.
        fn reports(&self, total: u32, so_far: u32, wait: Duration) -> Option<bool> {
            self.report.send((total, so_far)).unwrap();
            self.said.recv_timeout(wait).ok()
        }

        fn shown(&self) -> Shown {
            shown().into_iter().find(|s| s.id == self.id).expect("in the list")
        }

        /// The copy ends (its place in the queue goes with it).
        fn end(self) {
            drop(self.report);
            self.thread.join().unwrap();
            assert!(!shown().iter().any(|s| s.id == self.id), "gone from the list");
        }
    }

    const SOON: Duration = Duration::from_secs(10);

    #[test]
    fn pause_holds_the_copy_until_resumed_and_cancel_ends_a_paused_one() {
        let copy = Copy::start("queue test: pause");
        toggle_pause(copy.id);
        assert_eq!(copy.reports(100, 50, Duration::from_millis(150)), None, "held while paused");
        let s = copy.shown();
        assert!(s.running && s.paused, "{s:?}");
        assert_eq!((s.detail.as_str(), s.fraction), ("Paused", Some(0.5)), "how far it got still shows");
        toggle_pause(copy.id);
        assert_eq!(copy.said.recv_timeout(SOON), Ok(true), "on again");
        assert!(!copy.shown().paused);
        // Paused again, then cancelled: the held report ends, saying stop - and so does every one after.
        toggle_pause(copy.id);
        assert_eq!(copy.reports(100, 60, Duration::from_millis(150)), None);
        cancel(copy.id);
        assert_eq!(copy.said.recv_timeout(SOON), Ok(false));
        assert_eq!(copy.shown().detail, "Stopping\u{2026}");
        assert_eq!(copy.reports(100, 70, SOON), Some(false));
        copy.end();
    }

    #[test]
    fn reports_show_how_far_a_copy_is_and_never_go_past_the_end() {
        let copy = Copy::start("queue test: progress");
        assert_eq!(copy.shown().fraction, None, "nothing reported yet");
        // A report of nothing out of nothing changes nothing (and divides by nothing).
        assert_eq!(copy.reports(0, 0, SOON), Some(true));
        assert_eq!(copy.shown().fraction, None);
        assert_eq!(copy.reports(3, 1, SOON), Some(true));
        assert_eq!(copy.shown().fraction, Some(0.333_333));
        assert_eq!(copy.reports(u32::MAX, u32::MAX - 1, SOON), Some(true));
        assert_eq!(copy.shown().fraction, Some(0.999_999));
        // More than all of it is all of it.
        assert_eq!(copy.reports(10, 20, SOON), Some(true));
        assert_eq!(copy.shown().fraction, Some(1.0));
        // On a thread with no place in the queue, reports never hold or stop anything.
        toggle_pause(copy.id);
        assert!(progress(10, 5) && between_items());
        toggle_pause(copy.id);
        copy.end();
    }

    #[test]
    fn a_cancelled_waiting_copy_leaves_and_the_next_waits_for_the_one_running() {
        let first = Ticket::join("queue test: first".into());
        assert!(first.wait_turn());
        let (tx, rx) = std::sync::mpsc::channel();
        let mut waiting: Vec<(u64, std::thread::JoinHandle<()>)> = ["queue test: second", "queue test: third"]
            .iter()
            .map(|label| {
                let ticket = Ticket::join(label.to_string());
                let (id, tx) = (ticket.0.id, tx.clone());
                (id, std::thread::spawn(move || tx.send((id, ticket.wait_turn())).unwrap()))
            })
            .collect();
        let (second, third) = (waiting[0].0, waiting[1].0);
        let mine = || -> Vec<u64> { shown().iter().map(|s| s.id).filter(|id| [first.0.id, second, third].contains(id)).collect() };
        assert_eq!(mine(), [first.0.id, second, third]);
        // Cancelled while it waits: it stops waiting (at once, not when the one running is done).
        cancel(second);
        assert_eq!(rx.recv_timeout(SOON), Ok((second, false)));
        // (Its ticket leaves the list when its thread lets go of it.)
        waiting.remove(0).1.join().unwrap();
        assert_eq!(mine(), [first.0.id, third]);
        assert!(rx.recv_timeout(Duration::from_millis(150)).is_err(), "the third still waits for the first");
        assert_eq!(shown().iter().find(|s| s.id == third).unwrap().detail, "Waiting");
        drop(first);
        assert_eq!(rx.recv_timeout(SOON), Ok((third, true)));
        for (_, t) in waiting {
            t.join().unwrap();
        }
    }
}
