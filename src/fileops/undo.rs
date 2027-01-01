//! Undo and redo for file actions (Ctrl+Z and Ctrl+Y in the file list).
//!
//! Every file job Glint runs says what it did as a [`Step`] (fileops.rs fills it in from what really
//! happened, not from what was asked). The app keeps the last few steps (app/files.rs); Ctrl+Z runs
//! the job that turns the newest one around, and Ctrl+Y runs it again:
//! - a rename is renamed back;
//! - a move is moved back to where each item came from;
//! - copies, new folders and new files, new zip and 7z files and what Extract took out go to the
//!   Recycle Bin (and Ctrl+Y brings them back from it);
//! - items sent to the Recycle Bin come back from it (and Ctrl+Y sends them there again).
//!
//! Deleting for good can't be undone (Glint asks first). Nothing is ever replaced: an item that
//! would land on a name taken meanwhile is left where it is, and the status bar says so.

use crate::fileops::{items_text, Job};

/// How many steps Ctrl+Z can go back.
pub const KEPT: usize = 30;

/// One file action, as it was done.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// `from` in `dir` was renamed to `to`.
    Renamed { dir: String, from: String, to: String },
    /// These items were made: copies, shortcuts, a new folder or file, a new archive or what was
    /// extracted from one (`what` says which, for the status bar: "copy", "new folder", "extract").
    Made { paths: Vec<String>, what: &'static str },
    /// Items moved, as (where it was, where it is now). Of a folder that only went partly (a file in
    /// it was in use), each item in it that did go is a pair of its own, and so are the folders that
    /// are in both places now ([`outer`]).
    Moved { pairs: Vec<(String, String)> },
    /// These items went to the Recycle Bin.
    Recycled { paths: Vec<String> },
    /// What's inside the .zip or .7z `archive` changed; `other` (in Glint's temporary folder) is
    /// the archive as it was. `recycled`: items moved into it, now in the Recycle Bin; `made`:
    /// items moved out of it. `what` says what it was (deleting "a.txt"). `stamps`: the
    /// archive as changed and as it was ([`crate::fileops::archive_stamp`]), so a Ctrl+Z or Ctrl+Y
    /// never swaps away a version changed since (by Glint or another program).
    ArchiveChanged { archive: String, other: String, recycled: Vec<String>, made: Vec<String>, what: String, stamps: (u64, u64) },
}

impl Step {
    /// The job that turns this step around.
    pub fn undo_job(&self) -> Job {
        match self {
            Step::Renamed { dir, from, to } => Job::Rename { path: crate::folder::join(dir, to), new_name: from.clone() },
            Step::Made { paths, .. } => Job::Delete { paths: paths.clone(), recycle: true },
            Step::Moved { pairs } => Job::MoveEach { pairs: pairs.iter().map(|(a, b)| (b.clone(), a.clone())).collect() },
            Step::Recycled { paths } => Job::Restore { paths: paths.clone() },
            Step::ArchiveChanged { archive, other, recycled, made, stamps, .. } => Job::ArchiveSwap { archive: archive.clone(), other: other.clone(), restore: recycled.clone(), recycle: made.clone(), expect: stamps.0 },
        }
    }

    /// The job that does this step again, after it was undone.
    pub fn redo_job(&self) -> Job {
        match self {
            Step::Renamed { dir, from, to } => Job::Rename { path: crate::folder::join(dir, from), new_name: to.clone() },
            Step::Made { paths, .. } => Job::Restore { paths: paths.clone() },
            Step::Moved { pairs } => Job::MoveEach { pairs: pairs.clone() },
            Step::Recycled { paths } => Job::Delete { paths: paths.clone(), recycle: true },
            // (The archive and its other version swap places either way.)
            Step::ArchiveChanged { archive, other, recycled, made, stamps, .. } => Job::ArchiveSwap { archive: archive.clone(), other: other.clone(), restore: made.clone(), recycle: recycled.clone(), expect: stamps.1 },
        }
    }

    /// A new folder that isn't empty any more, or a new text file that has text in it now: its
    /// name. Ctrl+Z of it would send what was put in it since to the Recycle Bin too, so the app
    /// asks first (app/files.rs). None for anything else.
    pub fn grown_since_made(&self) -> Option<String> {
        let Step::Made { paths, what } = self else { return None };
        let grown = |p: &String| match *what {
            "new folder" => std::fs::read_dir(crate::fileops::std_path(p)).is_ok_and(|mut d| d.next().is_some()),
            "new text file" => std::fs::metadata(crate::fileops::std_path(p)).is_ok_and(|m| m.len() > 0),
            _ => false,
        };
        paths.iter().find(|p| grown(p)).map(|p| crate::folder::file_name(p).to_string())
    }

    /// What this step moved or renamed, as (where it was, where it is now): what colour tags follow
    /// (tags.rs). Nothing for the others.
    pub fn moves(&self) -> Vec<(String, String)> {
        match self {
            Step::Renamed { dir, from, to } => vec![(crate::folder::join(dir, from), crate::folder::join(dir, to))],
            Step::Moved { pairs } => {
                let outer = outer(pairs);
                pairs.iter().filter(|(a, _)| !outer.contains(&crate::fileops::path_key(a))).cloned().collect()
            }
            Step::Made { .. } | Step::Recycled { .. } | Step::ArchiveChanged { .. } => Vec::new(),
        }
    }

    /// What it was, for the status bar: "renaming “a.txt”", "moving 3 items".
    pub fn describe(&self) -> String {
        match self {
            Step::Renamed { from, .. } => format!("renaming \u{201c}{from}\u{201d}"),
            Step::Made { paths, .. } => format!("making {}", items_text(paths)),
            Step::Moved { pairs } => {
                let from: Vec<String> = pairs.iter().map(|(a, _)| a.clone()).collect();
                // Renamed many at once (app/forms.rs): each stayed in its folder.
                let renamed = pairs.iter().all(|(a, b)| crate::folder::parent(a) == crate::folder::parent(b));
                format!("{} {}", if renamed { "renaming" } else { "moving" }, items_text(&from))
            }
            Step::Recycled { paths } => format!("deleting {}", items_text(paths)),
            Step::ArchiveChanged { what, .. } => what.clone(),
        }
    }
}

/// The folders among `pairs` (where they were, as path keys) that have another of `pairs` inside:
/// those of a move that only went partly.
pub fn outer(pairs: &[(String, String)]) -> std::collections::HashSet<String> {
    use crate::fileops::path_key;
    let all: std::collections::HashSet<String> = pairs.iter().map(|(a, _)| path_key(a)).collect();
    let mut outer = std::collections::HashSet::new();
    for (a, _) in pairs {
        let mut up = crate::folder::parent(a);
        while let Some(p) = up.filter(|p| !p.is_empty()) {
            let key = path_key(&p);
            if outer.contains(&key) {
                break;
            }
            if all.contains(&key) {
                outer.insert(key);
            }
            up = crate::folder::parent(&p);
        }
    }
    outer
}

/// Ctrl+Z (`redo` false) or Ctrl+Y of `step` went only partly (one of three items couldn't go
/// back: its place is taken). `did` is what that job itself recorded. Returns the part that was
/// turned around (it goes on the other list) and the part left as it was (it stays, so it can be
/// tried again once the name is free). None when it can't be told apart, or nothing (or
/// everything) went.
pub fn split_partial(step: &Step, redo: bool, did: Option<&Step>) -> Option<(Step, Step)> {
    use crate::fileops::path_key;
    use std::collections::HashSet;
    let did = did?;
    match step {
        Step::Moved { pairs } => {
            let Step::Moved { pairs: went } = did else { return None };
            // As the step has them: (where it was, where it is now).
            let went: HashSet<(String, String)> = went.iter().map(|(a, b)| if redo { (path_key(a), path_key(b)) } else { (path_key(b), path_key(a)) }).collect();
            let key = |(a, b): &(String, String)| (path_key(a), path_key(b));
            let (done, left): (Vec<_>, Vec<_>) = pairs.iter().cloned().partition(|p| went.contains(&key(p)));
            // (Something went somewhere the step doesn't say: a name put aside on the way.)
            if done.len() != went.len() || done.is_empty() || left.is_empty() {
                return None;
            }
            Some((Step::Moved { pairs: done }, Step::Moved { pairs: left }))
        }
        Step::Made { paths, .. } | Step::Recycled { paths } => {
            let (Step::Made { paths: went, .. } | Step::Recycled { paths: went }) = did else { return None };
            let went: HashSet<String> = went.iter().map(|p| path_key(p)).collect();
            let (done, left): (Vec<String>, Vec<String>) = paths.iter().cloned().partition(|p| went.contains(&path_key(p)));
            if done.is_empty() || left.is_empty() {
                return None;
            }
            Some(match step {
                Step::Made { what, .. } => (Step::Made { paths: done, what: *what }, Step::Made { paths: left, what: *what }),
                _ => (Step::Recycled { paths: done }, Step::Recycled { paths: left }),
            })
        }
        Step::Renamed { .. } | Step::ArchiveChanged { .. } => None,
    }
}

/// The undo and redo lists.
#[derive(Default)]
pub struct History {
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// An undo or redo is still being done: the next one waits for it, as each step expects what
    /// the one after it left on disk.
    pub busy: bool,
    /// Goes up whenever either list changes ([`History::changes`]).
    changes: u64,
    /// `changes` when a step last went on the redo list ([`History::done_since`]).
    turned: u64,
}

impl History {
    /// A new action was done: it can be undone, and what was undone before can't be redone any more
    /// (as in every editor).
    pub fn done(&mut self, step: Step) {
        self.changes += 1;
        self.undo.push(step);
        if self.undo.len() > KEPT {
            forget(self.undo.remove(0));
        }
        self.redo.drain(..).for_each(forget);
    }

    /// The step Ctrl+Z turns around, taken off the list (it goes on the redo list once the job
    /// worked: [`History::undone`]).
    pub fn take_undo(&mut self) -> Option<Step> {
        self.changes += 1;
        self.undo.pop()
    }

    pub fn take_redo(&mut self) -> Option<Step> {
        self.changes += 1;
        self.redo.pop()
    }

    /// A job that started when [`History::changes`] was `started` is done. If a Ctrl+Z went while
    /// it ran (a long paste), what was undone meanwhile stays on the redo list:
    /// the job was asked for before that, not instead of it. Otherwise as [`History::done`].
    pub fn done_since(&mut self, step: Step, started: u64) {
        if self.turned > started {
            self.redone(step);
        } else {
            self.done(step);
        }
    }

    /// Ctrl+Z worked: Ctrl+Y can do it again.
    pub fn undone(&mut self, step: Step) {
        self.changes += 1;
        self.turned = self.changes;
        self.redo.push(step);
    }

    /// Ctrl+Y worked: Ctrl+Z can undo it again (the redo list stays).
    pub fn redone(&mut self, step: Step) {
        self.changes += 1;
        self.undo.push(step);
        if self.undo.len() > KEPT {
            forget(self.undo.remove(0));
        }
    }

    /// A number that changes whenever a step is recorded, undone or redone: the status bar's Undo
    /// button (app.rs `note_offers_undo`) stays only while Ctrl+Z would still undo what its note
    /// is about.
    pub fn changes(&self) -> u64 {
        self.changes
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// What Ctrl+Z would undo now.
    #[cfg(test)]
    pub fn next_undo(&self) -> Option<&Step> {
        self.undo.last()
    }

    /// A folder (or file) was renamed or moved (by Glint or elsewhere): steps about it and the items
    /// inside it follow it, so Ctrl+Z still finds them.
    ///
    /// Only paths of items that are there now follow: what a copy made (or what came back from the
    /// Recycle Bin) and where moved items are now. A place an item was moved away from follows only
    /// when a folder above it moves: what has that very name now is something else. What is in the
    /// Recycle Bin never follows: the bin knows it by the path it was deleted from, and what has
    /// that name now is something else too (Del on "report.docx", then "report (2).docx" renamed to
    /// "report.docx" and back: Ctrl+Z still brings the deleted one back).
    pub fn folder_moved(&mut self, from: &str, to: &str) {
        // (`own`: the item is there, so the path that is exactly `from` is the item itself.)
        let fix = |p: &mut String, own: bool| {
            if let Some(m) = crate::app::moved_path(p, from, to) {
                if own || !crate::fileops::same_path(p, from) {
                    *p = m;
                }
            }
        };
        let undo = self.undo.iter_mut().map(|s| (s, false));
        for (s, undone) in undo.chain(self.redo.iter_mut().map(|s| (s, true))) {
            match s {
                Step::Renamed { dir, .. } => fix(dir, true),
                // Made and not undone, or deleted and brought back: there.
                Step::Made { paths, .. } if !undone => paths.iter_mut().for_each(|p| fix(p, true)),
                Step::Recycled { paths } if undone => paths.iter_mut().for_each(|p| fix(p, true)),
                Step::Made { .. } | Step::Recycled { .. } => {} // in the Recycle Bin
                Step::ArchiveChanged { archive, made, .. } => {
                    fix(archive, true);
                    if !undone {
                        made.iter_mut().for_each(|p| fix(p, true));
                    }
                }
                Step::Moved { pairs } => pairs.iter_mut().for_each(|(a, b)| {
                    fix(a, undone);
                    fix(b, !undone);
                }),
            }
        }
    }
}

/// A step no key can reach any more: an archive's other version (which can be as big as the
/// archive) is removed from Glint's temporary folder.
fn forget(step: Step) {
    if let Step::ArchiveChanged { other, .. } = step {
        let _ = std::fs::remove_file(&other);
        if let Some(dir) = std::path::Path::new(&other).parent() {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_and_redo_turn_each_step_around() {
        let r = Step::Renamed { dir: "C:\\x".into(), from: "a.txt".into(), to: "b.txt".into() };
        assert!(matches!(r.undo_job(), Job::Rename { ref path, ref new_name } if path == "C:\\x\\b.txt" && new_name == "a.txt"));
        assert!(matches!(r.redo_job(), Job::Rename { ref path, ref new_name } if path == "C:\\x\\a.txt" && new_name == "b.txt"));
        let m = Step::Moved { pairs: vec![("C:\\x\\a".into(), "D:\\y\\a".into())] };
        assert!(matches!(m.undo_job(), Job::MoveEach { ref pairs } if pairs[0] == ("D:\\y\\a".to_string(), "C:\\x\\a".to_string())));
        let c = Step::Made { paths: vec!["C:\\x\\a - Copy.txt".into()], what: "copy" };
        assert!(matches!(c.undo_job(), Job::Delete { recycle: true, .. }));
        assert!(matches!(c.redo_job(), Job::Restore { .. }));
        let d = Step::Recycled { paths: vec!["C:\\x\\a.txt".into()] };
        assert!(matches!(d.undo_job(), Job::Restore { .. }));
        assert!(matches!(d.redo_job(), Job::Delete { recycle: true, .. }));
    }

    /// Three moved, one of them can't go back: the two that did go on the redo list, the one
    /// left stays to undo.
    #[test]
    fn a_partly_done_undo_is_split_into_what_went_and_what_is_left() {
        let pair = |n: &str| (format!("C:\\src\\{n}"), format!("C:\\dst\\{n}"));
        let step = Step::Moved { pairs: vec![pair("one"), pair("two"), pair("three")] };
        let back = |n: &str| (format!("C:\\DST\\{n}"), format!("C:\\src\\{n}"));
        let did = Step::Moved { pairs: vec![back("one"), back("three")] };
        assert_eq!(split_partial(&step, false, Some(&did)), Some((Step::Moved { pairs: vec![pair("one"), pair("three")] }, Step::Moved { pairs: vec![pair("two")] })));
        // Redo: the job's pairs go the step's way.
        let did = Step::Moved { pairs: vec![pair("two")] };
        assert_eq!(split_partial(&step, true, Some(&did)), Some((Step::Moved { pairs: vec![pair("two")] }, Step::Moved { pairs: vec![pair("one"), pair("three")] })));
        // Nothing went, or something the step doesn't hold: no split.
        assert_eq!(split_partial(&step, false, None), None);
        assert_eq!(split_partial(&step, false, Some(&Step::Moved { pairs: vec![back("one"), ("C:\\x".into(), "C:\\y".into())] })), None);
        // Copies sent back to the bin, and deleted items restored.
        let made = Step::Made { paths: vec!["C:\\a".into(), "C:\\b".into()], what: "copy" };
        let did = Step::Recycled { paths: vec!["C:\\a".into()] };
        assert_eq!(split_partial(&made, false, Some(&did)), Some((Step::Made { paths: vec!["C:\\a".into()], what: "copy" }, Step::Made { paths: vec!["C:\\b".into()], what: "copy" })));
        let binned = Step::Recycled { paths: vec!["C:\\a".into(), "C:\\b".into()] };
        let did = Step::Made { paths: vec!["C:\\b".into()], what: "restore" };
        assert_eq!(split_partial(&binned, false, Some(&did)), Some((Step::Recycled { paths: vec!["C:\\b".into()] }, Step::Recycled { paths: vec!["C:\\a".into()] })));
        assert_eq!(split_partial(&binned, false, Some(&Step::Made { paths: binned_paths(&binned), what: "restore" })), None, "all went");
    }

    fn binned_paths(s: &Step) -> Vec<String> {
        match s {
            Step::Recycled { paths } => paths.clone(),
            _ => Vec::new(),
        }
    }

    #[test]
    fn a_new_folder_with_things_put_in_it_is_noticed() {
        let dir = std::env::temp_dir().join(format!("glint-undo-test-grown-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let work = dir.join("Work");
        std::fs::create_dir_all(&work).unwrap();
        let file = dir.join("New text file.txt");
        std::fs::write(&file, "").unwrap();
        let folder = Step::Made { paths: vec![work.to_string_lossy().into_owned()], what: "new folder" };
        let text = Step::Made { paths: vec![file.to_string_lossy().into_owned()], what: "new text file" };
        assert_eq!((folder.grown_since_made(), text.grown_since_made()), (None, None), "still empty");
        std::fs::write(work.join("notes-test.txt"), "hello").unwrap();
        std::fs::write(&file, "typed").unwrap();
        assert_eq!(folder.grown_since_made().as_deref(), Some("Work"));
        assert_eq!(text.grown_since_made().as_deref(), Some("New text file.txt"));
        // A copy is as it was made: not asked about.
        assert_eq!(Step::Made { paths: vec![work.to_string_lossy().into_owned()], what: "copy" }.grown_since_made(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn renames_and_moves_say_what_went_where() {
        let r = Step::Renamed { dir: "C:\\x".into(), from: "a.txt".into(), to: "b.txt".into() };
        assert_eq!(r.moves(), vec![("C:\\x\\a.txt".to_string(), "C:\\x\\b.txt".to_string())]);
        let m = Step::Moved { pairs: vec![("C:\\x\\a".into(), "D:\\y\\a".into())] };
        assert_eq!(m.moves(), vec![("C:\\x\\a".to_string(), "D:\\y\\a".to_string())]);
        // A copy moved nothing.
        assert!(Step::Made { paths: vec!["C:\\x\\a - Copy.txt".into()], what: "copy" }.moves().is_empty());
        assert!(Step::Recycled { paths: vec!["C:\\x\\a.txt".into()] }.moves().is_empty());
    }

    #[test]
    fn a_new_action_clears_redo_and_the_list_is_kept_short() {
        let mut h = History::default();
        let step = |n: usize| Step::Recycled { paths: vec![format!("C:\\{n}.txt")] };
        for n in 0..KEPT + 5 {
            h.done(step(n));
        }
        assert_eq!(h.undo.len(), KEPT);
        let s = h.take_undo().unwrap();
        h.undone(s);
        assert!(h.can_redo());
        h.done(step(99));
        assert!(!h.can_redo(), "a new action ends what could be redone");
    }

    /// A rename, then a long paste starts; Ctrl+Z (of the rename) while it copies; the paste ends:
    /// Ctrl+Y can still redo the rename.
    #[test]
    fn a_job_that_ends_after_an_undo_keeps_the_redo() {
        let mut h = History::default();
        let rename = Step::Renamed { dir: "C:\\x".into(), from: "x.txt".into(), to: "y.txt".into() };
        h.done(rename.clone());
        let started = h.changes();
        let s = h.take_undo().unwrap();
        h.undone(s);
        let paste = Step::Made { paths: vec!["C:\\x\\big".into()], what: "copy" };
        h.done_since(paste.clone(), started);
        assert_eq!(h.next_undo(), Some(&paste));
        assert_eq!(h.take_redo(), Some(rename.clone()), "the undone rename can still be redone");
        // A job started after the undo is a new action as usual: redo goes.
        h.undone(rename);
        let started = h.changes();
        h.done_since(paste, started);
        assert!(!h.can_redo());
    }

    /// Ctrl+Z with nothing to undo (or one asked about and answered No) while a long paste runs:
    /// nothing went on the redo list meanwhile, so the paste ends what could be redone before it,
    /// as any new action does.
    #[test]
    fn a_ctrl_z_that_undid_nothing_doesnt_keep_the_old_redo() {
        let mut h = History::default();
        let rename = Step::Renamed { dir: "C:\\x".into(), from: "x.txt".into(), to: "y.txt".into() };
        h.done(rename.clone());
        let s = h.take_undo().unwrap();
        h.undone(s);
        let paste = Step::Made { paths: vec!["C:\\x\\big".into()], what: "copy" };
        let started = h.changes();
        assert!(h.take_undo().is_none(), "nothing to undo");
        h.done_since(paste.clone(), started);
        assert!(!h.can_redo(), "the rename was undone before the paste was asked for");
        // Asked about and answered No: the step goes back, nothing was undone.
        h.undone(rename);
        let started = h.changes();
        let s = h.take_undo().unwrap();
        h.redone(s);
        h.done_since(paste, started);
        assert!(!h.can_redo());
    }

    #[test]
    fn steps_follow_a_renamed_folder() {
        let mut h = History::default();
        h.done(Step::Made { paths: vec!["C:\\x\\sub\\a.txt".into()], what: "copy" });
        h.folder_moved("C:\\x", "C:\\y");
        assert_eq!(h.next_undo(), Some(&Step::Made { paths: vec!["C:\\y\\sub\\a.txt".into()], what: "copy" }));
    }

    /// Ctrl+Z, Ctrl+Y and Ctrl+Z again, back and forth: each key takes the newest step of its list.
    #[test]
    fn a_long_chain_of_undo_and_redo_keeps_the_order() {
        let mut h = History::default();
        let step = |n: usize| Step::Renamed { dir: "C:\\x".into(), from: format!("{n}.txt"), to: format!("{}.txt", n + 1) };
        for n in 0..3 {
            h.done(step(n));
        }
        // (As app/files.rs does once each job worked.)
        let undo = |h: &mut History| {
            let s = h.take_undo().expect("something to undo");
            h.undone(s.clone());
            s
        };
        let redo = |h: &mut History| {
            let s = h.take_redo().expect("something to redo");
            h.redone(s.clone());
            s
        };
        assert_eq!(undo(&mut h), step(2));
        assert_eq!(undo(&mut h), step(1));
        assert_eq!(redo(&mut h), step(1));
        assert_eq!(undo(&mut h), step(1), "undo after redo turns the same step around again");
        assert_eq!(undo(&mut h), step(0));
        assert!(!h.can_undo() && h.take_undo().is_none());
        assert_eq!((redo(&mut h), redo(&mut h), redo(&mut h)), (step(0), step(1), step(2)));
        assert!(!h.can_redo() && h.take_redo().is_none());
        // An undo whose job didn't work goes on neither list: the next Ctrl+Z is the one before.
        h.take_undo();
        assert_eq!(h.next_undo(), Some(&step(1)));
        assert!(!h.can_redo());
        // Redoing never makes the list longer than KEPT either.
        for n in 10..10 + KEPT {
            h.done(step(n));
        }
        h.undone(step(99));
        let s = h.take_redo().unwrap();
        h.redone(s);
        assert_eq!(h.undo.len(), KEPT);
        assert_eq!(h.next_undo(), Some(&step(99)));
    }

    #[test]
    fn steps_follow_a_moved_folder_but_not_one_whose_name_only_starts_the_same() {
        let mut h = History::default();
        h.done(Step::Moved { pairs: vec![("C:\\x\\a.txt".into(), "D:\\X\\in\\a.txt".into()), ("C:\\x2\\b.txt".into(), "D:\\x\\b.txt".into())] });
        h.done(Step::Renamed { dir: "D:\\x\\in".into(), from: "c".into(), to: "d".into() });
        h.done(Step::Recycled { paths: vec!["D:\\xy\\e.txt".into(), "D:\\x".into()] });
        // The newest was undone: it's on the redo list, which follows too.
        let s = h.take_undo().unwrap();
        h.undone(s);
        h.folder_moved("D:\\x", "E:\\new");
        assert_eq!(h.take_redo(), Some(Step::Recycled { paths: vec!["D:\\xy\\e.txt".into(), "E:\\new".into()] }), "D:\\xy isn't inside D:\\x");
        assert_eq!(h.take_undo(), Some(Step::Renamed { dir: "E:\\new\\in".into(), from: "c".into(), to: "d".into() }));
        // Both ends of a move, in any capitals; the item that came from elsewhere keeps that.
        let moved = vec![("C:\\x\\a.txt".to_string(), "E:\\new\\in\\a.txt".to_string()), ("C:\\x2\\b.txt".to_string(), "E:\\new\\b.txt".to_string())];
        assert_eq!(h.take_undo(), Some(Step::Moved { pairs: moved }));
    }

    /// Del on report.docx, then "report (2).docx" renamed to "report.docx", Ctrl+Z (the rename back
    /// follows the item: app/files.rs) and Ctrl+Z again: that still brings back the deleted one. And
    /// Ctrl+Y, Ctrl+Y and Ctrl+Z, Ctrl+Z again, back and forth.
    #[test]
    fn a_rename_back_doesnt_move_what_is_in_the_recycle_bin() {
        let mut h = History::default();
        let deleted = Step::Recycled { paths: vec!["C:\\x\\report.docx".into(), "C:\\x\\report.docx\\in.txt".into()] };
        let rename = Step::Renamed { dir: "C:\\x".into(), from: "report (2).docx".into(), to: "report.docx".into() };
        h.done(deleted.clone());
        h.done(rename.clone());
        for _ in 0..2 {
            // Ctrl+Z of the rename.
            let s = h.take_undo().unwrap();
            h.folder_moved("C:\\x\\report.docx", "C:\\x\\report (2).docx");
            h.undone(s);
            assert_eq!(h.next_undo(), Some(&deleted), "the deleted one, at the path the bin knows");
            // Ctrl+Z of the delete, then Ctrl+Y of it and of the rename.
            let s = h.take_undo().unwrap();
            assert_eq!(s, deleted);
            h.undone(s);
            let s = h.take_redo().unwrap();
            assert_eq!(s, deleted);
            h.redone(s);
            let s = h.take_redo().unwrap();
            h.folder_moved("C:\\x\\report (2).docx", "C:\\x\\report.docx");
            h.redone(s);
            assert_eq!(h.undo, vec![deleted.clone(), rename.clone()]);
        }
        // Brought back from the bin, it's there: a rename of it then does follow (Ctrl+Y finds it).
        let s = h.take_undo().unwrap();
        h.folder_moved("C:\\x\\report.docx", "C:\\x\\report (2).docx");
        h.undone(s);
        let s = h.take_undo().unwrap();
        h.undone(s);
        h.folder_moved("C:\\X\\Report.docx", "C:\\x\\kept.docx");
        assert_eq!(h.take_redo(), Some(Step::Recycled { paths: vec!["C:\\x\\kept.docx".into(), "C:\\x\\kept.docx\\in.txt".into()] }));
    }

    /// Exactly the path an item was moved away from (or what a copy made and Ctrl+Z sent to the bin)
    /// is something else now: it doesn't follow. A folder above it does.
    #[test]
    fn only_items_that_are_there_follow_by_their_own_path() {
        let mut h = History::default();
        h.done(Step::Moved { pairs: vec![("C:\\a\\x.txt".into(), "D:\\b\\x.txt".into())] });
        h.done(Step::Made { paths: vec!["C:\\a\\copy.txt".into()], what: "copy" });
        let s = h.take_undo().unwrap();
        h.undone(s); // the copy is in the bin now
        h.folder_moved("C:\\a\\x.txt", "C:\\a\\y.txt");
        h.folder_moved("D:\\b\\x.txt", "D:\\b\\z.txt");
        h.folder_moved("C:\\a\\copy.txt", "C:\\a\\other.txt");
        assert_eq!(h.take_redo(), Some(Step::Made { paths: vec!["C:\\a\\copy.txt".into()], what: "copy" }));
        assert_eq!(h.next_undo(), Some(&Step::Moved { pairs: vec![("C:\\a\\x.txt".into(), "D:\\b\\z.txt".into())] }));
        h.folder_moved("C:\\a", "C:\\a2");
        assert_eq!(h.next_undo(), Some(&Step::Moved { pairs: vec![("C:\\a2\\x.txt".into(), "D:\\b\\z.txt".into())] }), "the folder it came from was renamed");
        // Undone: now it's back where it came from, and that end follows.
        let s = h.take_undo().unwrap();
        h.undone(s);
        h.folder_moved("C:\\a2\\x.txt", "C:\\a2\\w.txt");
        h.folder_moved("D:\\b\\z.txt", "D:\\b\\v.txt");
        assert_eq!(h.take_redo(), Some(Step::Moved { pairs: vec![("C:\\a2\\w.txt".into(), "D:\\b\\z.txt".into())] }));
    }

    #[test]
    fn the_status_bar_says_what_was_undone() {
        let r = Step::Renamed { dir: "C:\\x".into(), from: "a.txt".into(), to: "b.txt".into() };
        assert_eq!(r.describe(), "renaming \u{201c}a.txt\u{201d}");
        // Renamed many at once: each stayed in its folder.
        let many = Step::Moved { pairs: vec![("C:\\x\\a.jpg".into(), "C:\\x\\Holiday 1.jpg".into()), ("C:\\x\\b.jpg".into(), "C:\\x\\Holiday 2.jpg".into())] };
        assert_eq!(many.describe(), "renaming 2 items");
        // Up to the drive's root is a move.
        assert_eq!(Step::Moved { pairs: vec![("C:\\x\\a.jpg".into(), "C:\\a.jpg".into())] }.describe(), "moving \u{201c}a.jpg\u{201d}");
        assert_eq!(Step::Made { paths: vec!["C:\\x\\New folder".into()], what: "new folder" }.describe(), "making \u{201c}New folder\u{201d}");
        assert_eq!(Step::Recycled { paths: vec!["C:\\a".into(), "C:\\b".into(), "C:\\c".into()] }.describe(), "deleting 3 items");
    }
}
