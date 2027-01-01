//! Disk space (diskspace.rs) in the app: a look per drive, started when a tab opens Disk space and
//! kept until SCAN AGAIN, so going back to it, or opening it in another tab, shows it at once.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{wake, AppState, Loaded};
use crate::diskpage::diskspace::{self, Change, Look, Remembered};
use crate::folder::Drive;
use crate::{folder::watch, shell};

/// How often a look under way has the page painted again (to show how far it got).
const PROGRESS_EVERY_MS: u128 = 250;
/// How long a drive being ejected waits for its scan to let go.
const EJECT_WAIT: Duration = Duration::from_millis(1500);

/// Sets a flag when dropped (the scan thread has ended, however it ended).
struct SetOnDrop(Arc<AtomicBool>);

impl Drop for SetOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// A drive's look: under way, or done.
pub enum DiskLook {
    Looking {
        /// Bytes added up so far.
        counted: Arc<AtomicU64>,
        /// The drive's used space (what "counted" goes up to, near enough); 0 until the scan
        /// thread has asked the drive (never asked on the window thread: a slow drive would
        /// freeze it).
        used: Arc<AtomicU64>,
        cancel: Arc<AtomicBool>,
        /// The scan thread's eject notice (`watch::EjectNotice::id`; 0: none).
        notice: Arc<AtomicIsize>,
        /// Set when the scan thread has ended (and let go of the drive).
        ended: Arc<AtomicBool>,
    },
    Done {
        look: Arc<Look>,
        /// The look it's compared with ("Changes"), if there was one.
        then: Option<Remembered>,
        grew: Vec<Change>,
    },
    /// The drive couldn't be looked at (not ready, gone).
    Failed,
}

/// The looks by drive ("C:\\").
#[derive(Default)]
pub struct Disks {
    pub looks: HashMap<String, DiskLook>,
}

impl Disks {
    /// The finished look at `drive`.
    pub fn done(&self, drive: &str) -> Option<&Arc<Look>> {
        match self.looks.get(drive) {
            Some(DiskLook::Done { look, .. }) => Some(look),
            _ => None,
        }
    }

    /// These items were deleted in Glint: the looks lose them (`binned`: to the Recycle Bin).
    pub(super) fn taken(&mut self, paths: &[String], binned: bool) {
        self.change(paths, |look, path| look.take_out(path, binned));
    }

    /// These items came back from the Recycle Bin (Ctrl+Z).
    pub(super) fn came_back(&mut self, paths: &[String]) {
        self.change(paths, |look, path| look.put_back(path));
    }

    fn change(&mut self, paths: &[String], each: impl Fn(&mut Look, &str) -> bool) {
        for path in paths {
            let drive = diskspace::drive_of(path).unwrap_or_default();
            if let Some(DiskLook::Done { look, .. }) = self.looks.get_mut(&drive) {
                // (A new copy only when it changes: the page tells looks apart by where they are.)
                let mut new = Look::clone(look);
                if each(&mut new, path) {
                    *look = Arc::new(new);
                }
            }
        }
    }
}

impl Drop for Disks {
    fn drop(&mut self) {
        for l in self.looks.values() {
            if let DiskLook::Looking { cancel, .. } = l {
                cancel.store(true, Ordering::SeqCst);
            }
        }
    }
}

impl AppState {
    /// Opens Disk space for `drive` (or the drive of the folder on screen, or C:) in the tab.
    pub fn open_disk_space(&mut self, drive: Option<String>) {
        let drive = drive
            .or_else(|| diskspace::drive_of(&self.tab().path))
            .or_else(|| diskspace::is_disk(&self.tab().path).then(|| diskspace::drive_of_location(&self.tab().path)).flatten())
            .unwrap_or_else(|| "C:\\".to_string());
        self.navigate(&diskspace::location(&drive));
    }

    /// Starts looking at `drive` unless a look is there or under way (`again`: a new look anyway,
    /// SCAN AGAIN).
    pub fn look_at_disk(&mut self, drive: &str, again: bool) {
        let drive = drive.to_uppercase();
        match self.disks.looks.get(&drive) {
            Some(DiskLook::Looking { .. }) => return,
            Some(DiskLook::Done { .. } | DiskLook::Failed) if !again => return,
            _ => {}
        }
        let counted = Arc::new(AtomicU64::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let used = Arc::new(AtomicU64::new(0));
        let (tx, hwnd) = (self.tx.clone(), self.hwnd.clone());
        let (notice, ended) = (Arc::new(AtomicIsize::new(0)), Arc::new(AtomicBool::new(false)));
        let (c, u, stop, d) = (counted.clone(), used.clone(), cancel.clone(), drive.clone());
        let (n, e) = (notice.clone(), ended.clone());
        let started = shell::quiet_background("disk space", move || {
            let _ended = SetOnDrop(e);
            // Told before the drive is ejected, so the scan can stop and let go of it in time
            // (`disk_device_event`); dropped (before `_ended` is set) when the scan ends.
            let eject = watch::EjectNotice::new(&d, hwnd.load(Ordering::SeqCst));
            n.store(eject.as_ref().map_or(0, |x| x.id()), Ordering::SeqCst);
            let mut last = Instant::now();
            let mut tick = || {
                if last.elapsed().as_millis() >= PROGRESS_EVERY_MS {
                    last = Instant::now();
                    if tx.send(Loaded::DiskProgress).is_ok() {
                        wake(&hwnd);
                    }
                }
            };
            let look = diskspace::look(&d, &stop, &c, &u, &mut tick);
            let result = look.map(|look| {
                let then = diskspace::remembered(&d, look.serial, look.at);
                diskspace::remember(&look);
                (look, then)
            });
            drop(eject);
            n.store(0, Ordering::SeqCst);
            if stop.load(Ordering::SeqCst) {
                return;
            }
            if tx.send(Loaded::Disk { drive: d, result }).is_ok() {
                wake(&hwnd);
            }
        });
        let state = if started { DiskLook::Looking { counted, used, cancel, notice, ended } } else { DiskLook::Failed };
        self.disks.looks.insert(drive, state);
    }

    /// The drives Disk space shows side by side: this PC's own and plugged in ones, that can be
    /// scanned from here (no network drives, no discs, no empty card readers).
    pub fn disk_drives(&self) -> Vec<&Drive> {
        self.drives.iter().filter(|d| d.ready && d.total > 0 && matches!(d.kind_name, "Local Disk" | "Removable Disk")).collect()
    }

    /// Looks at every drive Disk space shows (`again`: as SCAN AGAIN does).
    pub fn look_at_all_disks(&mut self, again: bool) {
        let roots: Vec<String> = self.disk_drives().iter().map(|d| d.root.clone()).collect();
        for root in roots {
            self.look_at_disk(&root, again);
        }
    }

    /// WM_DEVICECHANGE: the drives ("E:\\") whose scan Windows asks to let go of, because the drive
    /// is about to be ejected. Their scans are stopped by `cancel_disk_looks`.
    pub(super) fn disk_device_event(&self, event: u32, data: isize) -> Vec<String> {
        let asks = |l: &DiskLook| matches!(l, DiskLook::Looking { notice, .. } if watch::asks_to_eject(event, data, notice.load(Ordering::SeqCst)));
        self.disks.looks.iter().filter(|(_, l)| asks(l)).map(|(d, _)| d.clone()).collect()
    }

    /// Stops the scans of these drives ("E:"), which are being ejected, waiting a moment for them
    /// to let go of the drive (Windows says it is in use otherwise). They show as failed.
    pub(super) fn cancel_disk_looks(&mut self, drives: &[String]) {
        let on = |d: &str| drives.iter().any(|x| d.get(..2).is_some_and(|l| l.eq_ignore_ascii_case(x.get(..2).unwrap_or(x))));
        let mut waits = Vec::new();
        for (d, l) in self.disks.looks.iter_mut() {
            if let DiskLook::Looking { cancel, ended, .. } = l {
                if on(d) {
                    cancel.store(true, Ordering::SeqCst);
                    waits.push(ended.clone());
                    *l = DiskLook::Failed;
                }
            }
        }
        let until = Instant::now() + EJECT_WAIT;
        for e in waits {
            while !e.load(Ordering::SeqCst) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    /// A volume came or went on these letters (a USB stick plugged in or taken out): a finished
    /// look there may be of another disk, so it's dropped, and a tab showing it looks again.
    pub(super) fn forget_disk_looks(&mut self, letters: &[char]) {
        let gone: Vec<String> = self
            .disks
            .looks
            .iter()
            .filter(|(d, l)| !matches!(l, DiskLook::Looking { .. }) && d.chars().next().is_some_and(|c| letters.iter().any(|x| x.eq_ignore_ascii_case(&c))))
            .map(|(d, _)| d.clone())
            .collect();
        for d in gone {
            self.disks.looks.remove(&d);
            if self.tabs.iter().any(|t| diskspace::drive_of_location(&t.path).is_some_and(|x| x.eq_ignore_ascii_case(&d))) {
                self.look_at_disk(&d, false);
            }
        }
    }

    /// A look came back.
    pub(super) fn disk_looked(&mut self, drive: String, result: Option<(Look, Option<Remembered>)>) {
        let state = match result {
            Some((look, then)) => {
                let grew = then.as_ref().map(|t| diskspace::grew(&look, t)).unwrap_or_default();
                DiskLook::Done { look: Arc::new(look), then, grew }
            }
            None => DiskLook::Failed,
        };
        self.disks.looks.insert(drive, state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;
    use std::time::Duration;

    /// Starting a look never asks the drive on the window thread: a drive that takes seconds to
    /// answer (offline network drive, spun-down disk) still shows "Scanning..." at once.
    #[test]
    fn a_slow_drive_doesnt_hold_up_starting_its_look() {
        *diskspace::SLOW_ROOT.lock().unwrap() = Some(("Q:\\".into(), Duration::from_millis(1500)));
        let mut app = AppState::for_tests(Settings::default());
        let started = Instant::now();
        app.look_at_disk("q:\\", false);
        let took = started.elapsed();
        assert!(took < Duration::from_millis(500), "took {took:?}");
        match app.disks.looks.get("Q:\\") {
            Some(DiskLook::Looking { used, .. }) => assert_eq!(used.load(Ordering::Relaxed), 0),
            _ => panic!("the look should be under way"),
        }
        drop(app);
        *diskspace::SLOW_ROOT.lock().unwrap() = None;
    }

    /// A drive being ejected stops its scan (and waits for it to let go); other drives' scans go on.
    #[test]
    fn ejecting_a_drive_stops_its_scan() {
        let mut app = AppState::for_tests(Settings::default());
        let looking = |ended: bool| DiskLook::Looking {
            counted: Arc::default(),
            used: Arc::default(),
            cancel: Arc::default(),
            notice: Arc::default(),
            ended: Arc::new(AtomicBool::new(ended)),
        };
        app.disks.looks.insert("E:\\".into(), looking(true));
        app.disks.looks.insert("C:\\".into(), looking(false));
        let cancel_of = |app: &AppState, d: &str| match app.disks.looks.get(d) {
            Some(DiskLook::Looking { cancel, .. }) => Some(cancel.load(Ordering::SeqCst)),
            _ => None,
        };
        assert_eq!(app.disk_device_event(0x8001, 0), Vec::<String>::new(), "not a handle message");
        app.cancel_disk_looks(&["e:".to_string()]);
        assert!(matches!(app.disks.looks.get("E:\\"), Some(DiskLook::Failed)));
        assert_eq!(cancel_of(&app, "C:\\"), Some(false));
    }

    /// Another stick on the same letter isn't shown the last one's look.
    #[test]
    fn a_new_volume_on_a_letter_drops_its_old_look() {
        let mut app = AppState::for_tests(Settings::default());
        let done = || DiskLook::Done { look: Arc::default(), then: None, grew: Vec::new() };
        app.disks.looks.insert("E:\\".into(), done());
        app.disks.looks.insert("C:\\".into(), done());
        app.forget_disk_looks(&['E']);
        assert!(!app.disks.looks.contains_key("E:\\"));
        assert!(app.disks.looks.contains_key("C:\\"));
    }
}
