//! The file commands of the app state: copy, cut, paste, delete, rename, new folder and new text
//! file (Ctrl+C / Ctrl+X / Ctrl+V, Del, Shift+Del, F2, Ctrl+Shift+N, and the right-click menu), and
//! the right-click menu's Extract, Compress and Tag (colour tags, which follow what Glint moves and
//! renames: tags.rs).
//!
//! The work itself is done by fileops.rs on background threads. This part decides what to do -
//! nothing in This PC, a question first before deleting for good - and when a job is done, reads
//! the changed folders again with the new or renamed items selected (and a new folder's name box
//! open). The folder watch (watch.rs) sees the same changes and reads the folder again too; that
//! read is merged in by name, so it keeps what was selected here.

use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;

use super::{wake, AppState, Loaded, Tab};
use crate::fileops::dragdrop::{self, Dest, Plan, Signal};
use crate::fileops::pictures::Target;
use crate::fileops::{self, is_full_item_path, same_path, DropHow, Job, check_name, dotted_extension, items_text, NameCheck, Outcome};
use crate::folder::{parent, file_name, join, EntryKind};
use crate::sidebar::extraplaces::is_tag_page;
use crate::keymap::{self, Action};
use crate::tags::Tag;
use crate::ui::MenuAbout;

/// The status-bar note for file commands in This PC.
pub const THIS_PC_NOTE: &str = "This PC only holds drives. Open a drive or folder first.";
/// What pasting or making something on a tag's page says.
const TAG_PAGE_NOTE: &str = "This page only shows what has the tag. Open a folder first.";
/// The status-bar note for what can't be done inside a .zip or .7z.
pub const ARCHIVE_NOTE: &str = "That can't be done inside a zip, 7z or rar file.";

/// How long a name box waits for its item to turn up in the list (a new folder being read).
const RENAME_WAIT: Duration = Duration::from_secs(3);
/// How long Glint waits for the item Windows' "New ›" makes, to open its name box.
const APPEAR_WAIT: Duration = Duration::from_secs(3);

/// A question for the person before something that can't easily be undone. ask.rs shows it; the
/// answer comes back through [`AppState::answer`].
pub struct Question {
    /// Tells questions apart (a new one starts with its yes button in focus).
    pub id: u64,
    pub title: String,
    pub text: String,
    /// The label of the yes button ("DELETE").
    pub yes: &'static str,
    job: Job,
    after: AfterJob,
}

/// What the tab that started a job wants once it's done.
#[derive(Clone, Debug)]
pub(super) struct AfterJob {
    tab_id: u64,
    /// After a delete: the item the selection moves to.
    select_next: Option<String>,
    /// After a rename: the old name.
    renamed_from: Option<String>,
    /// The job is Ctrl+Z (false) or Ctrl+Y (true) for this step (undo.rs): once it worked, the step
    /// goes on the other list.
    history: Option<(bool, crate::fileops::undo::Step)>,
    /// A delete for good: what it deletes, whose colour tags go once it's done (tags.rs).
    deleted: Vec<String>,
    /// The undo list's [`crate::fileops::undo::History::changes`] when the job started (set by
    /// `start_job`): a Ctrl+Z pressed while it ran keeps its redo.
    history_at: u64,
}

impl AfterJob {
    pub(super) fn new(tab_id: u64) -> AfterJob {
        AfterJob { tab_id, select_next: None, renamed_from: None, history: None, deleted: Vec::new(), history_at: 0 }
    }

    /// The job starts now (see `history_at`).
    pub(super) fn starting(self, history: &crate::fileops::undo::History) -> AfterJob {
        AfterJob { history_at: history.changes(), ..self }
    }
}

/// The items Glint cut to the clipboard, drawn faded while they're still there (as Explorer does).
pub(super) struct CutMark {
    /// The clipboard's change counter right after they were put there.
    seq: u32,
    folder: String,
    /// Their names in lower case.
    names: HashSet<String>,
}

/// Items cut inside a .zip or .7z (Ctrl+X there). Nothing goes on the clipboard for them: a paste in
/// Glint moves them, into a real folder or another folder of the same archive.
#[derive(Clone, Debug)]
pub(super) struct ArchiveCut {
    /// The clipboard's change counter once it was emptied for them: anything copied since wins.
    seq: u32,
    archive: String,
    /// Their paths inside it.
    items: Vec<String>,
}

/// Items to select when a tab's next listing of `dir` arrives (after a paste, rename or delete).
#[derive(Clone, Debug)]
pub(super) struct PendingSelect {
    dir: String,
    names: Vec<String>,
    /// Select only these (otherwise they are added to what stays selected).
    exclusive: bool,
}

/// Windows' own "New ›" (in Windows' items of the empty-space menu) is making something in `dir`:
/// the names that were there before, to find the one new item.
pub(super) struct Appear {
    dir: String,
    before: HashSet<String>,
    until: Instant,
}

/// Open the name box on an item of the tab's folder `dir`: a new folder, or a rename to try again
/// with what was typed (`text`). The file list does it on its next frame (list.rs).
#[derive(Clone, Debug)]
pub struct RenameRequest {
    pub dir: String,
    pub name: String,
    pub text: Option<String>,
    made: Instant,
}

impl RenameRequest {
    fn new(dir: &str, name: &str, text: Option<&str>) -> RenameRequest {
        RenameRequest { dir: dir.to_string(), name: name.to_string(), text: text.map(str::to_string), made: Instant::now() }
    }

    /// Too old to act on: the item never showed up.
    pub fn expired(&self) -> bool {
        self.made.elapsed() > RENAME_WAIT
    }
}

impl AppState {
    /// The selected items' full paths, to work on. Never the folder itself, never drives.
    pub(super) fn chosen(&self) -> Vec<String> {
        let t = self.tab();
        t.selected_entries()
            .into_iter()
            .map(|i| &t.folder.entries[i])
            .filter(|e| e.kind != EntryKind::Drive)
            .map(|e| e.path_in(&t.folder.path))
            .collect()
    }

    /// File commands work in real folders only: This PC holds drives, and the Recycle Bin's rows are
    /// deleted items (app/bin.rs deals with those). Nothing happens either while the list says
    /// "Loading…" (the rows on screen aren't the folder's). What a search of every drive found in
    /// This PC is real files, worked on like any search results.
    pub(super) fn files_here(&mut self) -> bool {
        if self.tab().path.is_empty() && !self.tab().is_searching() {
            self.say(THIS_PC_NOTE);
            return false;
        }
        // (A tag's page lists real files, worked on like search results.)
        let place = |p: &str| crate::folder::is_place(p) && !is_tag_page(p);
        if place(&self.tab().path) || place(&self.tab().folder.path) {
            return false;
        }
        if crate::archive::split(&self.tab().path).is_some() {
            self.say(ARCHIVE_NOTE);
            return false;
        }
        if self.tab().folder.last_seen.is_some() {
            self.say("This folder is offline. Its last seen files can't be changed.");
            return false;
        }
        !self.tab().waiting_long()
    }

    /// Home's items (recent.rs) are real files and folders, so Ctrl+C, Ctrl+X and Del work on them
    /// there too - but its Quick access folders (Desktop, Documents…) are only ever copied from
    /// Home, never cut or deleted. The selected ones that can be, or None when the tab isn't Home.
    fn home_chosen(&mut self, copying: bool) -> Option<Vec<String>> {
        let t = self.tab();
        let parts = t.folder.home.as_deref().filter(|_| same_path(&t.path, &t.folder.path) && !t.waiting_long())?;
        let chosen = t.selected_entries();
        let paths: Vec<String> = chosen.iter().filter(|&&i| copying || i >= parts.recent).map(|&i| t.folder.entries[i].path_in(&t.folder.path)).collect();
        if paths.is_empty() && !chosen.is_empty() {
            self.say("Folders in Quick access can only be copied here, not moved or deleted.");
        }
        Some(paths)
    }

    /// Why the items of the archive folder on screen can't be cut, renamed or deleted (one inside
    /// another archive, or one with password-protected items), as reading it found. The menu greys
    /// those out; the keys say this instead.
    pub fn archive_cant_change(&self) -> Option<&'static str> {
        crate::archive::cant_change(&self.tab().folder.path)
    }

    /// The selected items inside the archive on screen, as (archive file, their paths inside it),
    /// when the tab is inside a .zip or .7z.
    fn archive_chosen(&self) -> Option<(String, Vec<String>)> {
        let t = self.tab();
        let (archive, inner) = crate::archive::split(&t.folder.path)?;
        let items = t.selected_entries().iter().map(|&i| join_inner(&inner, &t.folder.entries[i].name)).collect();
        Some((archive, items))
    }

    /// Takes `items` out of `archive` into Glint's temporary folder for it, on a background thread,
    /// then opens the first (or shows "Open with" for it) or puts them all on the clipboard.
    pub(super) fn extract_then(&mut self, archive: String, items: Vec<String>, then: super::Then) -> bool {
        let (tx, hwnd) = (self.tx.clone(), self.hwnd.clone());
        let started = crate::shell::background("take out of archive", move || {
            let _com = crate::shell::ComGuard::init();
            let _ = crate::archive::take_ask();
            let result = crate::archive::temp_dir_for(&archive).and_then(|dir| crate::archive::extract(&archive, &items, &dir));
            let ask = crate::archive::take_ask().map(|ask| (ask, archive, items));
            if tx.send(Loaded::Extracted { result, then, ask }).is_ok() {
                wake(&hwnd);
            }
        });
        if !started {
            self.say("Failed to start this. Try again.");
        }
        started
    }

    /// Items taken out of an archive arrived (see `extract_then`).
    pub(super) fn extracted(&mut self, result: Result<Vec<String>, String>, then: super::Then, ask: Option<(crate::archive::Ask, String, Vec<String>)>) {
        if let Some((ask, archive, items)) = ask {
            if let super::Then::Copy(turn) = then {
                if turn != self.clip_turn {
                    return;
                }
                self.taking_out = false;
            }
            if let Err(why) = &result {
                self.say(why.clone());
            }
            return self.ask_password(ask, super::forms::Retry::TakeOut { archive, items, then });
        }
        if let super::Then::Copy(turn) = then {
            // (Copied or cut again meanwhile: that's what's on the clipboard now.)
            if turn != self.clip_turn {
                return;
            }
            self.taking_out = false;
        }
        let paths = match result {
            Ok(p) if !p.is_empty() => p,
            Ok(_) => return self.say("There was nothing to extract."),
            Err(why) => return self.say(why),
        };
        if then == super::Then::OpenWith {
            return crate::shell::open_with(self.owner(), &paths[0]);
        }
        if then == super::Then::Open {
            // (An archive in the archive isn't taken out to be opened: it's looked into at its
            // path there, see `open_entry`.)
            return crate::shell::open(&paths[0]);
        }
        // Something was copied in another program meanwhile (Glint left the clipboard empty): that
        // stays on the clipboard, it isn't replaced.
        if !fileops::clipboard_is_empty() {
            return self.say(format!("Cancelled copying {} because you copied something else.", items_text(&paths)));
        }
        let hwnd = HWND(self.hwnd.load(Ordering::SeqCst) as *mut _);
        match fileops::put_files(hwnd, &paths, false) {
            Some(_) => self.say(format!("Copied {}.", items_text(&paths))),
            None => self.say("The clipboard is busy. Try again."),
        }
    }

    /// Right-click > Extract here / Extract to "Name": the selected .zip or .7z is unpacked into its
    /// folder (`own_folder`: into a new folder named after it there), in the copy queue. What it
    /// made is selected once it's done, and Ctrl+Z sends it to the Recycle Bin.
    pub(super) fn extract_archive(&mut self, own_folder: bool) {
        if !self.files_here() {
            return;
        }
        let t = self.tab();
        let archive = match t.selected_entries().as_slice() {
            [i] => Some(&t.folder.entries[*i]).filter(|e| e.kind == EntryKind::File && crate::archive::is_archive_name(&e.name)).map(|e| e.path_in(&t.folder.path)),
            _ => None,
        };
        let Some(archive) = archive else { return self.say("Select one zip, 7z or rar file first.") };
        let after = AfterJob::new(self.tab().id);
        self.start_job(Job::Extract { archive, own_folder }, after);
    }

    /// Right-click > Extract selected… / Extract all… inside a .zip or .7z: Windows' folder picker
    /// asks where to (starting at the archive's folder), then it's extracted there in the copy queue.
    pub(super) fn extract_inside(&mut self, all: bool) {
        let Some((archive, items)) = self.archive_chosen() else { return };
        if !all && items.is_empty() {
            return self.say("Select what to extract first.");
        }
        if self.tab().waiting_long() {
            return;
        }
        let start = parent(&archive).unwrap_or_default();
        if let Some(dest) = pick_folder(self.owner().hwnd(), &start) {
            self.extract_inside_to(all, items, dest);
        }
    }

    /// `extract_inside` once the folder is picked: the job for `items` (paths inside the archive
    /// on screen) or, with `all`, for everything in that archive.
    fn extract_inside_to(&mut self, all: bool, items: Vec<String>, dest: String) {
        let Some((archive, at)) = crate::archive::split(&self.tab().folder.path) else { return };
        let items = if all { Vec::new() } else { items };
        let after = AfterJob::new(self.tab().id);
        self.start_job(Job::ExtractInto { archive, at, items, dest }, after);
    }

    /// Right-click > Compress > To zip, To 7z or To rar: the selected items go into one new archive
    /// next to them, in the copy queue. It's selected once it's made, and Ctrl+Z sends it to the
    /// Recycle Bin.
    pub(super) fn compress(&mut self, format: crate::archive::Format) {
        if !self.files_here() {
            return;
        }
        let paths = self.chosen();
        if paths.is_empty() {
            return self.say("Select what to compress first.");
        }
        let after = AfterJob::new(self.tab().id);
        self.start_job(Job::Compress { paths, format, password: None, split: crate::fileops::Split::Files(1) }, after);
    }

    /// What Convert can make of these items of the list (entries of the tab's listing): their
    /// paths and the kinds to offer. None unless every one is a picture, in a place where Compress
    /// is offered too (not the Recycle Bin, Home, This PC or inside an archive).
    pub fn convert_sources(&self, items: &[usize]) -> Option<(Vec<String>, Vec<Target>)> {
        let t = self.tab();
        let at = &t.folder.path;
        let elsewhere = (at.is_empty() && !t.is_searching()) || crate::fileops::recycle::is_bin(at) || crate::home::recent::is_recent(at);
        if elsewhere || crate::archive::split(at).is_some() || t.waiting_long() {
            return None;
        }
        let entries = items.iter().map(|&i| &t.folder.entries[i]);
        if entries.clone().any(|e| e.kind == EntryKind::Drive || e.is_container()) {
            return None;
        }
        let targets = crate::fileops::pictures::targets(entries.clone().map(|e| e.name.as_ref()));
        (!targets.is_empty()).then(|| (entries.map(|e| e.path_in(at)).collect(), targets))
    }

    /// Right-click > Convert, or a slice of the ring: each picture becomes a new file next to it
    /// (or all of them one PDF), in the copy queue. What's made is selected, and Ctrl+Z sends it
    /// to the Recycle Bin.
    pub(super) fn convert(&mut self, paths: Vec<String>, to: Target) {
        if !self.files_here() {
            return;
        }
        if paths.is_empty() {
            return self.say("Select what to convert first.");
        }
        let after = AfterJob::new(self.tab().id);
        self.start_job(Job::Convert { paths, to }, after);
    }

    /// Ctrl+C / Ctrl+X: the selected items go on the clipboard as files, to be pasted here, in
    /// another folder or in File Explorer.
    pub(super) fn copy_files(&mut self, cut: bool) {
        if let Some((archive, items)) = self.archive_chosen().filter(|_| cut) {
            if let Some(why) = self.archive_cant_change() {
                return self.say(why);
            }
            return self.cut_in_archive(archive, items);
        }
        // Inside a .zip or .7z: copying takes the items out first (they're files on the clipboard
        // only once they're real files); cutting would change the archive.
        if let Some((archive, items)) = self.archive_chosen().filter(|_| !cut) {
            if items.is_empty() {
                self.say("Select what to copy first.");
            } else {
                // Meanwhile the clipboard is empty: Ctrl+V mustn't paste (or move) what was on it.
                // (And when they're out, they only go on it if it's still empty: see `extracted`.)
                if !fileops::clear_clipboard(HWND(self.hwnd.load(Ordering::SeqCst) as *mut _)) {
                    return self.say("The clipboard is busy. Try again.");
                }
                self.cut = None;
                self.clip_turn = self.clip_turn.wrapping_add(1);
                self.taking_out = self.extract_then(archive, items, super::Then::Copy(self.clip_turn));
            }
            return;
        }
        let paths = match self.home_chosen(!cut) {
            Some(paths) => paths,
            None if self.files_here() => self.chosen(),
            None => return,
        };
        if paths.is_empty() {
            if self.tab().selected_entries().is_empty() {
                self.say(if cut { "Select what to cut first." } else { "Select what to copy first." });
            }
            return;
        }
        let hwnd = HWND(self.hwnd.load(Ordering::SeqCst) as *mut _);
        let Some(seq) = fileops::put_files(hwnd, &paths, cut) else {
            self.say("The clipboard is busy. Try again.");
            return;
        };
        self.clip_turn = self.clip_turn.wrapping_add(1);
        self.taking_out = false;
        let t = self.tab();
        // Faded by name in their folder - not search results or a tag's page, whose names can repeat
        // across the folders they come from, nor items of folders open in the tree view (app/tree.rs).
        let own = t.selected_entries().iter().all(|&i| !t.tree.is_open() || t.folder.entries[i].target().is_none());
        self.cut = (cut && !t.is_searching() && own && t.folder.home.is_none() && !is_tag_page(&t.folder.path)).then(|| CutMark {
            seq,
            folder: t.folder.path.clone(),
            names: t.selected_entries().iter().map(|&i| t.folder.entries[i].lower.to_string()).collect(),
        });
        self.say(format!("{} {}.", if cut { "Cut" } else { "Copied" }, items_text(&paths)));
    }

    /// Ctrl+X inside a .zip or .7z: the items are marked to be moved by the next Ctrl+V in Glint
    /// (and drawn faded meanwhile). The clipboard is emptied, so nothing older is pasted instead.
    fn cut_in_archive(&mut self, archive: String, items: Vec<String>) {
        if items.is_empty() {
            return self.say("Select what to cut first.");
        }
        if self.tab().waiting_long() {
            return;
        }
        if !fileops::clear_clipboard(HWND(self.hwnd.load(Ordering::SeqCst) as *mut _)) {
            return self.say("The clipboard is busy. Try again.");
        }
        self.clip_turn = self.clip_turn.wrapping_add(1);
        self.taking_out = false;
        let seq = fileops::clipboard_sequence();
        let t = self.tab();
        self.cut = Some(CutMark { seq, folder: t.folder.path.clone(), names: t.selected_entries().iter().map(|&i| t.folder.entries[i].lower.to_string()).collect() });
        let paste = self.keys(Action::Paste);
        self.say(cut_in_archive_note(&items, &archive, &paste));
        self.archive_cut = Some(ArchiveCut { seq, archive, items });
    }

    /// Ctrl+V: the files on the clipboard (from Glint or File Explorer) are copied here - or moved,
    /// when they were cut. `into`: a folder in the list instead (right-click > Paste into folder).
    /// Into a .zip or .7z, they're added to it.
    pub(super) fn paste(&mut self, into: Option<String>) {
        if self.taking_out {
            return self.say("Still extracting. Try again in a moment.");
        }
        let dest = into.clone().unwrap_or_else(|| self.tab().path.clone());
        let dest_archive = crate::archive::split(&dest);
        // Items cut inside an archive, while nothing else was copied since.
        if let Some(cut) = self.archive_cut.clone().filter(|c| c.seq == fileops::clipboard_sequence()) {
            let job = match dest_archive {
                Some((archive, inner)) if same_path(&archive, &cut.archive) => Job::ArchiveChange { archive, change: crate::archive::Change::Move { items: cut.items, into: inner }, recycle: Vec::new() },
                Some(_) => return self.say("Items cut in an archive can be pasted in a folder, or in another folder of the same archive."),
                None if !self.files_here() => return,
                None if dest.is_empty() => return self.say(THIS_PC_NOTE),
                None if is_tag_page(&dest) => return self.say(TAG_PAGE_NOTE),
                None => Job::TakeOut { archive: cut.archive, items: cut.items, dest },
            };
            if self.tab().waiting_long() {
                return;
            }
            self.archive_cut = None;
            self.cut = None;
            let after = AfterJob::new(self.tab().id);
            self.start_job(job, after);
            return;
        }
        if let Some((archive, inner)) = dest_archive {
            if self.tab().waiting_long() {
                return;
            }
            if !fileops::clipboard_has_files() {
                return self.say("There are no files on the clipboard to paste.");
            }
            let after = AfterJob::new(self.tab().id);
            self.start_job(Job::PasteIntoArchive { archive, into: inner }, after);
            return;
        }
        if !self.files_here() {
            return;
        }
        // (In This PC's search results only into a folder among them: This PC itself holds drives.)
        if into.is_none() && self.tab().path.is_empty() {
            self.say(THIS_PC_NOTE);
            return;
        }
        if into.is_none() && is_tag_page(&self.tab().path) {
            self.say(TAG_PAGE_NOTE);
            return;
        }
        if !fileops::clipboard_has_files() {
            self.say("There are no files on the clipboard to paste.");
            return;
        }
        let dest = into.unwrap_or_else(|| self.tab().path.clone());
        let after = AfterJob::new(self.tab().id);
        self.start_job(Job::Paste { dest }, after);
    }

    /// Del (to the Recycle Bin) and Shift+Del (`permanent`), asking first as the "Ask before
    /// deleting" setting says.
    pub(super) fn delete(&mut self, permanent: bool) {
        // Inside a .zip or .7z: out of the archive (Ctrl+Z puts it back, so it's asked as a move to
        // the Recycle Bin is).
        if let Some((archive, items)) = self.archive_chosen() {
            if items.is_empty() || self.tab().waiting_long() {
                return;
            }
            if let Some(why) = self.archive_cant_change() {
                return self.say(why);
            }
            let after = AfterJob { select_next: self.next_after_selection(), ..AfterJob::new(self.tab().id) };
            let title = format!("Delete {} from \u{201c}{}\u{201d}?", items_text(&items), file_name(&archive));
            let undo = self.keys(Action::Undo);
            let back = keymap::say_with(&undo, if items.len() == 1 { "{keys} brings it back." } else { "{keys} brings them back." }, if items.len() == 1 { "Undo brings it back." } else { "Undo brings them back." });
            let job = Job::ArchiveChange { archive, change: crate::archive::Change::Remove(items), recycle: Vec::new() };
            if self.settings.ask_before_deleting(false) {
                self.ask(title, back, "DELETE", job, after);
            } else {
                self.start_job(job, after);
            }
            return;
        }
        let paths = match self.home_chosen(false) {
            Some(paths) => paths,
            None if self.files_here() => self.chosen(),
            None => return,
        };
        if paths.is_empty() {
            return;
        }
        let after = AfterJob { select_next: self.next_after_selection(), ..AfterJob::new(self.tab().id) };
        self.delete_asking(paths, permanent, after);
    }

    /// Deletes `paths` (to the Recycle Bin, or for good with `permanent`), asking first as the "Ask
    /// before deleting" setting says. On a drive without a Recycle Bin (a USB stick, a network
    /// drive) a delete is for good either way, so it's asked as one.
    pub(super) fn delete_asking(&mut self, paths: Vec<String>, permanent: bool, after: AfterJob) {
        let what = items_text(&paths);
        let no_bin = !permanent && paths.iter().any(|p| !fileops::can_recycle(p));
        // (On a drive with a Recycle Bin, but a path too long for it.)
        let too_long = no_bin && paths.iter().all(|p| fileops::has_recycle_bin(p));
        // (Some on this PC's drive, some not: the ones that can still go to the Recycle Bin.)
        let recycle = !permanent && !paths.iter().all(|p| !fileops::can_recycle(p));
        let after = AfterJob { deleted: if recycle { Vec::new() } else { paths.clone() }, ..after };
        let job = Job::Delete { paths, recycle };
        if !self.settings.ask_before_deleting(permanent || no_bin) {
            self.start_job(job, after);
        } else if permanent || no_bin {
            let why = if too_long {
                "The path is too long for the Recycle Bin, so it can't be undone."
            } else if no_bin {
                "This drive has no Recycle Bin, so it can't be undone."
            } else {
                "This can't be undone."
            };
            self.ask(format!("Delete {what} permanently?"), why.into(), "DELETE", job, after);
        } else {
            self.ask(format!("Move {what} to the Recycle Bin?"), String::new(), "DELETE", job, after);
        }
    }

    /// Deletes these (full paths; not the selection) to the Recycle Bin: Disk space's menu.
    pub(super) fn delete_items(&mut self, paths: Vec<String>) {
        if !paths.is_empty() {
            let after = AfterJob::new(self.tab().id);
            self.delete_asking(paths, false, after);
        }
    }

    /// The item the selection goes to when the selected ones are deleted: the first one below them
    /// that isn't selected, else the one just above them (like Explorer).
    fn next_after_selection(&self) -> Option<String> {
        let t = self.tab();
        let picked = |row: usize| t.index_at(row).is_some_and(|i| t.is_selected(i));
        let first = (0..t.view.len()).find(|&r| picked(r))?;
        let last = (first..t.view.len()).rev().find(|&r| picked(r))?;
        let row = (last + 1..t.view.len()).find(|&r| !picked(r)).or(first.checked_sub(1))?;
        // (A tag's page: by its full path, as names can repeat there. See `plan_selection`.)
        if is_tag_page(&t.path) {
            return t.entry_at(row).and_then(|e| e.target().map(str::to_string));
        }
        // (Selected again by name in the folder: not an item of a folder open in the tree view.)
        t.entry_at(row).filter(|e| !(t.tree.is_open() && e.target().is_some())).map(|e| e.name.to_string())
    }

    /// Ctrl+Shift+N (`folder`) and New text file: made here, then selected with its name box open.
    pub(super) fn new_item(&mut self, folder: bool) {
        if let Some((archive, inner)) = crate::archive::split(&self.tab().path) {
            if self.tab().waiting_long() {
                return;
            }
            if !self.tab().filter.is_empty() {
                self.set_filter(String::new());
            }
            let after = AfterJob::new(self.tab().id);
            self.start_job(Job::ArchiveChange { archive, change: crate::archive::Change::New { into: inner, folder }, recycle: Vec::new() }, after);
            return;
        }
        if !self.files_here() {
            return;
        }
        if self.tab().path.is_empty() {
            self.say(THIS_PC_NOTE); // search results of every drive: no folder of its own to make it in
            return;
        }
        if is_tag_page(&self.tab().path) {
            self.say(TAG_PAGE_NOTE);
            return;
        }
        // The new item must be in sight to be named, and the filter might hide it (or search
        // results be on screen instead of the folder).
        if !self.tab().filter.is_empty() {
            self.set_filter(String::new());
        }
        let t = self.tab_mut();
        let dir = t.path.clone();
        let after = AfterJob::new(t.id);
        self.start_job(if folder { Job::NewFolder { dir } } else { Job::NewTextFile { dir } }, after);
    }

    /// What was typed in the name box: `from` in `dir` becomes `to`.
    pub(super) fn rename(&mut self, dir: String, from: String, to: String) {
        if dir.is_empty() {
            self.say(THIS_PC_NOTE);
            return;
        }
        let name = match check_name(&to) {
            NameCheck::Empty => return,
            NameCheck::Bad(why) => {
                // Say why, and open the box again with what was typed, so it can be fixed.
                self.say(why);
                self.reopen_rename(&dir, &from, &to);
                return;
            }
            NameCheck::Good(name) => name,
        };
        if name == from {
            return;
        }
        let after = AfterJob { renamed_from: Some(from.clone()), ..AfterJob::new(self.tab().id) };
        let job = match crate::archive::split(&dir) {
            Some((archive, inner)) => Job::ArchiveChange { archive, change: crate::archive::Change::Rename { from: join_inner(&inner, &from), name: name.clone() }, recycle: Vec::new() },
            None => Job::Rename { path: join(&dir, &from), new_name: name.clone() },
        };
        // Explorer asks before a file's extension changes: the file may then open in another app,
        // or not at all.
        let t = self.tab();
        // Found by its full path: search results come from many folders, and names repeat.
        let path = join(&dir, &from);
        let is_folder = t.folder.entries.iter().any(|e| e.is_container() && same_path(&e.path_in(&t.folder.path), &path));
        let (old_ext, new_ext) = (dotted_extension(&from), dotted_extension(&name));
        if !is_folder && !old_ext.is_empty() && old_ext != new_ext {
            let text = if new_ext.is_empty() {
                format!("Without \u{201c}{old_ext}\u{201d}, the file may not open correctly.")
            } else {
                format!("From \u{201c}{old_ext}\u{201d} to \u{201c}{new_ext}\u{201d}: the file may not open correctly.")
            };
            self.ask("Change the file type?".into(), text, "CHANGE", job, after);
            return;
        }
        self.start_job(job, after);
    }

    /// Opens the name box on `name` in `dir` again (when the active tab is there) with `typed`.
    fn reopen_rename(&mut self, dir: &str, name: &str, typed: &str) {
        let t = self.tab_mut();
        // Not over search results: the box finds its item by name, and names repeat there.
        if same_path(&t.path, dir) && !t.is_searching() {
            t.rename_request = Some(RenameRequest::new(dir, name, Some(typed)));
        }
    }

    /// Ctrl+Z (`redo` false) turns the last file action around; Ctrl+Y (`redo`) does again what was
    /// undone. Works from any folder: the step knows where its items are.
    pub(super) fn undo(&mut self, redo: bool) {
        if self.history.busy {
            return self.say("Wait for the last undo to finish.");
        }
        let step = if redo { self.history.take_redo() } else { self.history.take_undo() };
        let Some(step) = step else {
            self.say(if redo { "Nothing to redo." } else { "Nothing to undo." });
            return;
        };
        let job = if redo { step.redo_job() } else { step.undo_job() };
        // A rename turned around: tabs inside a renamed folder follow it, and the item stays selected.
        let renamed_from = match &step {
            crate::fileops::undo::Step::Renamed { from, to, .. } => Some(if redo { from.clone() } else { to.clone() }),
            _ => None,
        };
        let kept = step.clone();
        // A new folder with things put in it since (or a new text file written in): they'd go to
        // the Recycle Bin with it, so it's asked first. No puts the step back.
        let grown = if redo { None } else { step.grown_since_made() };
        let after = AfterJob { renamed_from, history: Some((redo, step)), ..AfterJob::new(self.tab().id) };
        if let Some(name) = grown {
            let what = if matches!(kept, crate::fileops::undo::Step::Made { what: "new folder", .. }) { "Things were put in it since it was made. They go to the Recycle Bin with it." } else { "It was written in since it was made. It goes to the Recycle Bin as it is now." };
            self.ask(format!("Move \u{201c}{name}\u{201d} to the Recycle Bin?"), what.into(), "DELETE", job, after);
            return;
        }
        self.history.busy = self.start_job(job, after);
        // Not started: the step goes back where it was (the next Ctrl+Z mustn't skip it).
        if !self.history.busy {
            if redo { self.history.undone(kept) } else { self.history.redone(kept) }
        }
    }

    pub(super) fn ask(&mut self, title: String, text: String, yes: &'static str, job: Job, after: AfterJob) {
        self.next_question += 1;
        self.question = Some(Question { id: self.next_question, title, text, yes, job, after });
    }

    /// The person answered the question (ask.rs): yes does what was asked about.
    pub fn answer(&mut self, yes: bool) {
        let Some(q) = self.question.take() else { return };
        let history = q.after.history.clone();
        if yes {
            let started = self.start_job(q.job, q.after);
            if history.is_some() {
                self.history.busy = started;
            }
            if started {
                return;
            }
        }
        // A Ctrl+Z or Ctrl+Y that was asked about and not done: its step goes back on its list.
        match history {
            Some((true, step)) => self.history.undone(step),
            Some((false, step)) => self.history.redone(step),
            None => {}
        }
    }

    pub(super) fn start_job(&mut self, job: Job, after: AfterJob) -> bool {
        let after = after.starting(&self.history);
        let (tx, hwnd) = (self.tx.clone(), self.hwnd.clone());
        let started = fileops::start(job, move |outcome| {
            if tx.send(Loaded::FileOp { after, outcome }).is_ok() {
                wake(&hwnd);
            }
        });
        if !started {
            self.say("Failed to start this. Try again.");
        }
        started
    }

    /// A job finished: read the changed folders again (in every tab showing them), with what was
    /// made selected in the tab that asked.
    pub(super) fn after_file_op(&mut self, after: AfterJob, mut outcome: Outcome) {
        if outcome.moved_cut {
            self.cut = None;
        }
        // An archive wants its password: asked for, then the job runs again.
        if let Some((ask, job)) = outcome.ask.take() {
            self.ask_password(ask, super::forms::Retry::Job(job, after.clone()));
        }
        // A folder Glint renamed or moved (cut and paste): tabs inside it (and Back / Forward)
        // follow it, as they do when it's renamed elsewhere (watch.rs). Done before this job's own step
        // is recorded, so only older steps follow it (the new one already has the right paths).
        if let (Some(from), Some((dir, names))) = (&after.renamed_from, &outcome.created) {
            if let [to] = names.as_slice() {
                self.folder_moved(&join(dir, from), &join(dir, to));
            }
        }
        for (from, to) in &outcome.moved_folders {
            self.folder_moved(from, to);
        }
        // Colour tags (tags.rs) go along with what was moved or renamed - Ctrl+Z and Ctrl+Y's moves
        // too, and what was in a folder merged into one already there. Copies get none; what went
        // to the Recycle Bin keeps its tag for when it comes back; what was deleted for good (all
        // of it: nothing was refused) loses it.
        let mut moves = outcome.undo.as_ref().map(crate::fileops::undo::Step::moves).unwrap_or_default();
        // (Folders the step doesn't hold - merged into one there - but not again those it does:
        // Rename all's went through a temporary name on the way.)
        let merged: Vec<(String, String)> = outcome.moved_folders.iter().filter(|(from, _)| !moves.iter().any(|(m, _)| same_path(m, from))).cloned().collect();
        moves.extend(merged);
        self.tags_follow(&moves);
        if let Some(crate::fileops::undo::Step::Recycled { paths }) = &outcome.undo {
            self.tags.recycled(paths);
        }
        // Disk space's pictures of the drives lose what was deleted (and get it back) at once.
        match (&after.history, &outcome.undo) {
            (None, Some(crate::fileops::undo::Step::Recycled { paths })) => self.disks.taken(paths, true),
            (Some((true, crate::fileops::undo::Step::Recycled { paths })), _) if outcome.ok => self.disks.taken(paths, true),
            (Some((false, crate::fileops::undo::Step::Recycled { paths })), _) if outcome.ok => self.disks.came_back(paths),
            _ => {}
        }
        if outcome.ok {
            self.disks.taken(&after.deleted, false);
        }
        if outcome.ok && self.tags.deleted(&after.deleted) {
            self.tags_changed();
        }
        // Whether the job may have put something new under a search (anything but a delete): the
        // search then runs again (quietly) to find it.
        let adds = outcome.created.is_some() || !outcome.moved_folders.is_empty() || outcome.undo.as_ref().is_some_and(|s| !matches!(s, crate::fileops::undo::Step::Recycled { .. }));
        // Ctrl+Z and Ctrl+Y (undo.rs): a new action can be undone; an undo or redo that worked moves
        // its step to the other list. (One that didn't work at all leaves it off both: what's on
        // disk is no longer what the step says.)
        if after.history.is_some() {
            self.history.busy = false;
        }
        // A delete to the Recycle Bin says so, with an Undo button in the status bar (instead of
        // asking first: the "Ask before deleting" setting still asks if it's switched on).
        let mut binned = None;
        match after.history.clone() {
            None => {
                if let Some(step) = outcome.undo.take() {
                    // (Also when part of it didn't go: what did go can still come back. Undo shows
                    // only after a note that ends with what's in the bin.)
                    if let crate::fileops::undo::Step::Recycled { paths } = &step {
                        binned = Some(format!("{} moved to the Recycle Bin.", items_text(paths)));
                    }
                    self.history.done_since(step, after.history_at);
                }
            }
            Some((redo, step)) if outcome.ok => {
                let then = keymap::say_with(&self.keys(Action::Redo), " \u{b7} {keys} to redo.", ".");
                outcome.note = Some(match (&step, redo) {
                    (_, true) => format!("Redid {}.", step.describe()),
                    // Undoing a delete brings the items back from the Recycle Bin.
                    (crate::fileops::undo::Step::Recycled { paths }, false) => format!("Restored {}{then}", items_text(paths)),
                    (_, false) => format!("Undid {}{then}", step.describe()),
                });
                if redo {
                    self.history.redone(step);
                } else {
                    self.history.undone(step);
                }
            }
            // Only part of it could be turned around (an item's place is taken): what was goes on
            // the other list, and what is left stays, to try again once its name is free.
            Some((redo, step)) => {
                if let Some((done, left)) = crate::fileops::undo::split_partial(&step, redo, outcome.undo.as_ref()) {
                    if redo {
                        self.history.redone(done);
                        self.history.undone(left);
                    } else {
                        self.history.undone(done);
                        self.history.redone(left);
                    }
                }
            }
        }
        // Folder sizes (foldersize.rs) holding what changed are worked out again.
        for f in &outcome.changed {
            self.sizer.iter().for_each(|s| s.forget(f));
        }
        if !outcome.changed.is_empty() {
            for t in &mut self.tabs {
                t.sizes_asked = false;
            }
        }
        let mut reread = Vec::new();
        let mut dupes = Vec::new();
        let mut research = Vec::new();
        for (i, t) in self.tabs.iter_mut().enumerate() {
            // Search results of a folder in which something changed (anywhere below it): what's
            // gone leaves the list, and if something may have been added the search runs again
            // quietly - without clearing the list, moving the scroll or picking another result
            // (the next Del would delete that). Nothing is selected by name there - names repeat.
            // (This PC's search, of every drive, has everything below it.)
            if let Some(s) = &t.search {
                let below = |f: &String| s.root.is_empty() || fileops::is_same_or_inside(f, &s.root);
                if outcome.changed.iter().any(below) {
                    // (Duplicates: and a set left with one file goes too, without looking
                    // through every file again.)
                    dupes.push(t.id);
                    if adds && !s.is_dupes() {
                        research.push(i);
                    }
                }
                continue;
            }
            // (Also when it changed a folder open in the tab's tree view: it's read again with it. And
            // Home, when it changed a folder that holds something Home lists.)
            let in_home = |f: &String| t.folder.home.is_some() && t.folder.entries.iter().any(|e| e.target().and_then(parent).is_some_and(|d| same_path(&d, f)));
            // (And a tab inside an archive that changed.)
            let in_archive = |f: &String| crate::archive::is_archive_name(f) && fileops::is_same_or_inside(&t.path, f);
            // (And a tag's page: its items are from anywhere, and one that isn't on it now may be back.)
            let tagged = is_tag_page(&t.path);
            if !outcome.changed.iter().any(|f| tagged || same_path(f, &t.path) || t.tree.has(f) || in_home(f) || in_archive(f)) {
                continue;
            }
            if t.id == after.tab_id {
                plan_selection(t, &after, &outcome);
            }
            reread.push(i);
        }
        for i in reread {
            self.start_load(i);
        }
        for id in dupes {
            self.check_duplicates(id);
        }
        for i in research {
            self.refresh_search(i);
        }
        if !outcome.changed.is_empty() {
            self.refresh_drives(); // free space changed
        }
        // (Not after Ctrl+Z or Ctrl+Y: nothing was typed, and Enter would only fail again.)
        if let Some((path, typed)) = outcome.retry.as_ref().filter(|_| after.history.is_none()) {
            if let Some(dir) = parent(path) {
                self.reopen_rename(&dir, file_name(path), typed);
            }
        }
        // (A delete to the Recycle Bin that went without a problem says so with Undo after it.)
        match (outcome.note, binned) {
            (Some(note), Some(_)) if note.ends_with("moved to the Recycle Bin.") => self.say_undoable(note),
            (None, Some(note)) => self.say_undoable(note),
            (Some(note), _) => self.say(note), // after the reading, which clears notes
            (None, None) => {}
        }
    }

    /// Which files of a duplicates list (or search results) are still there, looked at on a
    /// background thread: a list of thousands, on a network drive, would hold the window up.
    fn check_duplicates(&mut self, tab_id: u64) {
        let Some(t) = self.tabs.iter().find(|t| t.id == tab_id) else { return };
        let files: Vec<String> = t.folder.entries.iter().filter_map(|e| e.target().map(str::to_string)).collect();
        let (tx, hwnd) = (self.tx.clone(), self.hwnd.clone());
        crate::shell::background("check duplicates", move || {
            let gone = files.into_iter().filter(|p| !fileops::exists(p)).collect();
            if tx.send(Loaded::DupesGone { tab_id, gone }).is_ok() {
                wake(&hwnd);
            }
        });
    }

    /// Windows' own "New ›" was picked (window.rs): the one item it makes here in the next few
    /// seconds is selected with its name box open, as Explorer does. If
    /// more than one item turns up at once, Glint doesn't guess.
    pub fn rename_what_appears(&mut self) {
        let t = self.tab_mut();
        // Not over search results: they aren't the folder's listing the new item is looked for in.
        if t.path.is_empty() || !same_path(&t.folder.path, &t.path) || t.is_searching() {
            return;
        }
        let before = t.folder.entries.iter().map(|e| e.lower.to_string()).collect();
        t.appear = Some(Appear { dir: t.path.clone(), before, until: Instant::now() + APPEAR_WAIT });
    }

    /// Before a pick from a right-click menu for files runs (window.rs): the selection goes back to
    /// the items the menu was opened for, if it changed while the menu waited for Windows' items or
    /// was open (a paste that finished meanwhile selects what it made; a Delete picked then must
    /// delete what was right-clicked, not that). Items that are gone meanwhile stay unselected.
    /// False when the tab on screen isn't the menu's any more or shows another folder: the pick is
    /// then dropped.
    pub fn reselect_for_menu(&mut self, about: &MenuAbout) -> bool {
        let ok = reselect(self.tab_mut(), about);
        if !ok {
            self.say("The folder changed while the menu was open, so nothing was done.");
        }
        ok
    }

    /// Whether Ctrl+V has something to paste: files on the clipboard, or items cut in an archive.
    pub fn can_paste(&self) -> bool {
        fileops::clipboard_has_files() || self.archive_cut.as_ref().is_some_and(|c| c.seq == fileops::clipboard_sequence())
    }

    /// The lower-case names of the items cut to the clipboard from `folder`, while they're still on
    /// it (the list draws them faded).
    pub fn cut_names(&self, folder: &str) -> Option<&HashSet<String>> {
        let c = self.cut.as_ref()?;
        (c.folder == folder && fileops::clipboard_sequence() == c.seq).then_some(&c.names)
    }

    /// Something else was put on the clipboard (WM_CLIPBOARDUPDATE). True if faded items should
    /// look normal again.
    pub fn clipboard_changed(&mut self) -> bool {
        if self.cut.as_ref().is_some_and(|c| c.seq != fileops::clipboard_sequence()) {
            self.cut = None;
            return true;
        }
        false
    }

    /// Right-click > Tag (tags.rs): puts `tag` on the selected items - or takes it off again when
    /// they all have it already - or takes their tags off (None). Written at once.
    pub(super) fn tag_selected(&mut self, tag: Option<Tag>) {
        if !self.files_here() {
            return;
        }
        let paths = self.chosen();
        if paths.is_empty() {
            return;
        }
        let what = items_text(&paths);
        match tag {
            Some(tag) if paths.iter().all(|p| self.tags.of(p) == Some(tag)) => {
                self.tags.set(&paths, None);
                self.say(format!("Removed the {} tag from {what}.", tag.word()));
            }
            Some(tag) => {
                self.tags.set(&paths, Some(tag));
                self.say(format!("Tagged {what} {}.", tag.word()));
            }
            None => {
                if self.tags.set(&paths, None) {
                    self.say(format!("Removed the tag from {what}."));
                }
            }
        }
        self.tags_changed();
    }

    /// The window came to the front: tags another Glint window changed meanwhile show here too.
    pub fn tags_refresh(&mut self) {
        // Another Glint window moved Glint's files meanwhile (Portable): this one follows.
        if crate::settings::follow_move() {
            self.files_moved();
        }
        if self.tags.refresh() {
            self.tags_changed();
        }
    }

    /// Colour tags go along with items a job moved or renamed (see `after_file_op`).
    fn tags_follow(&mut self, moves: &[(String, String)]) {
        if self.tags.moved(moves) {
            self.tags_changed();
        }
    }

    /// The colour tags changed: tabs filtered by a tag (`tag:red`), and tags' own pages, show what has
    /// it now. (The rows get their new dots anyway, the next time they're drawn.)
    fn tags_changed(&mut self) {
        for i in 0..self.tabs.len() {
            let t = &mut self.tabs[i];
            if crate::tags::in_filter(&t.filter) {
                t.rebuild_view();
            }
            if is_tag_page(&t.path) {
                self.reload(i, crate::folder::watch::Armed::none());
            }
        }
    }
}

/// What Cut inside a .zip or .7z says: what was cut from which archive, and how to move it
/// (`paste`: Paste's shortcut now, "" for none).
fn cut_in_archive_note(items: &[String], archive: &str, paste: &str) -> String {
    let how = keymap::say_with(paste, "Paste ({keys})", "Paste");
    format!("Cut {} from \u{201c}{}\u{201d}. {how} in a folder to move {} there.", items_text(items), file_name(archive), if items.len() == 1 { "it" } else { "them" })
}

/// What Copy path says once `n` paths are on the clipboard; inside the archive file `archive`, the
/// paths go through it, and it says so.
pub(super) fn paths_copied(n: usize, archive: Option<&str>) -> String {
    let inside = archive.map(|a| format!(" inside \u{201c}{}\u{201d}", file_name(a))).unwrap_or_default();
    if n == 1 {
        format!("Path{inside} copied.")
    } else {
        format!("{n} paths{inside} copied.")
    }
}

/// Windows' folder picker (as Settings uses for the start folder), owned by `owner`, for where
/// Extract selected… and Extract all… put things: starting at `start` when that's a folder on a
/// local disk (a network folder could keep it waiting). None if cancelled.
fn pick_folder(owner: HWND, start: &str) -> Option<String> {
    use windows::core::{w, PCWSTR};
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH};
    // SAFETY: COM is set up on this (the UI) thread (main.rs); every interface is released when
    // dropped and the returned string is freed with CoTaskMemFree.
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let options = dialog.GetOptions().ok()?;
        let _ = dialog.SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST);
        let _ = dialog.SetTitle(w!("Folder to extract to"));
        let _ = dialog.SetOkButtonLabel(w!("Extract"));
        let drive: String = start.chars().take(3).collect();
        let local = drive.len() == 3 && drive.ends_with(":\\") && {
            let root: Vec<u16> = drive.encode_utf16().chain(std::iter::once(0)).collect();
            matches!(GetDriveTypeW(PCWSTR(root.as_ptr())), 2 | 3) // removable, fixed
        };
        if local {
            let path: Vec<u16> = start.encode_utf16().chain(std::iter::once(0)).collect();
            if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(path.as_ptr()), None) {
                let _ = dialog.SetFolder(&item);
            }
        }
        dialog.Show(Some(owner)).ok()?;
        let item = dialog.GetResult().ok()?;
        let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let text = name.to_string().ok();
        CoTaskMemFree(Some(name.0 as *const _));
        text.filter(|t| !t.is_empty())
    }
}

/// The path inside an archive of `name` in its folder `inner` ("" for the archive's root).
fn join_inner(inner: &str, name: &str) -> String {
    if inner.is_empty() { name.to_string() } else { format!("{inner}\\{name}") }
}

/// Decides what the tab that started a job selects when its folder has been read again.
fn plan_selection(t: &mut Tab, after: &AfterJob, outcome: &Outcome) {
    if is_tag_page(&t.path) {
        // Items from all over, which can share a name: found again by their full path. A renamed one
        // stays selected; after a delete, the next one is.
        t.select_after_load = match (&after.renamed_from, &outcome.created) {
            (Some(from), Some((dir, names))) => {
                let was = join(dir, from);
                let chosen = t.selected_entries().iter().any(|&i| t.folder.entries[i].target().is_some_and(|p| same_path(p, &was)));
                names.first().filter(|_| chosen).map(|n| join(dir, n))
            }
            _ => after.select_next.clone().filter(|_| outcome.ok),
        };
        return;
    }
    // (Made in the folder - or in a folder open in its tree view, app/tree.rs.)
    let created = outcome.created.as_ref().filter(|(dir, names)| (same_path(dir, &t.path) || t.tree.has(dir)) && !names.is_empty());
    let into = created.map_or_else(|| t.path.clone(), |(dir, _)| dir.clone());
    let pending = |names: Vec<String>, exclusive: bool| Some(PendingSelect { dir: into.clone(), names, exclusive });
    if let Some((dir, names)) = created {
        if outcome.rename_new && same_path(dir, &t.path) {
            t.pending_select = pending(names.clone(), true);
            t.rename_request = Some(RenameRequest::new(dir, &names[0], None));
        } else if let Some(from) = &after.renamed_from {
            // Renamed with Enter: it stays selected under its new name. (After a click elsewhere,
            // the selection is already where that click put it.)
            if t.selected_entries().iter().any(|&i| t.folder.entries[i].name.as_ref() == from.as_str()) {
                t.pending_select = pending(names.clone(), false);
            }
        } else {
            t.pending_select = pending(names.clone(), true);
        }
    } else if let Some(next) = after.select_next.as_ref().filter(|_| outcome.ok) {
        t.pending_select = pending(vec![next.clone()], true);
    }
}

/// See `AppState::reselect_for_menu`. Items are told apart by `Tab::item_key` (`Entry::key`): the
/// name, or where it really is for search results and Recycle Bin items, which can share a name.
fn reselect(t: &mut Tab, about: &MenuAbout) -> bool {
    if t.id != about.tab_id || t.folder.path != about.folder || t.waiting_long() {
        return false;
    }
    let wanted: HashSet<&str> = about.names.iter().map(String::as_str).collect();
    let now = t.selected_entries();
    if now.len() == wanted.len() && now.iter().all(|&i| wanted.contains(t.item_key(i).as_str())) {
        return true;
    }
    t.clear_selection();
    let mut first = None;
    for row in 0..t.view.len() {
        let Some(i) = t.index_at(row) else { continue };
        if wanted.contains(t.item_key(i).as_str()) {
            t.selected[i] = true;
            first.get_or_insert(i);
        }
    }
    if !t.focus.is_some_and(|f| t.is_selected(f)) {
        t.focus = first;
        t.anchor = first;
    }
    true
}

/// After a listing of a tab came in (read, or merged in after the folder watch saw a change): the
/// item Windows' "New ›" made gets selected and its name box (see `rename_what_appears`).
pub(super) fn rename_appeared(t: &mut Tab) {
    let Some(a) = t.appear.take() else { return };
    if Instant::now() > a.until || !same_path(&a.dir, &t.folder.path) {
        return; // too late, or the tab went elsewhere
    }
    // (The folder's own items only: not those of folders open in the tree view.)
    let own = |i: usize| !t.tree.is_open() || t.folder.entries[i].target().is_none();
    let added: Vec<usize> = (0..t.folder.entries.len()).filter(|&i| own(i) && !a.before.contains(&*t.folder.entries[i].lower)).collect();
    match added.as_slice() {
        [] => t.appear = Some(a), // not there yet
        [one] => {
            if let Some(row) = t.row_of(*one) {
                t.select_only_row(row);
                t.reveal_focus = true;
                t.rename_request = Some(RenameRequest::new(&a.dir, &t.folder.entries[*one].name, None));
            }
        }
        _ => {} // more than one thing changed: don't guess
    }
}

/// After a tab's listing arrived (apply_listing in app.rs): selects what a finished job asked for,
/// puts the cursor on the first of them and scrolls there.
pub(super) fn select_pending(t: &mut Tab) {
    let Some(p) = t.pending_select.take() else { return };
    // Made in a folder open in the tree view (app/tree.rs): its items carry their full path.
    let in_tree = !same_path(&p.dir, &t.folder.path) && t.tree.has(&p.dir);
    if !same_path(&p.dir, &t.folder.path) && !in_tree {
        return; // the person went elsewhere meanwhile
    }
    let wanted: HashSet<String> = p.names.iter().map(|n| if in_tree { join(&p.dir, n).to_lowercase() } else { n.to_lowercase() }).collect();
    // Only what the list shows: a hidden file pasted while hidden files are hidden (or one the
    // filter hides) must not end up selected where no one can see it - Del would delete it too.
    // (By name in the folder itself: not items of folders open in the tree view, which can share
    // a name with them.)
    let mine = |i: usize| {
        let e = &t.folder.entries[i];
        match (in_tree, e.target()) {
            (true, Some(full)) => wanted.contains(&full.to_lowercase()),
            (true, None) => false,
            (false, _) => (!t.tree.is_open() || e.target().is_none()) && wanted.contains(&*e.lower),
        }
    };
    let found: Vec<usize> = (0..t.folder.entries.len()).filter(|&i| mine(i) && t.row_of(i).is_some()).collect();
    let Some(first) = found.iter().copied().min_by_key(|&i| t.row_of(i).unwrap_or(usize::MAX)) else {
        if in_tree {
            t.pending_select = Some(p); // that folder's new read is still on its way
        }
        return;
    };
    if p.exclusive {
        t.clear_selection();
    }
    for &i in &found {
        t.selected[i] = true;
    }
    t.focus = Some(first);
    t.anchor = Some(first);
    t.reveal_focus = true;
}

// ---------------------------------------------------------------- files dropped onto Glint

// Files dropped onto Glint (dragdrop.rs, window/drag.rs): copied, moved or linked into a folder by
// a file job (Windows' copy engine, as a paste), put in the Recycle Bin (with Glint's question, as
// Del), or pinned to the sidebar. When the job is done the folder dropped into is read again, with
// what was made selected in the tab that shows it (`after_file_op`, as after a paste).

impl AppState {
    /// Carries out a drop the window decided on. Returns true when a file job was started; its end
    /// fires `signal` (the program the drag came from may be waiting for it). Every other way out
    /// starts nothing, so nothing is waited for.
    pub fn drop_files(&mut self, plan: &Plan, action: dragdrop::Action, signal: Option<Signal>) -> bool {
        match (action, &plan.dest) {
            (dragdrop::Action::Transfer(how), Dest::Folder(dest)) if crate::archive::split(dest).is_some() => {
                let Some((archive, into)) = crate::archive::split(dest) else { return false };
                let files: Vec<String> = plan.files.iter().filter(|p| is_full_item_path(p)).cloned().collect();
                // Dragged from this same archive (taken out to Glint's temporary folder for the
                // drag): moved within it, as in a folder.
                let within = self.drag_from_archive.as_ref().filter(|(a, _, dir)| same_path(a, &archive) && !files.is_empty() && files.iter().all(|f| parent(f).is_some_and(|p| same_path(&p, dir))));
                let job = match within {
                    Some((_, items, _)) => Job::ArchiveChange { archive, change: crate::archive::Change::Move { items: items.clone(), into }, recycle: Vec::new() },
                    None if how == DropHow::Link => {
                        self.say("Shortcuts can't be made inside a zip, 7z or rar file.");
                        return false;
                    }
                    None => {
                        if let Some(s) = files.iter().find(|s| fileops::is_same_or_inside(&archive, s)) {
                            self.say(format!("\u{201c}{}\u{201d} can't be put into itself.", crate::folder::file_name(s)));
                            return false;
                        }
                        let recycle = if how == DropHow::Move { files.clone() } else { Vec::new() };
                        Job::ArchiveChange { archive, change: crate::archive::Change::Add { sources: files, into }, recycle }
                    }
                };
                self.start_drop_job(job, AfterJob::new(plan.tab_id), signal)
            }
            (dragdrop::Action::Transfer(how), Dest::Folder(dest)) => {
                let job = Job::Drop { sources: plan.files.clone(), dest: dest.clone(), how };
                self.start_drop_job(job, AfterJob::new(plan.tab_id), signal)
            }
            (dragdrop::Action::Recycle { permanent }, _) => {
                self.drop_in_bin(&plan.files, permanent);
                false
            }
            (dragdrop::Action::Pin, _) => {
                self.pin_dropped(&plan.files);
                false
            }
            (dragdrop::Action::Transfer(_), _) => false,
        }
    }

    /// Like `start_job`, but also tells `signal` when the job is done.
    fn start_drop_job(&mut self, job: Job, after: AfterJob, signal: Option<Signal>) -> bool {
        let after = after.starting(&self.history);
        let (tx, hwnd) = (self.tx.clone(), self.hwnd.clone());
        let started = fileops::start(job, move |outcome| {
            let ok = outcome.ok;
            if tx.send(Loaded::FileOp { after, outcome }).is_ok() {
                wake(&hwnd);
            }
            if let Some(s) = signal {
                s.fire(ok);
            }
        });
        if !started {
            self.say("Failed to start this. Try again.");
        }
        started
    }

    /// Items dropped on the Recycle Bin are deleted like Del deletes them: to the Recycle Bin, or
    /// for good with Shift held, asking first as "Ask before deleting" says.
    fn drop_in_bin(&mut self, files: &[String], permanent: bool) {
        // Only real items: never a whole drive (or a bare name another program put in its list).
        let paths: Vec<String> = files.iter().filter(|p| is_full_item_path(p)).cloned().collect();
        if paths.is_empty() {
            return;
        }
        self.delete_asking(paths, permanent, AfterJob::new(self.tab().id));
    }

    /// Folders dropped on the sidebar's "Pinned" group are pinned there (files are left out; a
    /// folder pinned already stays where it is). At most 64 items are looked at, as when the drag
    /// was over "Pinned" (window/drag.rs asked the same question then, so the answer is at hand).
    fn pin_dropped(&mut self, files: &[String]) {
        let folders: Vec<&String> = files.iter().take(64).filter(|p| is_full_item_path(p) && std::fs::metadata(p).is_ok_and(|m| m.is_dir())).collect();
        let mut pinned: Vec<&str> = Vec::new();
        for f in &folders {
            if self.pin_folder(f) {
                pinned.push(crate::folder::file_name(f));
            }
        }
        let note = match (pinned.as_slice(), folders.len()) {
            (_, 0) => "Only folders can be pinned.".to_string(),
            ([], _) => "Already pinned.".to_string(),
            ([one], _) => format!("Pinned \u{201c}{one}\u{201d}."),
            (many, _) => format!("Pinned {} folders.", many.len()),
        };
        self.say(note);
    }
}

#[cfg(test)]
mod tests {
    use super::super::apply_listing;
    use super::*;
    use crate::folder::{extension, Entry, Folder};
    use std::sync::Arc;

    fn entry(name: &str, attributes: u32) -> Entry {
        Entry {
            name: name.into(),
            lower: name.to_lowercase().into(),
            kind: EntryKind::File,
            size: 1,
            modified: 0,
            created: 0,
            attributes,
            about: crate::folder::FileType::new(extension(name), Arc::from("File")),
            rare: None,
        }
    }

    fn listing(names: &[&str]) -> Folder {
        Folder { path: "C:\\x".into(), entries: names.iter().map(|n| entry(n, 0x20)).collect(), ..Default::default() }
    }

    #[test]
    fn the_item_windows_new_menu_makes_gets_the_name_box() {
        let mut t = Tab::new(1, "C:\\x".into());
        apply_listing(&mut t, listing(&["a.txt"]));
        t.appear = Some(Appear { dir: "C:\\x".into(), before: ["a.txt".to_string()].into(), until: Instant::now() + APPEAR_WAIT });
        // Not there yet: still waiting.
        rename_appeared(&mut t);
        assert!(t.appear.is_some() && t.rename_request.is_none());
        // It turned up: selected, with its name box asked for.
        t.folder = listing(&["a.txt", "New Bitmap image.bmp"]);
        t.selected = vec![false; 2];
        t.rebuild_view();
        rename_appeared(&mut t);
        assert!(t.appear.is_none());
        assert_eq!(t.rename_request.as_ref().map(|r| r.name.as_str()), Some("New Bitmap image.bmp"));
        assert_eq!(t.selected_entries().len(), 1);
        // Two new items at once: no guessing.
        let mut u = Tab::new(2, "C:\\x".into());
        apply_listing(&mut u, listing(&["a.txt"]));
        u.appear = Some(Appear { dir: "C:\\x".into(), before: ["a.txt".to_string()].into(), until: Instant::now() + APPEAR_WAIT });
        u.folder = listing(&["a.txt", "b.txt", "c.txt"]);
        u.selected = vec![false; 3];
        u.rebuild_view();
        rename_appeared(&mut u);
        assert!(u.appear.is_none() && u.rename_request.is_none());
    }

    #[test]
    fn a_menu_pick_acts_on_what_was_right_clicked() {
        // "old.txt" was right-clicked; while the menu was open a paste finished and selected its copy.
        let mut t = Tab::new(1, "C:\\x".into());
        apply_listing(&mut t, listing(&["new.txt", "old.txt"]));
        t.select_only_row(1);
        let about = MenuAbout { tab_id: 1, folder: "C:\\x".into(), names: vec!["old.txt".into()] };
        t.select_only_row(0);
        assert!(reselect(&mut t, &about));
        let picked: Vec<&str> = t.selected_entries().iter().map(|&i| &*t.folder.entries[i].name).collect();
        assert_eq!(picked, vec!["old.txt"], "Delete must delete what was right-clicked, not the new copy");
        assert_eq!(t.focus.map(|i| &*t.folder.entries[i].name), Some("old.txt"));
        // Gone meanwhile: nothing stays selected (so nothing is deleted).
        let gone = MenuAbout { names: vec!["vanished.txt".into()], ..about.clone() };
        assert!(reselect(&mut t, &gone));
        assert!(t.selected_entries().is_empty());
        // Another folder on screen by now: the pick is dropped.
        let elsewhere = MenuAbout { folder: "C:\\y".into(), ..about };
        assert!(!reselect(&mut t, &elsewhere));
    }

    #[test]
    fn a_menu_pick_on_search_results_acts_on_the_very_file() {
        // Two search results with the same name, in different folders; the second was right-clicked.
        let result = |path: &str| Entry { rare: crate::folder::Rare::at(path.to_string()), ..entry(file_name(path), 0x20) };
        let mut t = Tab::new(1, "C:\\x".into());
        t.folder = Folder { path: "C:\\x".into(), entries: vec![result("C:\\x\\a\\notes.txt"), result("C:\\x\\b\\notes.txt")], ..Default::default() };
        t.search = Some(crate::search::test_search("C:\\x"));
        t.selected = vec![false; 2];
        t.rebuild_view();
        let b = t.row_of(1).unwrap();
        t.select_only_row(b);
        let about = MenuAbout { tab_id: 1, folder: "C:\\x".into(), names: t.selected_entries().iter().map(|&i| t.item_key(i)).collect() };
        // Meanwhile the selection moved to the other one.
        t.select_only_row(t.row_of(0).unwrap());
        assert!(reselect(&mut t, &about));
        let picked: Vec<String> = t.selected_entries().iter().map(|&i| t.folder.entries[i].path_in(&t.folder.path)).collect();
        assert_eq!(picked, vec!["C:\\x\\b\\notes.txt"], "only the file right-clicked, not its namesake");
        // A menu opened on the folder (names) doesn't match search results (paths): nothing is picked.
        let by_name = MenuAbout { names: vec!["notes.txt".into()], ..about };
        assert!(reselect(&mut t, &by_name));
        assert!(t.selected_entries().is_empty());
    }

    #[test]
    fn only_items_on_screen_are_selected_after_a_job() {
        // A paste brought a normal file and a hidden one, and hidden files aren't shown.
        let mut t = Tab::new(1, "C:\\x".into());
        t.pending_select = Some(PendingSelect { dir: "C:\\x".into(), names: vec!["a.txt".into(), "secret.txt".into()], exclusive: true });
        let listing = Folder { path: "C:\\x".into(), entries: vec![entry("secret.txt", 0x2), entry("a.txt", 0x20)], ..Default::default() };
        apply_listing(&mut t, listing);
        let picked: Vec<&str> = t.selected_entries().iter().map(|&i| &*t.folder.entries[i].name).collect();
        assert_eq!(picked, vec!["a.txt"], "the hidden copy must not be selected (Del would delete it unseen)");
        assert_eq!(t.focus.map(|i| &*t.folder.entries[i].name), Some("a.txt"));
    }

    #[test]
    fn a_moved_folder_can_be_moved_back() {
        use crate::fileops::undo::Step;
        let mut a = AppState::for_tests(crate::settings::Settings::default());
        let pair = ("C:\\x\\F".to_string(), "D:\\y\\F".to_string());
        let moved = Step::Moved { pairs: vec![pair.clone()] };
        let id = a.tab().id;
        a.after_file_op(AfterJob::new(id), Outcome { ok: true, moved_folders: vec![pair.clone()], undo: Some(moved.clone()), ..Default::default() });
        // (Following the folder must not turn the step just made into "D:\y\F to D:\y\F".)
        assert_eq!(a.history.next_undo(), Some(&moved));
    }

    /// Del, then a rename within the note's 10 seconds: the note's Undo button would undo the
    /// rename, not bring the deleted file back, so it goes.
    #[test]
    fn the_undo_button_goes_once_a_newer_step_is_recorded() {
        use crate::fileops::undo::Step;
        let mut a = AppState::for_tests(crate::settings::Settings::default());
        let id = a.tab().id;
        let binned = Step::Recycled { paths: vec!["C:\\x\\a.txt".into()] };
        a.after_file_op(AfterJob::new(id), Outcome { ok: true, undo: Some(binned), ..Default::default() });
        assert!(a.note_offers_undo());
        let rename = Step::Renamed { dir: "C:\\x".into(), from: "b.txt".into(), to: "c.txt".into() };
        a.after_file_op(AfterJob::new(id), Outcome { ok: true, undo: Some(rename), ..Default::default() });
        assert!(a.note().is_some_and(|n| n.ends_with("moved to the Recycle Bin.")), "the note itself stays");
        assert!(!a.note_offers_undo(), "Undo now would undo the rename");
        // A new delete offers it again.
        a.after_file_op(AfterJob::new(id), Outcome { ok: true, undo: Some(Step::Recycled { paths: vec!["C:\\x\\c.txt".into()] }), ..Default::default() });
        assert!(a.note_offers_undo());
    }

    #[test]
    fn tags_go_along_with_moves_and_renames_but_not_with_copies() {
        use crate::fileops::undo::Step;
        let mut a = AppState::for_tests(crate::settings::Settings::default());
        a.tags.set(&["C:\\x\\a.txt".to_string(), "C:\\x\\F".to_string(), "C:\\x\\F\\in.txt".to_string()], Some(Tag::Red));
        let id = a.tab().id;
        let done = |a: &mut AppState, history: Option<(bool, Step)>, step: Step, folders: Vec<(String, String)>| {
            let after = AfterJob { history, ..AfterJob::new(id) };
            a.after_file_op(after, Outcome { ok: true, moved_folders: folders, undo: Some(step), ..Default::default() });
        };
        // F2.
        let rename = Step::Renamed { dir: "C:\\x".into(), from: "a.txt".into(), to: "b.txt".into() };
        done(&mut a, None, rename.clone(), vec![]);
        assert_eq!((a.tags.of("C:\\x\\a.txt"), a.tags.of("C:\\x\\b.txt")), (None, Some(Tag::Red)));
        // Cut and paste (or a drop, or Move to other side) of a folder: what's inside goes along.
        let pair = ("C:\\x\\F".to_string(), "D:\\y\\F".to_string());
        done(&mut a, None, Step::Moved { pairs: vec![pair.clone()] }, vec![pair]);
        assert_eq!((a.tags.of("D:\\y\\F"), a.tags.of("D:\\y\\F\\in.txt")), (Some(Tag::Red), Some(Tag::Red)));
        assert_eq!(a.tags.of("C:\\x\\F\\in.txt"), None);
        // A copy gets no tag.
        done(&mut a, None, Step::Made { paths: vec!["C:\\x\\b - Copy.txt".into()], what: "copy" }, vec![]);
        assert_eq!((a.tags.of("C:\\x\\b - Copy.txt"), a.tags.of("C:\\x\\b.txt")), (None, Some(Tag::Red)));
        // Ctrl+Z of the rename: the job renames it back, and the tag goes back with it.
        let back = Step::Renamed { dir: "C:\\x".into(), from: "b.txt".into(), to: "a.txt".into() };
        done(&mut a, Some((false, rename)), back, vec![]);
        assert_eq!((a.tags.of("C:\\x\\a.txt"), a.tags.of("C:\\x\\b.txt")), (Some(Tag::Red), None));
        // To the Recycle Bin (and back with Ctrl+Z): the tag stays put meanwhile.
        done(&mut a, None, Step::Recycled { paths: vec!["C:\\x\\a.txt".into()] }, vec![]);
        assert_eq!(a.tags.of("C:\\x\\a.txt"), Some(Tag::Red));
        // Deleted for good (Shift+Del): the tag goes - once all of it went.
        let for_good = || AfterJob { deleted: vec!["C:\\x\\a.txt".into()], ..AfterJob::new(id) };
        a.after_file_op(for_good(), Outcome { ok: false, ..Default::default() });
        assert_eq!(a.tags.of("C:\\x\\a.txt"), Some(Tag::Red), "something was refused: it may be there still");
        a.after_file_op(for_good(), Outcome { ok: true, ..Default::default() });
        assert_eq!(a.tags.of("C:\\x\\a.txt"), None);
    }

    #[test]
    fn tagging_the_selection_and_seeing_only_tagged_items() {
        let mut a = AppState::for_tests(crate::settings::Settings::default());
        a.tabs[0].path = "C:\\x".into();
        apply_listing(&mut a.tabs[0], listing(&["a.txt", "b.txt", "c.txt"]));
        let select = |a: &mut AppState, names: &[&str]| {
            let t = a.tab_mut();
            t.selected = t.folder.entries.iter().map(|e| names.contains(&&*e.name)).collect();
        };
        let tag = |a: &AppState, name: &str| a.tags.of(&join("C:\\x", name));
        select(&mut a, &["a.txt", "b.txt"]);
        a.tag_selected(Some(Tag::Red));
        assert_eq!((tag(&a, "a.txt"), tag(&a, "b.txt"), tag(&a, "c.txt")), (Some(Tag::Red), Some(Tag::Red), None));
        // Red again while both are red: off again.
        a.tag_selected(Some(Tag::Red));
        assert_eq!((tag(&a, "a.txt"), tag(&a, "b.txt")), (None, None));
        // One red, one blue: Red makes both red.
        select(&mut a, &["a.txt"]);
        a.tag_selected(Some(Tag::Blue));
        select(&mut a, &["a.txt", "b.txt"]);
        a.tag_selected(Some(Tag::Red));
        assert_eq!((tag(&a, "a.txt"), tag(&a, "b.txt")), (Some(Tag::Red), Some(Tag::Red)));
        // The filter: only the red ones; a tag taken off takes the item out of the list at once.
        a.set_filter("tag:red".into());
        let shown = |a: &AppState| a.tab().view.iter().map(|&i| a.tab().folder.entries[i as usize].name.to_string()).collect::<Vec<_>>();
        assert_eq!(shown(&a), ["a.txt", "b.txt"]);
        select(&mut a, &["b.txt"]);
        a.tag_selected(None);
        assert_eq!(shown(&a), ["a.txt"]);
        // In This PC there's nothing to tag.
        a.tabs[0].path = String::new();
        a.tag_selected(Some(Tag::Green));
        assert_eq!(a.note(), Some(THIS_PC_NOTE));
    }

    /// On a tag's page the items are worked on by their own paths, and nothing can be pasted or made.
    #[test]
    fn a_tags_page_works_on_the_real_items() {
        let mut a = AppState::for_tests(crate::settings::Settings::default());
        let mut l = listing(&["a.txt", "a.txt", "b.txt"]);
        l.path = "glint:tag:red".into();
        for (e, dir) in l.entries.iter_mut().zip(["C:\\x", "D:\\y", "C:\\x"]) {
            e.set_target(join(dir, &e.name));
            e.attributes = 0x20;
        }
        a.tabs[0].path = l.path.clone();
        apply_listing(&mut a.tabs[0], l);
        a.tab_mut().select_only_row(0);
        assert!(a.files_here());
        assert_eq!(a.chosen(), ["C:\\x\\a.txt"]);
        // After a delete the next one is found by its path: the two share a name.
        assert_eq!(a.next_after_selection().as_deref(), Some("D:\\y\\a.txt"));
        a.paste(None);
        assert_eq!(a.note(), Some(TAG_PAGE_NOTE));
        a.note = None;
        a.new_item(true);
        assert_eq!(a.note(), Some(TAG_PAGE_NOTE));
        // Renamed there: it stays selected under its new name.
        let after = AfterJob { renamed_from: Some("a.txt".into()), ..AfterJob::new(a.tab().id) };
        let done = Outcome { ok: true, created: Some(("C:\\x".into(), vec!["new.txt".into()])), ..Default::default() };
        plan_selection(a.tab_mut(), &after, &done);
        assert_eq!(a.tab().select_after_load.as_deref(), Some("C:\\x\\new.txt"));
        // Network's computers aren't files.
        a.tabs[0].path = crate::sidebar::extraplaces::NETWORK.into();
        assert!(!a.files_here());
    }

    /// A fresh folder under the temp folder for a test's real files, removed when it ends.
    struct Scratch(String);

    impl Scratch {
        fn new(name: &str) -> Scratch {
            let dir = std::env::temp_dir().join(format!("glint-files-test-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir.to_string_lossy().into_owned())
        }
        fn at(&self, name: &str) -> String {
            join(&self.0, name)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Waits for the file job just started, and takes in what it did as the window does - but
    /// without the folders to read again: that reads every drive again too, network drives as well.
    fn finish_job(a: &mut AppState) {
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            match a.rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(Loaded::FileOp { after, outcome }) => return a.after_file_op(after, Outcome { changed: Vec::new(), ..outcome }),
                Ok(_) => {}
                Err(_) => panic!("the file job never finished"),
            }
        }
    }

    /// Renames `from` to `to` in `dir` for real, as an earlier F2 did: the step Ctrl+Z undoes.
    fn renamed(dir: &str, from: &str, to: &str) -> crate::fileops::undo::Step {
        std::fs::write(join(dir, from), from).unwrap();
        std::fs::rename(join(dir, from), join(dir, to)).unwrap();
        crate::fileops::undo::Step::Renamed { dir: dir.to_string(), from: from.into(), to: to.into() }
    }

    #[test]
    fn ctrl_z_waits_for_the_last_undo_and_works_from_any_folder() {
        use crate::ui::Command;
        let s = Scratch::new("undo-wait");
        let mut a = AppState::for_tests(crate::settings::Settings::default());
        a.hidden = true; // (no folder watch in a test)
        // Two renames done earlier, in a folder the tab isn't showing.
        let first = renamed(&s.0, "1.txt", "2.txt");
        let second = renamed(&s.0, "x.txt", "y.txt");
        a.history.done(first.clone());
        a.history.done(second.clone());
        a.run(Command::Undo);
        assert!(a.history.busy);
        // Pressed again (or Ctrl+Y) before it's done: nothing more is taken off the lists.
        a.run(Command::Undo);
        assert_eq!(a.note(), Some("Wait for the last undo to finish."));
        a.run(Command::Redo);
        assert_eq!(a.note(), Some("Wait for the last undo to finish."));
        finish_job(&mut a);
        assert!(!a.history.busy);
        assert_eq!(a.note(), Some("Undid renaming \u{201c}x.txt\u{201d} \u{b7} Ctrl+Y to redo."));
        assert!(fileops::exists(&s.at("x.txt")) && !fileops::exists(&s.at("y.txt")));
        assert_eq!(a.history.next_undo(), Some(&first), "only one was undone");
        // Redo, undo after redo, then the one before: each lands as it was.
        a.run(Command::Redo);
        finish_job(&mut a);
        assert_eq!(a.note(), Some("Redid renaming \u{201c}x.txt\u{201d}."));
        assert!(fileops::exists(&s.at("y.txt")));
        for _ in 0..2 {
            a.run(Command::Undo);
            finish_job(&mut a);
        }
        assert!(fileops::exists(&s.at("1.txt")) && fileops::exists(&s.at("x.txt")));
        a.run(Command::Undo);
        assert_eq!(a.note(), Some("Nothing to undo."));
        assert!(!a.history.busy);
        a.run(Command::Redo);
        finish_job(&mut a);
        assert_eq!(a.note(), Some("Redid renaming \u{201c}1.txt\u{201d}."));
        assert!(fileops::exists(&s.at("2.txt")));
        assert_eq!(a.history.next_undo(), Some(&first));
        // With Redo on another key the note names it; with none it ends after the name.
        a.settings.shortcuts.insert("Redo".into(), "F8".into());
        a.run(Command::Undo);
        finish_job(&mut a);
        assert_eq!(a.note(), Some("Undid renaming \u{201c}1.txt\u{201d} \u{b7} F8 to redo."));
        a.run(Command::Redo);
        finish_job(&mut a);
        a.settings.shortcuts = [("Undo".to_string(), "Ctrl+Y".to_string())].into();
        a.run(Command::Undo);
        finish_job(&mut a);
        assert_eq!(a.note(), Some("Undid renaming \u{201c}1.txt\u{201d}."));
    }

    #[test]
    fn an_undo_that_cannot_be_done_is_dropped_and_the_next_one_goes_on() {
        use crate::ui::Command;
        let s = Scratch::new("undo-dropped");
        let mut a = AppState::for_tests(crate::settings::Settings::default());
        a.hidden = true; // (no folder watch in a test)
        a.tabs[0].path = s.0.clone(); // (the folder on screen: where a name box could open)
        let first = renamed(&s.0, "1.txt", "2.txt");
        a.history.done(first.clone());
        a.history.done(renamed(&s.0, "x.txt", "y.txt"));
        // Something else took the old name meanwhile.
        std::fs::write(s.at("x.txt"), "someone else's").unwrap();
        a.run(Command::Undo);
        finish_job(&mut a);
        assert!(!a.history.busy, "Ctrl+Z works again");
        assert_eq!(a.note(), Some("There's already an item called \u{201c}x.txt\u{201d} here."));
        assert_eq!(std::fs::read_to_string(s.at("x.txt")).unwrap(), "someone else's", "never replaced");
        assert!(fileops::exists(&s.at("y.txt")));
        assert!(a.tab().rename_request.is_none(), "no name box opens for an undo");
        // On neither list now: what's on disk isn't what the step says.
        assert!(!a.history.can_redo());
        assert_eq!(a.history.next_undo(), Some(&first));
        a.run(Command::Undo);
        finish_job(&mut a);
        assert!(fileops::exists(&s.at("1.txt")) && !fileops::exists(&s.at("2.txt")));
    }

    /// Takes in what the background threads send until `done` says so (or panics after a while).
    fn wait_until(a: &mut AppState, what: &str, done: impl Fn(&AppState) -> bool) {
        for _ in 0..1000 {
            a.receive();
            if done(a) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("{what} didn't happen in time");
    }

    fn result_paths(a: &AppState) -> Vec<String> {
        let mut p: Vec<String> = a.tab().folder.entries.iter().filter_map(|e| e.target().map(str::to_string)).collect();
        p.sort();
        p
    }

    /// Search results with Subfolders on; the third one is deleted. It just leaves the list:
    /// the search doesn't start over (which cleared the list and picked the first result, so a
    /// second Del deleted a file never picked). A rename (or anything else that may add a result)
    /// runs it again quietly: the list isn't cleared and the scroll stays.
    #[test]
    fn a_file_job_under_search_results_changes_only_what_changed() {
        let s = Scratch::new("search-job");
        std::fs::create_dir_all(s.at("sub")).unwrap();
        let (a_path, b_path, c_path) = (s.at("a report.txt"), join(&s.at("sub"), "b report.txt"), join(&s.at("sub"), "c report.txt"));
        for p in [&a_path, &b_path, &c_path] {
            std::fs::write(p, "x").unwrap();
        }
        let mut a = AppState::for_tests(crate::settings::Settings::default());
        a.hidden = true; // (no folder watch in a test)
        a.subfolders = true;
        a.tabs[0].path = s.0.clone();
        a.start_load(0);
        wait_until(&mut a, "the folder read", |a| a.tab().loading.is_none());
        a.set_filter("report".into());
        wait_until(&mut a, "the search", |a| a.tab().search.as_ref().is_some_and(|s| s.done) && a.tab().folder.entries.len() == 3);
        let generation = a.tab().search.as_ref().unwrap().generation;
        let row = (0..a.tab().view.len()).find(|&r| a.tab().entry_at(r).is_some_and(|e| e.target() == Some(c_path.as_str()))).unwrap();
        a.tab_mut().select_only_row(row);
        a.tab_mut().scroll = 7.0;
        // Del on it (the job itself is stood in for).
        std::fs::remove_file(&c_path).unwrap();
        let id = a.tab().id;
        let deleted = Outcome { ok: true, changed: vec![s.at("sub")], undo: Some(crate::fileops::undo::Step::Recycled { paths: vec![c_path.clone()] }), ..Default::default() };
        a.after_file_op(AfterJob::new(id), deleted);
        assert_eq!(a.tab().search.as_ref().unwrap().generation, generation, "not searched again");
        assert_eq!(a.tab().folder.entries.len(), 3, "not cleared");
        wait_until(&mut a, "the deleted result leaving", |a| a.tab().folder.entries.len() == 2);
        assert_eq!(result_paths(&a), vec![a_path.clone(), b_path.clone()]);
        assert!(a.tab().selected_entries().is_empty(), "nothing else is picked for the next Del");
        assert_eq!(a.tab().scroll, 7.0);
        // F2 on b report.txt: it's found again under its new name, and nothing jumps meanwhile.
        let renamed = join(&s.at("sub"), "b report 2.txt");
        std::fs::rename(&b_path, &renamed).unwrap();
        let step = crate::fileops::undo::Step::Renamed { dir: s.at("sub"), from: "b report.txt".into(), to: "b report 2.txt".into() };
        let done = Outcome { ok: true, changed: vec![s.at("sub")], created: Some((s.at("sub"), vec!["b report 2.txt".into()])), undo: Some(step), ..Default::default() };
        a.after_file_op(AfterJob::new(id), done);
        assert_ne!(a.tab().search.as_ref().unwrap().generation, generation, "searched again");
        assert!(!a.tab().folder.entries.is_empty(), "the list isn't cleared meanwhile");
        wait_until(&mut a, "the search again", |a| a.tab().search.as_ref().is_some_and(|s| s.done && s.refresh.is_none()) && a.tab().folder.entries.len() == 2 && result_paths(a).contains(&renamed));
        assert_eq!(result_paths(&a), vec![a_path, renamed]);
        assert!(a.tab().selected_entries().is_empty());
        assert_eq!(a.tab().scroll, 7.0);
    }

    /// Ctrl+Shift+N, then files put in the new folder from elsewhere: Ctrl+Z asks before it sends
    /// them to the Recycle Bin with it, and No leaves it all as it is (still there to undo).
    #[test]
    fn undo_of_a_new_folder_that_isnt_empty_any_more_asks_first() {
        use crate::ui::Command;
        use crate::fileops::undo::Step;
        let s = Scratch::new("undo-new");
        let work = s.at("Work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(join(&work, "notes-test.txt"), "mine").unwrap();
        let mut a = AppState::for_tests(crate::settings::Settings::default());
        a.hidden = true; // (no folder watch in a test)
        let made = Step::Made { paths: vec![work.clone()], what: "new folder" };
        a.history.done(made.clone());
        a.run(Command::Undo);
        let q = a.question.as_ref().expect("asked first");
        assert_eq!(q.title, "Move \u{201c}Work\u{201d} to the Recycle Bin?");
        assert!(!a.history.busy);
        a.answer(false);
        assert!(fileops::exists(&join(&work, "notes-test.txt")), "nothing was deleted");
        assert_eq!(a.history.next_undo(), Some(&made), "still there to undo");
        assert!(!a.history.can_redo());
    }

    /// Three cut and pasted; one of them can't go back (its name is taken again). Ctrl+Z moves the
    /// other two, Ctrl+Y can move them again, and the one left is still there to undo once the
    /// name is free.
    #[test]
    fn a_partly_done_undo_keeps_what_is_left() {
        use crate::ui::Command;
        use crate::fileops::undo::Step;
        let s = Scratch::new("undo-part");
        let (src, dst) = (s.at("src"), s.at("dst"));
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let pair = |n: &str| (join(&src, n), join(&dst, n));
        for n in ["one.txt", "two.txt", "three.txt"] {
            std::fs::write(join(&dst, n), n).unwrap();
        }
        let mut a = AppState::for_tests(crate::settings::Settings::default());
        a.hidden = true; // (no folder watch in a test)
        a.history.done(Step::Moved { pairs: vec![pair("one.txt"), pair("two.txt"), pair("three.txt")] });
        std::fs::write(join(&src, "two.txt"), "").unwrap();
        a.run(Command::Undo);
        finish_job(&mut a);
        assert!(fileops::exists(&join(&src, "one.txt")) && fileops::exists(&join(&src, "three.txt")));
        assert!(fileops::exists(&join(&dst, "two.txt")));
        assert!(a.history.can_redo(), "what went back can be redone");
        assert_eq!(a.history.next_undo(), Some(&Step::Moved { pairs: vec![pair("two.txt")] }), "what's left can still be undone");
        std::fs::remove_file(join(&src, "two.txt")).unwrap();
        a.run(Command::Undo);
        finish_job(&mut a);
        assert_eq!(std::fs::read_to_string(join(&src, "two.txt")).unwrap(), "two.txt");
        assert!(!a.history.can_undo());
        // Ctrl+Y twice: all three are in dst again.
        for _ in 0..2 {
            a.run(Command::Redo);
            finish_job(&mut a);
        }
        assert!(["one.txt", "two.txt", "three.txt"].iter().all(|n| fileops::exists(&join(&dst, n))));
    }

    #[test]
    fn extract_selected_and_all_inside_an_archive_go_to_the_folder_picked() {
        use std::io::Write;
        let s = Scratch::new("extract-inside");
        let zip = s.at("Photos #1.zip");
        let mut w = zip::ZipWriter::new(std::fs::File::create(&zip).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        for (name, data) in [("a.txt", "alpha"), ("docs/b.txt", "beta"), ("c.txt", "gamma")] {
            w.start_file(name, opts).unwrap();
            w.write_all(data.as_bytes()).unwrap();
        }
        w.finish().unwrap();
        let dest = s.at("out");
        std::fs::create_dir(&dest).unwrap();
        let mut a = AppState::for_tests(crate::settings::Settings::default());
        a.hidden = true; // (no folder watch in a test)
        let mut docs = entry("docs", 0x10);
        docs.kind = EntryKind::Folder;
        let t = &mut a.tabs[0];
        t.path = zip.clone();
        apply_listing(t, Folder { path: zip.clone(), entries: vec![entry("a.txt", 0x20), docs, entry("c.txt", 0x20)], ..Default::default() });
        // Nothing selected: Extract selected… says so, before any folder is asked for.
        a.extract_inside(false);
        assert_eq!(a.note(), Some("Select what to extract first."));
        // A file and a folder.
        a.tabs[0].selected = vec![true, true, false];
        let (_, items) = a.archive_chosen().unwrap();
        a.extract_inside_to(false, items.clone(), dest.clone());
        finish_job(&mut a);
        assert_eq!(a.note(), Some("Extracted 2 items to \u{201c}out\u{201d}."));
        assert_eq!(std::fs::read_to_string(join(&dest, "a.txt")).unwrap(), "alpha");
        assert_eq!(std::fs::read_to_string(join(&join(&dest, "docs"), "b.txt")).unwrap(), "beta");
        assert!(!fileops::exists(&join(&dest, "c.txt")));
        // Everything, with names already there numbered; Ctrl+Z takes back only what it made.
        a.extract_inside_to(true, items, dest.clone());
        finish_job(&mut a);
        assert_eq!(a.note(), Some("Extracted \u{201c}Photos #1.zip\u{201d} to \u{201c}out\u{201d}."));
        let mut there: Vec<String> = std::fs::read_dir(&dest).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        there.sort();
        assert_eq!(there, ["a (2).txt", "a.txt", "c.txt", "docs", "docs (2)"]);
        assert_eq!(a.history.next_undo(), Some(&crate::fileops::undo::Step::Made { paths: ["a (2).txt", "docs (2)", "c.txt"].iter().map(|n| join(&dest, n)).collect(), what: "extract" }));
    }

    #[test]
    fn archive_words_say_what_happens_inside_it() {
        assert_eq!(cut_in_archive_note(&["docs\\a.txt".to_string()], "C:\\t\\Photos.zip", "Ctrl+V"), "Cut \u{201c}a.txt\u{201d} from \u{201c}Photos.zip\u{201d}. Paste (Ctrl+V) in a folder to move it there.");
        assert_eq!(cut_in_archive_note(&["a".to_string(), "b".to_string()], "C:\\t\\x #1.7z", "Ctrl+V"), "Cut 2 items from \u{201c}x #1.7z\u{201d}. Paste (Ctrl+V) in a folder to move them there.");
        // Paste moved to another key, or given none.
        assert_eq!(cut_in_archive_note(&["a".to_string()], "C:\\t\\P.zip", "Ctrl+Alt+P"), "Cut \u{201c}a\u{201d} from \u{201c}P.zip\u{201d}. Paste (Ctrl+Alt+P) in a folder to move it there.");
        assert_eq!(cut_in_archive_note(&["a".to_string()], "C:\\t\\P.zip", ""), "Cut \u{201c}a\u{201d} from \u{201c}P.zip\u{201d}. Paste in a folder to move it there.");
        assert_eq!(paths_copied(1, None), "Path copied.");
        assert_eq!(paths_copied(3, None), "3 paths copied.");
        assert_eq!(paths_copied(1, Some("C:\\t\\Photos.zip")), "Path inside \u{201c}Photos.zip\u{201d} copied.");
        assert_eq!(paths_copied(2, Some("C:\\t\\\u{130}\u{f1} \u{1F600}.7z")), "2 paths inside \u{201c}\u{130}\u{f1} \u{1F600}.7z\u{201d} copied.");
    }

    #[test]
    fn delete_inside_an_archive_asks_in_its_terms_or_says_why_it_cant() {
        use std::io::Write;
        let s = Scratch::new("archive-delete");
        let zip_of = |entries: &[(&str, &[u8])]| {
            let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            for (name, data) in entries {
                w.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
                w.write_all(data).unwrap();
            }
            w.finish().unwrap().into_inner()
        };
        let zip = s.at("Photos.zip");
        std::fs::write(&zip, zip_of(&[("a.txt", b"a"), ("b.txt", b"b"), ("inner.zip", &zip_of(&[("c.txt", b"c"), ("d.txt", b"d")]))])).unwrap();
        let open = |a: &mut AppState, inner: &str| {
            let full = if inner.is_empty() { zip.clone() } else { format!("{zip}\\{inner}") };
            let listed = crate::archive::read(&zip, inner, &full);
            let t = &mut a.tabs[0];
            t.path = full;
            let n = listed.entries.len();
            apply_listing(t, listed);
            t.selected = vec![true; n];
        };
        let mut a = AppState::for_tests(crate::settings::Settings { confirm_delete: crate::settings::ConfirmDelete::Always, ..Default::default() });
        a.hidden = true; // (no folder watch in a test)
        // In the archive itself: asked, in the archive's words.
        open(&mut a, "");
        a.tabs[0].selected[2] = false;
        a.delete(false);
        let q = a.question.take().expect("asked");
        assert_eq!(q.title, "Delete 2 items from \u{201c}Photos.zip\u{201d}?");
        assert_eq!(q.text, "Ctrl+Z brings them back.");
        a.tabs[0].selected = vec![true, false, false];
        a.delete(true);
        let q = a.question.take().expect("asked");
        assert_eq!((q.title.as_str(), q.text.as_str()), ("Delete \u{201c}a.txt\u{201d} from \u{201c}Photos.zip\u{201d}?", "Ctrl+Z brings it back."));
        assert_eq!(a.archive_cant_change(), None);
        // Undo on another key, or left with none (Redo took its key): the line says so.
        a.settings.shortcuts.insert("Undo".into(), "F9".into());
        a.delete(true);
        assert_eq!(a.question.take().expect("asked").text, "F9 brings it back.");
        a.settings.shortcuts = [("Redo".to_string(), "Ctrl+Z".to_string())].into();
        a.delete(true);
        assert_eq!(a.question.take().expect("asked").text, "Undo brings it back.");
        a.settings.shortcuts.clear();
        // In the archive inside it: Del and Ctrl+X say why, and nothing is asked or cut.
        open(&mut a, "inner.zip");
        a.delete(false);
        assert!(a.question.is_none());
        assert_eq!(a.note(), Some(crate::archive::NESTED_NOTE));
        a.say("");
        a.copy_files(true);
        assert_eq!(a.note(), Some(crate::archive::NESTED_NOTE));
        assert!(a.archive_cut.is_none());
    }
}
