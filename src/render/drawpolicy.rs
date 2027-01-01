//! "Draw with: Automatic": when to leave the graphics card for the processor and when to go back.
//! Decisions only. The caller draws, moves, reads the loads and passes the time in.
//!
//! In calm use only frames are timed. Trouble starts the watching: the caller then passes a load
//! sample every [`SAMPLE_EVERY`] until told to sleep or stop.
//!
//! The rules and figures are those of crates/gpui_renderer_d3d11/src/hybrid.rs in
//! gelenmedya/rf-gpui at 2189ed2 (Apache-2.0), written anew here. Glint only draws when something
//! changes, so on the processor the watching goes on for a while without frames, and moves back
//! by time alone.

use std::time::Duration;

/// A frame (draw and present) that takes longer than this is slow.
pub const SLOW_FRAME: Duration = Duration::from_millis(50);
/// Slow frames further apart than this are not in a row.
const STREAK_GAP: Duration = Duration::from_secs(2);
const SLOW_FRAMES: u32 = 3;
/// How often to pass a load sample while watching.
pub const SAMPLE_EVERY: Duration = Duration::from_millis(500);
/// Drawing on the processor this long starts the watching: someone has to see the card get free.
const ON_PROCESSOR: Duration = Duration::from_millis(1500);
/// On the card, no frame for this long: nothing is being drawn.
const IDLE: Duration = Duration::from_secs(3);
/// The same on the processor, where the watching has to see the card get free by itself.
const IDLE_ON_PROCESSOR: Duration = Duration::from_secs(30);
/// On the card with no slow frame and no move for this long, the watching ends.
const CALM: Duration = Duration::from_secs(60);
/// Never two moves closer than this.
const DWELL: Duration = Duration::from_secs(5);

const CARD_BUSY: f32 = 90.0;
const CARD_BUSY_FOR: Duration = Duration::from_millis(1500);
/// Leave a busy card only if the processor has this much room.
const PROCESSOR_ROOM: f32 = 70.0;
/// The same for leaving because frames are slow.
const PROCESSOR_ROOM_SLOW: f32 = 85.0;
const CARD_FREE: f32 = 60.0;
const CARD_FREE_FOR: Duration = Duration::from_secs(3);
const PROCESSOR_BUSY: f32 = 90.0;
const PROCESSOR_BUSY_FOR: Duration = Duration::from_secs(2);
/// At this or more the card is too full to go back to (except when it counts as free).
const CARD_FULL: f32 = 80.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Device {
    Card,
    Processor,
}

/// Load in percent; `None` when it cannot be read.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Load {
    /// The busiest 3D engine of any graphics card, our own use left out.
    pub card: Option<f32>,
    /// All processors together.
    pub processor: Option<f32>,
}

/// What to do after a sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    Keep,
    /// Move the drawing, then call [`Policy::moved`].
    Move(Device),
    /// Nothing is being drawn: stop sampling until [`Policy::frame`] says to start.
    Sleep,
    /// Calm again: stop sampling and let the load counters go.
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Watch {
    Off,
    On,
    Asleep,
}

/// One for the program, for as long as the setting is Automatic. Times are measured from any fixed
/// moment and must not go backwards.
#[derive(Debug, Clone)]
pub struct Policy {
    device: Device,
    watch: Watch,
    moving: bool,
    skip_frame: bool,
    last_frame: Duration,
    slow_in_a_row: u32,
    last_slow: Duration,
    last_trouble: Duration,
    last_move: Option<Duration>,
    on_processor_since: Option<Duration>,
    card_busy_since: Option<Duration>,
    card_free_since: Option<Duration>,
    processor_busy_since: Option<Duration>,
}

impl Policy {
    /// `device`: what draws now.
    pub fn new(device: Device) -> Policy {
        Policy {
            device,
            watch: Watch::Off,
            moving: false,
            skip_frame: false,
            last_frame: Duration::ZERO,
            slow_in_a_row: 0,
            last_slow: Duration::ZERO,
            last_trouble: Duration::ZERO,
            last_move: None,
            on_processor_since: None,
            card_busy_since: None,
            card_free_since: None,
            processor_busy_since: None,
        }
    }

    pub fn device(&self) -> Device {
        self.device
    }

    /// Whether samples are wanted.
    #[cfg(test)]
    fn watching(&self) -> bool {
        self.watch == Watch::On
    }

    /// A frame was presented; `took` is its time to draw and present. True: start sampling.
    pub fn frame(&mut self, now: Duration, took: Duration) -> bool {
        self.last_frame = now;
        // the first frame after a move is slow for reasons of its own
        if !std::mem::take(&mut self.skip_frame) {
            if took > SLOW_FRAME {
                let in_a_row = self.slow_in_a_row > 0 && now.saturating_sub(self.last_slow) <= STREAK_GAP;
                self.slow_in_a_row = if in_a_row { self.slow_in_a_row.saturating_add(1) } else { 1 };
                self.last_slow = now;
                self.last_trouble = now;
            } else {
                self.slow_in_a_row = 0;
            }
        }
        if self.device == Device::Processor {
            self.on_processor_since.get_or_insert(now);
        } else {
            self.on_processor_since = None;
        }
        match self.watch {
            Watch::On => false,
            Watch::Asleep => {
                self.watch = Watch::On;
                true
            }
            Watch::Off => {
                let long_on_processor =
                    self.on_processor_since.is_some_and(|since| now.saturating_sub(since) >= ON_PROCESSOR);
                if self.slow_in_a_row >= SLOW_FRAMES || long_on_processor {
                    self.watch = Watch::On;
                    self.forget_samples();
                }
                self.watch == Watch::On
            }
        }
    }

    /// A load sample, taken [`SAMPLE_EVERY`] while watching.
    pub fn sample(&mut self, now: Duration, load: Load) -> Next {
        match self.watch {
            Watch::Off => return Next::Stop,
            Watch::Asleep => return Next::Sleep,
            Watch::On => {}
        }
        let idle = if self.device == Device::Card { IDLE } else { IDLE_ON_PROCESSOR };
        if now.saturating_sub(self.last_frame) > idle {
            // what was seen before the pause says nothing about after it
            self.forget_samples();
            if self.device == Device::Card {
                self.watch = Watch::Off;
                return Next::Stop;
            }
            self.watch = Watch::Asleep;
            return Next::Sleep;
        }
        if self.device == Device::Card && !self.moving && now.saturating_sub(self.last_trouble) >= CALM {
            self.watch = Watch::Off;
            return Next::Stop;
        }
        if self.moving {
            return Next::Keep;
        }

        let hold = |since: &mut Option<Duration>, holds: bool| {
            if holds {
                since.get_or_insert(now);
            } else {
                *since = None;
            }
        };
        hold(&mut self.card_busy_since, load.card.is_some_and(|c| c >= CARD_BUSY));
        // (A card whose load can no longer be read counts as free: Automatic then stays on it.)
        hold(&mut self.card_free_since, load.card.is_none_or(|c| c <= CARD_FREE));
        hold(&mut self.processor_busy_since, load.processor.is_some_and(|p| p >= PROCESSOR_BUSY));

        if self.last_move.is_some_and(|at| now.saturating_sub(at) < DWELL) {
            return Next::Keep;
        }
        let held = |since: Option<Duration>, long: Duration| since.is_some_and(|s| now.saturating_sub(s) >= long);
        let slow = self.slow_in_a_row >= SLOW_FRAMES && now.saturating_sub(self.last_slow) < STREAK_GAP;
        let room = |limit: f32| load.processor.is_none_or(|p| p <= limit);
        let to = match self.device {
            Device::Card => {
                let busy = held(self.card_busy_since, CARD_BUSY_FOR) && room(PROCESSOR_ROOM);
                // frames stall although the card's figure looks calm; without a figure, stay
                (busy || (slow && load.card.is_some() && room(PROCESSOR_ROOM_SLOW))).then_some(Device::Processor)
            }
            Device::Processor => {
                let not_full = load.card.is_none_or(|c| c < CARD_FULL);
                let free = held(self.card_free_since, CARD_FREE_FOR);
                let processor = held(self.processor_busy_since, PROCESSOR_BUSY_FOR);
                (free || (not_full && (processor || slow))).then_some(Device::Card)
            }
        };
        match to {
            Some(device) => {
                self.moving = true;
                self.last_move = Some(now);
                self.last_trouble = now;
                self.forget_samples();
                Next::Move(device)
            }
            None => Next::Keep,
        }
    }

    /// The move is over and `device` draws now (the old one, if the move failed).
    pub fn moved(&mut self, device: Device) {
        self.moving = false;
        if device != self.device {
            self.device = device;
            self.slow_in_a_row = 0;
            self.skip_frame = true;
            self.on_processor_since = None;
        }
    }

    fn forget_samples(&mut self) {
        self.card_busy_since = None;
        self.card_free_since = None;
        self.processor_busy_since = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    const FAST: u64 = 8;
    const SLOW: u64 = 80;

    fn load(card: f32, processor: f32) -> Load {
        Load { card: Some(card), processor: Some(processor) }
    }

    /// Three slow frames ending at `at`.
    fn trouble(p: &mut Policy, at: u64) -> bool {
        p.frame(ms(at - 200), ms(SLOW));
        p.frame(ms(at - 100), ms(SLOW));
        p.frame(ms(at), ms(SLOW))
    }

    /// Watching on the card since 1000 ms, the slow streak broken so only the loads count.
    fn watching_card() -> Policy {
        let mut p = Policy::new(Device::Card);
        assert!(trouble(&mut p, 1000));
        p.frame(ms(1001), ms(FAST));
        p
    }

    /// Watching on the processor since 2500 ms.
    fn watching_processor() -> Policy {
        let mut p = Policy::new(Device::Processor);
        assert!(!p.frame(ms(1000), ms(FAST)));
        assert!(p.frame(ms(2500), ms(FAST)));
        p
    }

    /// Fast frames keep coming while a sample every half second is passed from `from` to `to`;
    /// the first answer that is not `Keep`, and its time.
    fn run(p: &mut Policy, from: u64, to: u64, what: Load) -> Option<(u64, Next)> {
        let mut at = from;
        while at <= to {
            p.frame(ms(at), ms(FAST));
            match p.sample(ms(at), what) {
                Next::Keep => {}
                next => return Some((at, next)),
            }
            at += 500;
        }
        None
    }

    #[test]
    fn calm_frames_never_start_the_watching() {
        let mut p = Policy::new(Device::Card);
        for i in 0..10_000 {
            assert!(!p.frame(ms(i * 16), ms(FAST)));
        }
        assert!(!p.watching());
    }

    #[test]
    fn three_slow_frames_in_a_row_start_it() {
        let mut p = Policy::new(Device::Card);
        assert!(!p.frame(ms(0), ms(SLOW)));
        assert!(!p.frame(ms(100), ms(SLOW)));
        assert!(p.frame(ms(200), ms(SLOW)));
        assert!(p.watching());
        assert!(!p.frame(ms(300), ms(SLOW)), "only said once");
    }

    #[test]
    fn exactly_50_ms_is_not_slow() {
        let mut p = Policy::new(Device::Card);
        for i in 0..10 {
            assert!(!p.frame(ms(i * 100), ms(50)));
        }
        for i in 10..12 {
            p.frame(ms(i * 100), ms(51));
        }
        assert!(p.frame(ms(1200), ms(51)));
    }

    #[test]
    fn a_fast_frame_or_two_seconds_break_the_row() {
        let mut p = Policy::new(Device::Card);
        for (at, took) in [(0, SLOW), (100, SLOW), (200, FAST), (300, SLOW), (400, SLOW)] {
            assert!(!p.frame(ms(at), ms(took)));
        }
        assert!(!p.frame(ms(2401), ms(SLOW)), "2001 ms after the last");
        assert!(!p.frame(ms(4401), ms(SLOW)), "2000 ms is still in the row");
        assert!(p.frame(ms(6401), ms(SLOW)));
    }

    #[test]
    fn a_busy_card_for_one_and_a_half_seconds_moves_to_the_processor() {
        let mut p = watching_card();
        assert_eq!(run(&mut p, 1500, 9000, load(90.0, 70.0)), Some((3000, Next::Move(Device::Processor))));
    }

    #[test]
    fn not_quite_busy_or_not_steadily_stays() {
        let mut p = watching_card();
        assert_eq!(run(&mut p, 1500, 9000, load(89.9, 10.0)), None);
        let mut p = watching_card();
        for i in 0..20 {
            let card = if i % 3 == 2 { 50.0 } else { 99.0 };
            let at = 1500 + i * 500;
            p.frame(ms(at), ms(FAST));
            assert_eq!(p.sample(ms(at), load(card, 10.0)), Next::Keep);
        }
    }

    #[test]
    fn a_busy_processor_keeps_the_card() {
        let mut p = watching_card();
        assert_eq!(run(&mut p, 1500, 20_000, load(99.0, 70.1)), None);
    }

    #[test]
    fn slow_frames_move_even_when_the_card_looks_calm() {
        for (card, processor, moves) in [(Some(10.0), Some(85.0), true), (Some(10.0), None, true), (None, None, false), (Some(10.0), Some(86.0), false)] {
            let mut p = Policy::new(Device::Card);
            trouble(&mut p, 1000);
            let got = p.sample(ms(1500), Load { card, processor });
            assert_eq!(got == Next::Move(Device::Processor), moves, "{card:?} {processor:?}");
        }
        // two seconds old, the slow frames no longer count
        let mut p = Policy::new(Device::Card);
        trouble(&mut p, 1000);
        assert_eq!(p.sample(ms(3000), load(10.0, 10.0)), Next::Keep);
    }

    #[test]
    fn a_free_card_for_three_seconds_moves_back() {
        let mut p = watching_processor();
        assert_eq!(run(&mut p, 3000, 9000, load(60.0, 95.0)).map(|x| x.1), Some(Next::Move(Device::Card)));
        let mut p = watching_processor();
        assert_eq!(run(&mut p, 3000, 9000, load(60.0, 20.0)), Some((6000, Next::Move(Device::Card))));
        let mut p = watching_processor();
        assert_eq!(run(&mut p, 3000, 30_000, load(60.1, 20.0)), None);
    }

    #[test]
    fn a_busy_processor_moves_back_unless_the_card_is_full() {
        let mut p = watching_processor();
        assert_eq!(run(&mut p, 3000, 9000, load(79.9, 90.0)), Some((5000, Next::Move(Device::Card))));
        for card in [80.0, 100.0] {
            let mut p = watching_processor();
            assert_eq!(run(&mut p, 3000, 30_000, load(card, 100.0)), None, "{card}");
        }
        let mut p = watching_processor();
        assert_eq!(run(&mut p, 3000, 30_000, load(70.0, 89.9)), None);
    }

    #[test]
    fn slow_frames_on_the_processor_move_back_unless_the_card_is_full() {
        for (card, moves) in [(79.0, true), (80.0, false)] {
            let mut p = watching_processor();
            trouble(&mut p, 3000);
            assert_eq!(p.sample(ms(3000), load(card, 50.0)) == Next::Move(Device::Card), moves);
        }
    }

    #[test]
    fn never_two_moves_within_five_seconds() {
        let mut p = watching_card();
        let (first, next) = run(&mut p, 1500, 9000, load(99.0, 10.0)).unwrap();
        assert_eq!(next, Next::Move(Device::Processor));
        p.moved(Device::Processor);
        // the card is free at once: back only when five seconds have passed
        assert_eq!(run(&mut p, first + 500, 20_000, load(0.0, 0.0)), Some((first + 5000, Next::Move(Device::Card))));
    }

    #[test]
    fn five_seconds_hold_also_after_the_watching_stopped() {
        let mut p = watching_processor();
        assert_eq!(run(&mut p, 3000, 9000, load(0.0, 20.0)), Some((6000, Next::Move(Device::Card))));
        p.moved(Device::Card);
        p.frame(ms(6000), ms(FAST)); // the first frame on the new device
        assert_eq!(p.sample(ms(9001), load(99.0, 10.0)), Next::Stop, "nothing drawn");
        assert!(trouble(&mut p, 9500));
        assert_eq!(p.sample(ms(9500), load(99.0, 10.0)), Next::Keep, "3.5 s after the move");
        trouble(&mut p, 11_000);
        assert_eq!(p.sample(ms(11_000), load(99.0, 10.0)), Next::Move(Device::Processor));
    }

    #[test]
    fn samples_during_a_move_are_ignored_and_a_failed_move_is_tried_again_later() {
        let mut p = watching_card();
        run(&mut p, 1500, 9000, load(99.0, 10.0)).unwrap(); // at 3000
        assert_eq!(run(&mut p, 3500, 20_000, load(99.0, 10.0)), None);
        p.moved(Device::Card); // it did not work
        assert_eq!(p.device(), Device::Card);
        assert_eq!(run(&mut p, 20_500, 30_000, load(99.0, 10.0)), Some((22_000, Next::Move(Device::Processor))));
    }

    #[test]
    fn the_first_frame_after_a_move_is_not_counted_and_the_row_starts_again() {
        let mut p = watching_card();
        run(&mut p, 1500, 9000, load(99.0, 10.0)).unwrap();
        trouble(&mut p, 3400);
        p.moved(Device::Processor);
        p.frame(ms(3500), ms(500));
        assert_eq!(p.slow_in_a_row, 0);
        p.frame(ms(3600), ms(SLOW));
        assert_eq!(p.slow_in_a_row, 1);
    }

    #[test]
    fn a_calm_minute_on_the_card_ends_the_watching() {
        let mut p = watching_card(); // last slow frame at 1000
        assert_eq!(run(&mut p, 1500, 90_000, load(70.0, 20.0)), Some((61_000, Next::Stop)));
        assert!(!p.watching());
        assert!(trouble(&mut p, 100_000), "it starts again");
    }

    #[test]
    fn the_minute_counts_from_the_last_slow_frame_and_never_on_the_processor() {
        let mut p = watching_card();
        assert_eq!(run(&mut p, 1500, 30_000, load(70.0, 90.0)), None);
        p.frame(ms(30_100), ms(SLOW));
        assert_eq!(run(&mut p, 30_500, 200_000, load(70.0, 90.0)), Some((90_500, Next::Stop)));
        let mut p = watching_processor();
        assert_eq!(run(&mut p, 3000, 200_000, load(85.0, 20.0)), None);
    }

    #[test]
    fn nothing_drawn_stops_on_the_card_and_sleeps_on_the_processor() {
        let mut p = watching_card(); // last frame at 1001
        assert_eq!(p.sample(ms(4001), load(70.0, 20.0)), Next::Keep);
        assert_eq!(p.sample(ms(4002), load(70.0, 20.0)), Next::Stop);

        let mut p = watching_processor(); // last frame at 2500
        assert_eq!(p.sample(ms(3000), load(10.0, 20.0)), Next::Keep);
        assert_eq!(p.sample(ms(32_501), load(70.0, 20.0)), Next::Sleep);
        assert!(!p.watching());
        assert!(p.frame(ms(60_000), ms(FAST)), "a frame wakes it");
        // the free card seen before the pause does not count
        assert_eq!(p.sample(ms(60_000), load(10.0, 20.0)), Next::Keep);
        assert_eq!(run(&mut p, 60_500, 70_000, load(10.0, 20.0)), Some((63_000, Next::Move(Device::Card))));
    }

    #[test]
    fn on_the_processor_it_watches_after_one_and_a_half_seconds() {
        let mut p = Policy::new(Device::Processor);
        assert!(!p.frame(ms(0), ms(FAST)));
        assert!(!p.frame(ms(1499), ms(FAST)));
        assert!(p.frame(ms(1500), ms(FAST)));
    }

    #[test]
    fn a_free_card_brings_an_idle_processor_back_by_time_alone() {
        let mut p = watching_card();
        assert_eq!(run(&mut p, 1500, 9000, load(99.0, 10.0)), Some((3000, Next::Move(Device::Processor))));
        p.moved(Device::Processor);
        p.frame(ms(3000), ms(FAST)); // the one frame the move asks for, then nothing
        let mut moved = None;
        for i in 1..100 {
            let at = 3000 + i * 500;
            let card = if at < 12_000 { 99.0 } else { 5.0 };
            match p.sample(ms(at), load(card, 10.0)) {
                Next::Keep => {}
                next => {
                    moved = Some((at, next));
                    break;
                }
            }
        }
        assert_eq!(moved, Some((15_000, Next::Move(Device::Card))));
    }

    #[test]
    fn a_game_that_goes_on_puts_an_idle_glint_to_sleep_until_the_next_frame() {
        let mut p = watching_processor(); // last frame at 2500
        let asleep = (1..100).map(|i| 2500 + i * 500).find(|&at| p.sample(ms(at), load(99.0, 10.0)) == Next::Sleep);
        assert_eq!(asleep, Some(33_000));
        assert_eq!(p.sample(ms(500_000), load(0.0, 0.0)), Next::Sleep, "nothing happens asleep");
        // hours later, one frame: it looks again and moves back by itself
        assert!(p.frame(ms(1_000_000), ms(FAST)));
        let back = (0..100).map(|i| 1_000_000 + i * 500).find(|&at| p.sample(ms(at), load(0.0, 0.0)) == Next::Move(Device::Card));
        assert_eq!(back, Some(1_003_000));
    }

    #[test]
    fn an_unreadable_card_never_leaves_it_and_brings_the_processor_back() {
        let unread = Load { card: None, processor: Some(10.0) };
        let mut p = watching_card();
        assert_eq!(run(&mut p, 1500, 20_000, unread), None);
        let mut p = watching_processor();
        assert_eq!(run(&mut p, 3000, 20_000, unread), Some((6000, Next::Move(Device::Card))));
    }
}
