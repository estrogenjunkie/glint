//! The app's state: tabs, what each tab shows, the drives, light/dark - and the commands that change it.
//!
//! Folders are read on background threads. Each request gets a generation number; the result is
//! sent back through a channel and the window is woken with WM_APP_LOADED. A result whose
//! generation no longer matches what its tab is waiting for (the person already went elsewhere)
//! is dropped. The UI thread never waits for the disk.
//!
//! The active tab's folder is watched (watch.rs). When something in it changes, the folder is read
//! again quietly in the background and merged in (`reload`, `merge_listing`): the selection, the
//! cursor and the rows on screen stay on the same items. A tab that wasn't watched while in the
//! background is read again the same way when it's shown.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, DBT_DEVICEARRIVAL, DBT_DEVICEQUERYREMOVEFAILED, DBT_DEVICEREMOVECOMPLETE, WM_APP};

pub use crate::folder::SortKey;
use crate::sidebar::extraplaces;
use crate::fileops::{self, Outcome};
use crate::list::groups::{Group, GroupBy};
use crate::folder::{self, Drive, Entry, Folder, NameFilter};
use crate::icons::Icons;
use crate::keymap::{self, Action};
use crate::log;
use crate::home::recent;
use crate::fileops::recycle;
use crate::search::{self, Search};
use crate::settings::{self, ListSize, NewTab, SavedTab, Settings, ViewMode};
use crate::shell::{self, ComGuard};
use crate::menu::shellmenu;
use crate::skin;
use crate::sortwin::sortrecipe::{self, Recipe};
use crate::theme::{size, Theme};
use crate::ui::Command;
use crate::folder::watch::{self, Armed, Watcher};

mod bin;
pub(crate) mod disk;
mod files;
pub mod git;
// The form box's forms: naming a workspace, renaming many items (form.rs draws them).
mod forms;
pub use forms::{Form, Preview};
mod places;
mod split;
// Workspaces: the open tabs saved under a name.
pub mod workspaces;
pub use files::{Question, RenameRequest, THIS_PC_NOTE};
pub use places::can_pin;
// Background mode and folders from outside (life.rs): hiding, coming back, opening a folder sent by
// another glint.exe.
mod life;
// The skin in use, light or dark, and the skins folder's news (skin.rs).
mod skins;
// The tree view: folders opening in place (app/tree.rs).
mod tree;
pub use tree::Tree;

/// Posted to the window when a background job (folder, drives) has a result waiting.
pub const WM_APP_LOADED: u32 = WM_APP + 1;

/// How long a status-bar note ("Path copied") stays before the item counts come back.
pub const NOTE_SECONDS: f64 = 5.0;
/// How long "Moved 3 items to the Recycle Bin. Undo" stays, so there's time to click Undo.
pub const UNDO_NOTE_SECONDS: f64 = 10.0;

/// While a folder takes a moment to read (a network drive, a disc spinning up), the list keeps
/// showing the folder you came from for this long - nearly every folder is in well before, so
/// nothing flashes - and then says "Loading…" instead of files that aren't in the folder the path
/// bar now names (and that a click would otherwise open).
pub const LOADING_DELAY: Duration = Duration::from_millis(250);

/// A folder read that is under way.
#[derive(Clone, Debug)]
pub struct Pending {
    pub generation: u64,
    pub started: Instant,
}

/// One tab: a folder, its history, and how it's shown.
pub struct Tab {
    pub id: u64,
    /// The folder this tab is at ("" = This PC). Changes as soon as you navigate, before the
    /// listing arrives.
    pub path: String,
    pub back: Vec<String>,
    pub forward: Vec<String>,
    /// The last listing that arrived (may still be the previous folder while a new one loads).
    pub folder: Folder,
    /// What the list shows, in order: indexes into `folder.entries` after filtering and sorting.
    pub view: Vec<u32>,
    /// Entry index -> position in `view` (u32::MAX if filtered out).
    pos: Vec<u32>,
    /// Per entry: is it selected?
    pub selected: Vec<bool>,
    /// The entry with the keyboard cursor.
    pub focus: Option<usize>,
    /// Where a Shift-selection starts.
    pub anchor: Option<usize>,
    pub sort: SortKey,
    pub descending: bool,
    /// What the search bar holds: only names it matches are shown (folder.rs `NameFilter`: several
    /// words, or a pattern like `*.pdf`).
    pub filter: String,
    /// Show hidden items / protected operating-system files too, and keep folders above files (the
    /// settings of the same names; every tab has a copy so `rebuild_view` needs nothing else).
    pub show_hidden: bool,
    pub show_system: bool,
    pub folders_first: bool,
    /// The custom sort order, while it's on ("CustomSort"): it sorts instead of the column, and
    /// decides where folders go (folders_first is left alone), in folders it has rules for (see
    /// `custom_here`).
    pub custom: Option<Arc<Recipe>>,
    /// A column was picked in this folder while the custom sort order sorted it: the column sorts
    /// it for now, until the tab goes to another folder (or the rules change).
    pub column_now: bool,
    /// The same rules, read for their views (-large_icons…), whether the custom sort order is on or
    /// off: a folder they give a view is shown that way (`own_view` elsewhere).
    pub views: Option<Arc<Recipe>>,
    /// Searching the folder's subfolders for the filter text (search.rs): while this is set,
    /// `folder` holds the results (each with its full path as `target`) and the folder's own
    /// listing waits in the search.
    pub search: Option<Search>,
    /// The folder on its way was asked for by `AppState::navigate`: if it turns out to be a file,
    /// the file opens and the tab stays where it was (a file path typed in the path bar). Holds
    /// the Forward list going there emptied, to put back then.
    opens_file: Option<Vec<String>>,
    /// How many entries show when no filter is typed (the listing minus hidden items), for "3 of
    /// 12 items".
    pub visible_total: usize,
    /// Which of the Image dimensions and Duration columns something in the view can fill (media::here):
    /// they only show then.
    pub media_here: crate::list::media::Columns,
    /// Duplicates shown: how many sets and the bytes their extra copies take (status.rs), worked
    /// out with the view instead of on every frame.
    pub dupes_summary: Option<(usize, u64)>,
    /// The list's scroll offset in DIPs. The list view owns the animation; it lives here so each
    /// tab keeps its place.
    pub scroll: f32,
    /// Ask the list to scroll the focused row into view on its next paint.
    pub reveal_focus: bool,
    pub loading: Option<Pending>,
    /// How long the last folder took from "go" to "on screen", in ms.
    pub load_ms: Option<f64>,
    /// Name to select when the next listing arrives (going up selects the folder you came from).
    select_after_load: Option<String>,
    /// A quiet re-read of the folder is under way (its generation; see `AppState::reload`).
    reloading: Option<u64>,
    /// The folder changed while it was being read: read it once more when that read is done.
    stale: bool,
    /// Items renamed in the folder since it was last merged in (old, new, lower case), so the
    /// selection follows them.
    renamed: Vec<(String, String)>,
    /// Items to select when the next listing arrives, after a paste, rename or delete (app/files.rs).
    pending_select: Option<files::PendingSelect>,
    /// Open the name box on an item: a new folder, or a rename to try again. The list does it.
    pub rename_request: Option<RenameRequest>,
    /// Waiting for the item Windows' "New ›" makes, to open its name box (app/files.rs).
    appear: Option<files::Appear>,
    /// How the list shows this tab now: details, list, icons or tree (the VIEW button, or the view
    /// rules for this folder).
    pub view_mode: ViewMode,
    /// The tab's own view, for folders the view rules say nothing about (the VIEW button picked in
    /// one of those, Settings' View). Remembered with the tab.
    pub own_view: ViewMode,
    /// The views picked with VIEW in folders, shared by every tab (`AppState::folder_views`).
    pub folder_views: FolderViews,
    /// The icon sizes picked between the steps in folders, shared the same way.
    pub folder_sizes: FolderSizes,
    /// The Git repository the folder is in and what Git says of it (app/git.rs), and the folder
    /// last asked about (None: ask again).
    pub git: Option<git::TabGit>,
    pub git_asked: Option<String>,
    /// Group by picked in folders, shared the same way.
    pub folder_groups: FolderGroups,
    /// The icon size shown now when it's between the views' own (Ctrl+wheel, VIEW's Size), in
    /// DIPs; None: the view's own size.
    pub icon_px: Option<f32>,
    /// The folders open in the tree view, whose items follow the folder's own in `folder.entries`
    /// (app/tree.rs).
    pub tree: Tree,
    /// Pinned ("Pin tab"): it sits at the left with the other pinned tabs, and ×, Ctrl+W, a
    /// middle-click and "Close other tabs" leave it open. Only its right-click "Close tab" closes it.
    pub pinned: bool,
    /// The folder sizes of this listing have been asked for (foldersize.rs; a new listing asks
    /// again).
    sizes_asked: bool,
    /// A folder size came in while the tab is sorted by size: it sorts again.
    resize_sort: bool,
    /// How the list scrolls this tab, from its last frame: the size of one step (a row, a row of
    /// tiles, a column of the List view) and how many items it holds. A re-read keeps the item at
    /// the top in place with it (`merge_listing`). None until the list has drawn the tab.
    pub lines: Option<(f32, usize)>,
    /// Group by (groups.rs): what the list is grouped by in this tab.
    pub group_by: GroupBy,
    /// The groups shown now (empty when the list isn't grouped here; see `grouped_here`).
    pub groups: Vec<Group>,
    /// The groups folded shut (by key), in the folder `folded_in`: another folder opens them all.
    pub folded: HashSet<String>,
    folded_in: String,
}

impl Tab {
    /// The custom sort order, when it decides this folder's order: it's on, this is a real folder
    /// (This PC's drives and Network's computers keep their own order, and duplicates their sets),
    /// and some of its rules are for this folder. In a folder none are for (only "in …" rules, for other folders), the
    /// column sorts as usual.
    pub fn custom_here(&self) -> Option<&Arc<Recipe>> {
        let dupes = self.search.as_ref().is_some_and(|s| s.is_dupes());
        self.custom.as_ref().filter(|r| !self.column_now && !dupes && !self.folder.path.is_empty() && !recent::is_recent(&self.folder.path) && !extraplaces::is_machines(&self.folder.path) && r.applies(&self.folder.path))
    }

    pub(crate) fn new(id: u64, path: String) -> Tab {
        Tab {
            id,
            path,
            back: Vec::new(),
            forward: Vec::new(),
            folder: Folder::default(),
            view: Vec::new(),
            pos: Vec::new(),
            selected: Vec::new(),
            focus: None,
            anchor: None,
            sort: SortKey::Name,
            descending: false,
            filter: String::new(),
            show_hidden: false,
            show_system: false,
            folders_first: true,
            custom: None,
            column_now: false,
            views: None,
            search: None,
            opens_file: None,
            visible_total: 0,
            media_here: Default::default(),
            dupes_summary: None,
            scroll: 0.0,
            reveal_focus: false,
            loading: None,
            load_ms: None,
            select_after_load: None,
            reloading: None,
            stale: false,
            renamed: Vec::new(),
            pending_select: None,
            rename_request: None,
            appear: None,
            view_mode: ViewMode::Details,
            own_view: ViewMode::Details,
            folder_views: FolderViews::default(),
            folder_sizes: FolderSizes::default(),
            git: None,
            git_asked: None,
            folder_groups: FolderGroups::default(),
            icon_px: None,
            tree: Tree::default(),
            lines: None,
            sizes_asked: false,
            resize_sort: false,
            pinned: false,
            group_by: GroupBy::None,
            groups: Vec::new(),
            folded: HashSet::new(),
            folded_in: String::new(),
        }
    }

    /// Whether the list shows groups now: Group by is on, the view is Details or icons (List and
    /// Tree stay as they are), and this is a folder or search results, not This PC, Home, Network or
    /// the duplicates.
    pub fn grouped_here(&self) -> bool {
        !self.group_by.is_none() && self.groups_can_show() && !self.folder.path.is_empty() && !recent::is_recent(&self.folder.path) && !extraplaces::is_machines(&self.folder.path)
    }

    /// Whether this view can show groups at all: Details or icons (List and Tree stay as they
    /// are), and not the duplicates in their sets.
    fn groups_can_show(&self) -> bool {
        !matches!(self.view_mode, ViewMode::List | ViewMode::Tree) && !self.tree.is_open() && !self.search.as_ref().is_some_and(|s| s.is_dupes())
    }

    /// Whether Group by is offered here (SORT and the right-click menu): not on This PC or Home,
    /// which have their own layout.
    /// Nor in List or Tree view or the duplicates, where groups never show (picking it there did
    /// nothing you could see).
    /// Nor on Disk space's page, which has its own layout too, or for Network's computers and what
    /// they share, which have no dates and are all of one type.
    pub fn can_group(&self) -> bool {
        !self.path.is_empty() && !recent::is_recent(&self.path) && !crate::diskpage::diskspace::is_disk(&self.path) && !extraplaces::is_machines(&self.path) && self.groups_can_show()
    }

    /// Folds a group shut, or opens it again (a click on its heading).
    pub fn toggle_group(&mut self, key: &str) {
        if !self.folded.remove(key) {
            self.folded.insert(key.to_string());
        }
        self.sort_again();
    }

    /// Group by: groups the list by `by` (None: no groups), and the folder remembers it (not one
    /// the view rules group: there it lasts until the folder is opened again).
    pub fn set_group(&mut self, by: GroupBy) {
        // (Not offered where groups can't show; a stray pick there would quietly group the folder.)
        if !self.can_group() {
            return;
        }
        // While another folder is on its way (a slow one still shows the folder left), the pick is
        // for the folder being opened: it shows once that is read.
        let going = self.path != self.folder.path;
        let folder = if going { self.path.clone() } else { self.folder.path.clone() };
        if self.ruled_grouping(&folder).is_none() && !folder.is_empty() {
            if let Ok(mut m) = self.folder_groups.lock() {
                let k = folder_key(&folder);
                if by.is_none() {
                    m.remove(&k);
                } else {
                    m.insert(k, by);
                }
            }
        }
        if going {
            return;
        }
        if self.group_by != by {
            self.group_by = by;
            self.folded.clear();
            self.sort_again();
            self.reveal_focus = true;
        }
    }

    /// The Group by the view rules give a folder (-group_by_date…).
    fn ruled_grouping(&self, folder: &str) -> Option<GroupBy> {
        self.views.as_ref().filter(|_| !recycle::is_bin(folder)).and_then(|r| r.grouping_for(folder))
    }

    /// How a folder is grouped in this tab: as the view rules say, else as picked there, else not.
    pub fn group_for(&self, folder: &str) -> GroupBy {
        self.ruled_grouping(folder).or_else(|| self.folder_groups.lock().ok()?.get(&folder_key(folder)).copied()).unwrap_or_default()
    }

    /// The entry shown at row `row` of the list.
    pub fn entry_at(&self, row: usize) -> Option<&Entry> {
        self.view.get(row).and_then(|&i| self.folder.entries.get(i as usize))
    }

    /// The entry index shown at row `row`.
    pub fn index_at(&self, row: usize) -> Option<usize> {
        self.view.get(row).map(|&i| i as usize)
    }

    /// The row an entry is shown at (None if filtered out).
    pub fn row_of(&self, entry: usize) -> Option<usize> {
        self.pos.get(entry).copied().filter(|&p| p != u32::MAX).map(|p| p as usize)
    }

    /// The keyboard cursor's row.
    pub fn focus_row(&self) -> Option<usize> {
        self.focus.and_then(|e| self.row_of(e))
    }

    /// The keyboard cursor's entry, when its row is in sight (the filter or the hidden-files choice
    /// can hide it, and then Enter mustn't open it).
    pub fn focus_in_sight(&self) -> Option<usize> {
        self.focus.filter(|&e| self.row_of(e).is_some())
    }

    /// True while the list should say "Loading…" rather than show (and let you click) the folder
    /// you came from: another folder has been on its way for longer than LOADING_DELAY.
    pub fn waiting_long(&self) -> bool {
        self.waiting_long_in().is_some_and(|left| left.is_zero())
    }

    /// How long until `waiting_long` turns true (zero once it is); None when no other folder is
    /// on its way. The window sets a timer with this, so the change shows without polling.
    pub fn waiting_long_in(&self) -> Option<Duration> {
        let p = self.loading.as_ref().filter(|_| self.folder.path != self.path)?;
        Some(LOADING_DELAY.saturating_sub(p.started.elapsed()))
    }

    pub fn is_selected(&self, entry: usize) -> bool {
        self.selected.get(entry).copied().unwrap_or(false)
    }

    /// Whether the list shows search results (from the folder and its subfolders) rather than the
    /// folder itself.
    pub fn is_searching(&self) -> bool {
        self.search.is_some()
    }

    /// What tells an item apart from every other one in the list, in lower case (`Entry::key`): its
    /// name - or, where items can share a name, where it really is: a search result's full path
    /// (results come from many folders), a Recycle Bin item's place in the bin, a drive's root.
    /// Right-click menus find their items again by it (menu.rs, app/files.rs).
    pub fn item_key(&self, entry: usize) -> String {
        self.folder.entries.get(entry).map(Entry::key).unwrap_or_default()
    }

    /// Re-applies the hidden-files choice, filter and sort (keeps the selection).
    pub fn rebuild_view(&mut self) {
        self.folder.names = None; // the entries may have changed
        self.sort_again();
    }

    /// The same, when the entries are still the same ones, by the same names: only the sort, their
    /// sizes or what shows of them changed. (Quicker: what is known about the names still counts.)
    pub fn sort_again(&mut self) {
        self.folder.order = None;
        self.rebuild_sorted();
    }

    /// The column sort of the list as it is now; None where something else puts it in order (folder
    /// rules, Home, duplicates, values read in the background).
    fn column_sort(&self) -> Option<folder::Sorting> {
        let own_order = self.custom_here().is_some()
            || (recent::is_recent(&self.folder.path) && !self.column_now)
            || self.search.as_ref().is_some_and(|s| s.is_dupes())
            || matches!(self.sort, SortKey::Dimensions | SortKey::Length | SortKey::Folder);
        (!own_order).then_some(folder::Sorting { key: self.sort, descending: self.descending, folders_first: self.folders_first })
    }

    /// The column sort the folder at `path` will have once it's read, for the thread that reads it.
    /// (Only a head start: `rebuild_sorted` sorts again if the list turns out to be sorted otherwise.)
    fn sort_ahead(&self) -> Option<folder::Sorting> {
        (!matches!(self.sort, SortKey::Dimensions | SortKey::Length | SortKey::Folder))
            .then_some(folder::Sorting { key: self.sort, descending: self.descending, folders_first: self.folders_first })
    }

    /// Works out the view, from the folder's kept order when it has the right one (the search bar's
    /// text changed, and nothing else: that order still counts).
    fn rebuild_sorted(&mut self) {
        if self.sort == SortKey::Folder && self.search.is_none() && !extraplaces::is_tag_page(&self.folder.path) {
            // Sorted by the Folder column of search results or a tag's page (a tab copied or reopened
            // from one, or gone on to a folder): without them there's no such column, so by name.
            (self.sort, self.descending) = (SortKey::Name, false);
        }
        let filter = NameFilter::new(&self.filter);
        let entries = &self.folder.entries;
        self.view.clear();
        self.visible_total = 0;
        // (In the order the entries lie in memory, which is quicker than in sorted order.)
        for (i, e) in entries.iter().enumerate() {
            if !e.is_visible(self.show_hidden, self.show_system) {
                continue;
            }
            self.visible_total += 1;
            if filter.keeps_item(e, || e.path_in(&self.folder.path)) {
                self.view.push(i as u32);
            }
        }
        // Many items to show: they are picked from the kept order. A few are sorted quicker than
        // that. (A tree's open folders put their items among the entries: `nest` sorts those.)
        let sorted = self.folder.order.as_ref().filter(|o| {
            o.rows.len() == entries.len() && self.view.len() >= entries.len() / 64 && !self.tree.is_open() && self.column_sort() == Some(o.by)
        });
        if let Some(order) = sorted {
            let mut kept = vec![false; entries.len()];
            for &i in &self.view {
                kept[i as usize] = true;
            }
            self.view.clear();
            self.view.extend(order.rows.iter().filter(|&&i| kept[i as usize]));
        }
        let by = folder::Sorting { key: self.sort, descending: self.descending, folders_first: self.folders_first };
        match self.custom_here().cloned() {
            None if sorted.is_some() => {}
            Some(recipe) => {
                let names = folder::names_for(entries, &self.view, &mut self.folder.names);
                recipe.sort(&names, &mut self.view, &self.folder.path, &sortrecipe::Clock::now())
            }
            // Home: its folders, then the recent files newest first, until a column is clicked there.
            None if recent::is_recent(&self.folder.path) && !self.column_now => {}
            // Duplicates: set by set, biggest first, as they were found (until a column is clicked).
            None if self.search.as_ref().is_some_and(|s| s.is_dupes()) && !self.column_now => {}
            // Image dimensions and Duration: by what media.rs has read so far (list.rs sorts again as more
            // comes in).
            None if matches!(self.sort, SortKey::Dimensions | SortKey::Length) => {
                let names = folder::names_for(entries, &self.view, &mut self.folder.names);
                crate::list::media::sort_view(&names, &mut self.view, &self.folder.path, by)
            }
            None => folder::sort_view(&folder::names_for(entries, &self.view, &mut self.folder.names), &mut self.view, by),
        }
        // The tree view: each open folder's items right under it, sorted among themselves.
        if self.tree.is_open() {
            tree::nest(&self.folder, &self.tree, &mut self.view);
        }
        // Group by: the groups, in the sort's order inside each; folded ones' items leave the view.
        if self.folded_in != self.folder.path {
            self.folded.clear();
            self.folded_in = self.folder.path.clone();
        }
        self.groups = if self.grouped_here() {
            crate::list::groups::group(entries, &mut self.view, self.group_by, &self.folded, &sortrecipe::Clock::now())
        } else {
            Vec::new()
        };
        self.media_here = crate::list::media::here(entries, &self.view, &self.folder.path);
        self.dupes_summary = self.search.as_ref().is_some_and(|s| s.is_dupes()).then(|| crate::status::dupes_summary(entries, &self.view));
        self.pos = vec![u32::MAX; entries.len()];
        for (row, &i) in self.view.iter().enumerate() {
            self.pos[i as usize] = row as u32;
        }
        // Hidden by the filter (or as a hidden file) means not selected (otherwise "3 selected" would
        // count things you can't see).
        for (i, sel) in self.selected.iter_mut().enumerate() {
            if self.pos[i] == u32::MAX {
                *sel = false;
            }
        }
    }

    // ----- selection (rows are positions in the list, entries are indexes into folder.entries)

    pub fn clear_selection(&mut self) {
        self.selected.iter_mut().for_each(|s| *s = false);
    }

    /// Select just this row and put the cursor there.
    pub fn select_only_row(&mut self, row: usize) {
        self.clear_selection();
        if let Some(e) = self.index_at(row) {
            self.selected[e] = true;
            self.focus = Some(e);
            self.anchor = Some(e);
        }
    }

    /// Ctrl-click: flip one row.
    pub fn toggle_row(&mut self, row: usize) {
        if let Some(e) = self.index_at(row) {
            self.selected[e] = !self.selected[e];
            self.focus = Some(e);
            self.anchor = Some(e);
        }
    }

    /// Shift-click / Shift+arrows: select from the anchor to `row` (adding to the selection if `add`).
    pub fn select_range_to(&mut self, row: usize, add: bool) {
        let anchor_row = self.anchor.and_then(|a| self.row_of(a)).unwrap_or(row);
        if !add {
            self.clear_selection();
        }
        let (lo, hi) = (anchor_row.min(row), anchor_row.max(row));
        for r in lo..=hi.min(self.view.len().saturating_sub(1)) {
            let e = self.view[r] as usize;
            self.selected[e] = true;
        }
        self.focus = self.index_at(row);
        if self.anchor.is_none() {
            self.anchor = self.focus;
        }
    }

    pub fn select_all(&mut self) {
        for &i in &self.view {
            self.selected[i as usize] = true;
        }
    }

    /// Indexes of the selected entries, in list order.
    pub fn selected_entries(&self) -> Vec<usize> {
        self.view.iter().map(|&i| i as usize).filter(|&i| self.selected[i]).collect()
    }

    /// (number selected, total bytes of the selected files).
    pub fn selection_summary(&self) -> (usize, u64) {
        let mut n = 0;
        let mut bytes = 0;
        for (i, &s) in self.selected.iter().enumerate() {
            if s {
                n += 1;
                if !self.folder.entries[i].is_container() {
                    bytes += self.folder.entries[i].size;
                }
            }
        }
        (n, bytes)
    }

    fn set_sort(&mut self, key: SortKey, descending: bool) {
        self.sort = key;
        self.descending = descending;
        self.sort_again();
        self.reveal_focus = true;
    }
}

/// How a folder's path is remembered (Group by): lower case, without a trailing backslash.
fn folder_key(path: &str) -> String {
    path.trim_end_matches('\\').to_lowercase()
}

/// A sort column's title, as the list shows it ("Sorted by Date modified."; in the
/// Recycle Bin, `bin`, the date is the date deleted).
fn column_title(key: SortKey, bin: bool) -> &'static str {
    match key {
        SortKey::Name => "Name",
        SortKey::Date if bin => "Date deleted",
        SortKey::Date => "Date modified",
        SortKey::Type => "Type",
        SortKey::Size => "Size",
        SortKey::Created => "Date created",
        SortKey::Folder => "Folder",
        SortKey::Dimensions => "Image dimensions",
        SortKey::Length => "Duration",
    }
}

/// A closed tab, kept for Ctrl+Shift+T.
#[derive(Clone)]
struct ClosedTab {
    /// Where it was in the tab row.
    index: usize,
    path: String,
    back: Vec<String>,
    forward: Vec<String>,
    sort: SortKey,
    descending: bool,
    view: ViewMode,
    pinned: bool,
}

impl ClosedTab {
    /// Tab `t`, closed from place `index`.
    fn of(index: usize, t: &Tab) -> ClosedTab {
        ClosedTab { index, path: t.path.clone(), back: t.back.clone(), forward: t.forward.clone(), sort: t.sort, descending: t.descending, view: t.own_view, pinned: t.pinned }
    }
}

/// How many closed tabs Ctrl+Shift+T can bring back.
const CLOSED_TABS_KEPT: usize = 10;

/// Results coming back from background threads.
enum Loaded {
    /// The first items of a folder that is still being read (`Folder` follows with all of them).
    Early { tab_id: u64, generation: u64, folder: Folder },
    Folder { tab_id: u64, generation: u64, folder: Folder, finished: Instant },
    /// A quiet re-read of the folder a tab already shows (see `AppState::reload`).
    Reload { tab_id: u64, generation: u64, folder: Folder },
    /// A network folder whose last seen files are on screen answered at last (lastseen.rs).
    Reached { tab_id: u64, folder: Folder },
    /// The drive list; the number tells reads apart, so one that finishes late can't undo a newer one.
    Drives(u64, Vec<Drive>),
    /// A drive was asked to eject ("D:\\", its name): whether it's gone (eject.rs).
    Ejected { root: String, name: String, done: bool },
    /// The cloud and Linux folders found (extraplaces.rs).
    Extras(Vec<crate::sidebar::extraplaces::Extra>),
    /// A file job (copy, delete, rename...) finished; see app/files.rs.
    FileOp { after: files::AfterJob, outcome: Outcome },
    /// More results of a tab's subfolder search (search.rs).
    Search { tab_id: u64, generation: u64, batch: search::Batch },
    /// Windows said the Recycle Bin changed (app/bin.rs).
    BinChanged,
    /// A folder open in a tab's tree view was read (app/tree.rs).
    Branch { tab_id: u64, key: String, generation: u64, folder: Folder },
    /// Items taken out of a .zip or .7z, to open or to copy (app/files.rs `extract_then`).
    /// `ask`: it stopped for an archive's password (which one, and what to take out again).
    Extracted { result: Result<Vec<String>, String>, then: Then, ask: Option<(crate::archive::Ask, String, Vec<String>)> },
    /// The total size of a folder in a tab's listing (foldersize.rs).
    FolderSize { tab_id: u64, dir: String, bytes: u64 },
    /// The files of a tab's duplicates list or search results that are gone after a file job
    /// (app/files.rs).
    DupesGone { tab_id: u64, gone: std::collections::HashSet<String> },
    /// A look at a drive for Disk space finished (app/disk.rs); None when it couldn't be done.
    Disk { drive: String, result: Option<(crate::diskpage::diskspace::Look, Option<crate::diskpage::diskspace::Remembered>)> },
    /// A look at a drive got further: paint its page again.
    DiskProgress,
}

/// What happens to items once they're taken out of an archive (app/files.rs `extract_then`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Then {
    /// Open the first one.
    Open,
    /// Windows' "Open with" window for the first one.
    OpenWith,
    /// Put them all on the clipboard (for that Ctrl+C: `AppState::clip_turn`).
    Copy(u32),
}

/// The sort editor's Ctrl+Z and Ctrl+Y steps while it's closed: the rules as it left them, and
/// the steps back and forward (the rules then, and where the cursor was).
/// The view picked with VIEW in each folder, by its path in lower case (app/tree.rs).
pub type FolderViews = Arc<Mutex<std::collections::BTreeMap<String, ViewMode>>>;
/// Group by picked in each folder (groups.rs), by its path in lower case.
pub type FolderGroups = Arc<Mutex<std::collections::BTreeMap<String, GroupBy>>>;
/// The icon size picked in each folder (between the views' own), by its path in lower case.
pub type FolderSizes = Arc<Mutex<std::collections::BTreeMap<String, u16>>>;

pub type SortHistory = (String, Vec<(String, usize)>, Vec<(String, usize)>);

/// Everything the window shows. Lives on the UI thread.
pub struct AppState {
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub dark: bool,
    pub theme: Theme,
    /// The choices from settings.json and the Settings window (Show hidden files, New tabs open,
    /// Ask before deleting...). Change them here: the window notices and saves them a moment later
    /// (see `snapshot` and window.rs). Its remembered state (tabs, window position) is only
    /// up to date in `snapshot`.
    pub settings: Settings,
    /// Settings is open as a tab ("Display settings as": Tab): the tab strip shows its tab after the
    /// folders' (window.rs keeps it up to date). It's never one of `tabs`, so never saved.
    pub settings_tab: bool,
    /// ...and it's the tab on screen (`on_settings`). `active` stays the folder's tab used before,
    /// where closing Settings goes back to.
    pub settings_shown: bool,
    /// Recently closed tabs, the last one at the end.
    closed: Vec<ClosedTab>,
    /// All drives (for This PC, the sidebar and drive names in paths). Filled shortly after start.
    pub drives: Vec<Drive>,
    /// The cloud and Linux folders (the sidebar's "Cloud and Linux"), looked for in the background
    /// at start and on refresh; `extras_asked`: a look is under way.
    pub extras: Vec<crate::sidebar::extraplaces::Extra>,
    extras_asked: bool,
    pub icons: Icons,
    /// Watches for the folders open in the active tab's tree view (app/tree.rs).
    branch_watch: Vec<tree::BranchWatch>,
    /// Process start to first frame on screen, in ms.
    pub startup_ms: Option<f64>,
    /// A short note for the status bar ("Path copied") and when it was said. It shows for
    /// NOTE_SECONDS, or until the next navigation.
    note: Option<(String, Instant)>,
    /// The note offers Undo (a delete to the Recycle Bin just happened): the status bar shows an
    /// Undo button after it, and the note stays UNDO_NOTE_SECONDS. It holds the undo list's
    /// [`crate::fileops::undo::History::changes`] when it was said: once another step is recorded (a rename
    /// right after the delete), the button would undo that instead, so it goes.
    note_undo: Option<u64>,
    /// The note is about a workspace just opened, added or removed: what its Undo puts back
    /// (app/workspaces.rs).
    workspace_undo: Option<workspaces::Before>,
    /// A required fix (hotfix) that couldn't be installed: the version. The status bar stays red
    /// until Glint is restarted, when it looks again.
    pub update_needed: Option<String>,
    /// A question waiting for an answer before a file job runs (ask.rs shows it).
    pub question: Option<Question>,
    next_question: u64,
    /// The items Glint cut to the clipboard (drawn faded while they're there).
    cut: Option<files::CutMark>,
    /// Ctrl+C / Ctrl+X so far: items still being taken out of an archive for an older one don't go
    /// on the clipboard once they're out (files.rs).
    clip_turn: u32,
    /// Ctrl+C inside an archive is taking its items out: Ctrl+V waits for them.
    taking_out: bool,
    /// Items cut inside a .zip or .7z (Ctrl+X there): Ctrl+V moves them (files.rs).
    archive_cut: Option<files::ArchiveCut>,
    /// Items being dragged out of a .zip or .7z, as (the archive, their paths inside it, the
    /// temporary folder they were taken out to): dropped in the same archive, they're moved within
    /// it (files.rs).
    pub drag_from_archive: Option<(String, Vec<String>, String)>,
    /// The "Subfolders" switch next to the search bar (Ctrl+Shift+F): the filter searches the
    /// subfolders too (search.rs). Not remembered.
    pub subfolders: bool,
    hwnd: Arc<AtomicIsize>,
    tx: Sender<Loaded>,
    rx: Receiver<Loaded>,
    next_generation: u64,
    next_tab_id: u64,
    /// Watches the active tab's folder (watch.rs).
    watcher: Watcher,
    /// Split view (app/split.rs): the tab in the other half (by id), the tab that was active last
    /// time it was checked, and the other half's folder watch.
    pub split: Option<u64>,
    split_last: u64,
    split_watch: Watcher,
    /// Git status for the folders on screen (app/git.rs).
    git: git::GitReads,
    /// The window is hidden in the background (life.rs): nothing is watched until it's back.
    hidden: bool,
    /// Tabs whose subfolder search was stopped when the window went to the background (it could
    /// walk a whole drive while nobody looks); they search again when it comes back (app/life.rs).
    /// As (tab id, it was a duplicate search).
    searches_stopped: Vec<(u64, bool)>,
    /// Drive-list reads asked for, and the newest one shown (see `Loaded::Drives`).
    drives_asked: u64,
    drives_shown: u64,
    /// The drives being ejected right now ("D:\\"): not asked twice.
    ejecting: Vec<String>,
    /// Disk space's looks, by drive (app/disk.rs).
    pub disks: disk::Disks,
    /// Windows telling about changes to the Recycle Bin while the active tab (this id) shows it
    /// (None inside when that couldn't be started). See app/bin.rs.
    bin_watch: Option<(u64, Option<recycle::Watch>)>,
    /// Every skin there is: the built-in ones and the person's own (skin.rs, app/skins.rs). The one
    /// in use is `settings.skin`, drawn with `theme`.
    pub skins: skin::Library,
    /// Goes up whenever `theme` changes, so the windows can follow (their text boxes' colours,
    /// Windows' menus, the font).
    pub theme_generation: u64,
    /// The sort editor's cursor and scroll while it's made again (DETACH / DOCK, sortwin.rs).
    pub sort_caret: Option<(usize, f32)>,
    /// How big the room is that the wallpaper is laid out in (window.rs `layout`, DIPs): the skin
    /// editor's pictures of it have that shape.
    pub wallpaper_room: (f32, f32),
    /// Every folder renamed or moved in Glint, in order (from, to): the Folder rules editor, open
    /// meanwhile, makes the same change to its own copy of the rules before it uses them.
    pub rules_moved: Vec<(String, String)>,
    /// Whether that editor is open: only then are renames kept for it (else the list would grow
    /// with every rename for as long as Glint runs). See `rules_editor_opened` / `_closed`.
    rules_editor_open: bool,
    /// The local day (days since 1601) the lists were last sorted and grouped on: "Today" and
    /// "Yesterday" move on when it changes (`new_day`).
    day_seen: i64,
    /// The sort editor's Ctrl+Z and Ctrl+Y steps, kept while it's closed (for the rules as they
    /// were left): (the rules, undo steps, redo steps).
    pub sort_history: Option<SortHistory>,
    /// The view picked in each folder (settings.json "FolderViews"), shared with every tab.
    pub folder_views: FolderViews,
    /// The icon size picked in each folder (settings.json "FolderIconSizes"), shared the same way.
    pub folder_sizes: FolderSizes,
    /// Group by picked in each folder (settings.json "FolderGroups"), shared with every tab.
    pub folder_groups: FolderGroups,
    /// What Ctrl+Z and Ctrl+Y undo and redo (undo.rs). Not remembered after Glint closes.
    pub history: crate::fileops::undo::History,
    /// A form waiting to be filled in (form.rs shows it, app/forms.rs says what it does).
    pub form: Option<Form>,
    /// Works out the sizes of the folders in the open tab (foldersize.rs).
    sizer: [crate::list::foldersize::Sizer; 2],
    /// The tab whose folders it's sizing, and where each folder is in its listing (lower-case
    /// path -> entry).
    sizing: [Option<(u64, HashMap<String, usize>)>; 2],
    /// The colour tags (tags.rs: tags.txt, next to settings.json).
    pub tags: crate::tags::Tags,
}

impl AppState {
    /// Creates the state with these tabs (settings::initial_tabs) and starts reading the active
    /// one straight away (before the window even exists, so the first frame usually already has the
    /// files). The other tabs are read the first time they are shown, so ten restored tabs cost no
    /// more at start than one - and a tab on a sleeping network drive doesn't hold anything up.
    pub fn new(mut loaded: Settings, tabs: &[SavedTab], active: usize, dark: bool) -> AppState {
        let (tx, rx) = channel();
        loaded.tabs.clear(); // the live tabs are the truth from now on (see `snapshot`)
        // The skin, in its light or dark version as asked (one of the person's own is read now).
        let mut skins = skin::Library::new();
        skins.read_now(&loaded.skin);
        loaded.skin = skins.twin(&loaded.skin, dark);
        let mut theme = skins.theme(&loaded.skin, dark);
        theme.logo_style = theme.logo_own.unwrap_or(loaded.logo);
        let hwnd = Arc::new(AtomicIsize::new(0));
        let mut app = AppState {
            tabs: Vec::new(),
            active: 0,
            dark: theme.dark,
            theme,
            skins,
            theme_generation: 1,
            sort_caret: None,
            wallpaper_room: (900.0, 560.0),
            rules_moved: Vec::new(),
            rules_editor_open: false,
            day_seen: local_day(&sortrecipe::Clock::now()),
            sort_history: None,
            folder_views: Arc::new(Mutex::new(std::mem::take(&mut loaded.folder_views))),
            folder_sizes: Arc::new(Mutex::new(std::mem::take(&mut loaded.folder_icon_sizes))),
            folder_groups: Arc::new(Mutex::new(std::mem::take(&mut loaded.folder_groups))),
            history: Default::default(),
            form: None,
            sizer: Default::default(),
            sizing: Default::default(),
            settings: loaded,
            settings_tab: false,
            settings_shown: false,
            closed: Vec::new(),
            drives: Vec::new(),
            extras: Vec::new(),
            extras_asked: false,
            icons: Icons::new(),
            branch_watch: Vec::new(),
            startup_ms: None,
            note: None,
            note_undo: None,
            workspace_undo: None,
            update_needed: None,
            watcher: Watcher::new(hwnd.clone()),
            split: None,
            split_last: 0,
            split_watch: Watcher::new(hwnd.clone()),
            git: Default::default(),
            hidden: false,
            searches_stopped: Vec::new(),
            question: None,
            next_question: 0,
            cut: None,
            clip_turn: 0,
            taking_out: false,
            archive_cut: None,
            drag_from_archive: None,
            subfolders: false,
            hwnd,
            tx,
            rx,
            next_generation: 1,
            next_tab_id: 1,
            drives_asked: 0,
            drives_shown: 0,
            ejecting: Vec::new(),
            disks: disk::Disks::default(),
            bin_watch: None,
            tags: crate::tags::Tags::open(),
        };
        app.refresh_drives();
        app.refresh_extras();
        for saved in tabs {
            let mut tab = app.make_tab(saved.path.clone());
            tab.sort = settings::sort_key(saved.sort_column);
            tab.descending = saved.sort_descending;
            if let Some(v) = saved.view {
                tab.set_own_view(v);
            }
            tab.pinned = saved.pinned;
            if saved.pinned {
                tab.back = saved.back.clone();
                tab.forward = saved.forward.clone();
            }
            app.tabs.push(tab);
        }
        // Pinned tabs first (a hand-edited file could have them anywhere); the active one stays so.
        let active_id = app.tabs.get(active).map(|t| t.id);
        app.tabs.sort_by_key(|t| !t.pinned);
        let active = active_id.and_then(|id| app.tabs.iter().position(|t| t.id == id)).unwrap_or(active);
        if app.tabs.is_empty() {
            let tab = app.make_tab(app.settings.home_place());
            app.tabs.push(tab);
        }
        app.active = active.min(app.tabs.len() - 1);
        app.start_load(app.active);
        app
    }

    /// For tests: the state with one tab at C:\ and these settings, reading nothing in the background.
    #[cfg(test)]
    pub(crate) fn for_tests(settings: Settings) -> AppState {
        let (tx, rx) = channel();
        let hwnd = Arc::new(AtomicIsize::new(0));
        AppState {
            tabs: vec![Tab::new(1, "C:\\".into())],
            active: 0,
            dark: true,
            theme: Theme::dark(),
            skins: skin::Library::new(),
            theme_generation: 1,
            sort_caret: None,
            wallpaper_room: (900.0, 560.0),
            rules_moved: Vec::new(),
            rules_editor_open: false,
            day_seen: local_day(&sortrecipe::Clock::now()),
            sort_history: None,
            folder_views: FolderViews::default(),
            folder_sizes: FolderSizes::default(),
            folder_groups: FolderGroups::default(),
            history: Default::default(),
            form: None,
            sizer: Default::default(),
            sizing: Default::default(),
            settings,
            settings_tab: false,
            settings_shown: false,
            closed: Vec::new(),
            drives: Vec::new(),
            extras: Vec::new(),
            extras_asked: false,
            icons: Icons::new(),
            branch_watch: Vec::new(),
            startup_ms: None,
            note: None,
            note_undo: None,
            workspace_undo: None,
            update_needed: None,
            watcher: Watcher::new(hwnd.clone()),
            split: None,
            split_last: 0,
            split_watch: Watcher::new(hwnd.clone()),
            git: Default::default(),
            question: None,
            next_question: 0,
            cut: None,
            clip_turn: 0,
            taking_out: false,
            archive_cut: None,
            drag_from_archive: None,
            hwnd,
            tx,
            rx,
            next_generation: 1,
            next_tab_id: 2,
            drives_asked: 0,
            drives_shown: 0,
            ejecting: Vec::new(),
            disks: disk::Disks::default(),
            bin_watch: None,
            subfolders: false,
            hidden: false,
            searches_stopped: Vec::new(),
            tags: Default::default(),
        }
    }

    /// A new tab at `path` (not read yet), with the hidden-files choice.
    fn make_tab(&mut self, path: String) -> Tab {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let mut tab = Tab::new(id, path);
        tab.show_hidden = self.settings.show_hidden;
        tab.show_system = self.settings.show_system;
        tab.folders_first = self.settings.folders_first;
        tab.custom = self.custom_order();
        tab.views = Some(self.view_rules());
        tab.folder_views = self.folder_views.clone();
        tab.folder_sizes = self.folder_sizes.clone();
        tab.folder_groups = self.folder_groups.clone();
        tab.set_own_view(self.settings.view);
        tab
    }

    /// Reads a tab's folder if it never was (a tab restored at start, shown for the first time).
    fn ensure_loaded(&mut self, i: usize) {
        if let Some(t) = self.tabs.get(i) {
            if t.loading.is_none() && t.load_ms.is_none() && t.folder.entries.is_empty() && t.folder.error.is_none() {
                // (Looking through a workspace's tabs keeps its Undo.)
                let note = self.note.take().filter(|_| self.workspace_undo.is_some());
                self.start_load(i);
                self.note = note;
            }
        }
    }

    /// Everything to save: the settings, plus the tabs as they are now (the window adds its
    /// position and the column widths).
    pub fn snapshot(&self) -> Settings {
        let mut s = self.settings.clone();
        s.tabs = self
            .tabs
            .iter()
            .map(|t| {
                // A pinned tab keeps its Back and Forward places (the nearest ones, when there are many).
                let last = |v: &[String]| if t.pinned { v[v.len().saturating_sub(settings::HISTORY_SAVED)..].to_vec() } else { Vec::new() };
                SavedTab { path: t.path.clone(), sort_column: settings::sort_number(t.sort), sort_descending: t.descending, view: Some(t.own_view), pinned: t.pinned, back: last(&t.back), forward: last(&t.forward), group: Default::default() }
            })
            .collect();
        s.active_tab = self.active;
        s.split_folder = self.split_index().map(|i| self.tabs[i].path.clone());
        s.folder_views = self.folder_views.lock().map(|m| m.clone()).unwrap_or_default();
        s.folder_icon_sizes = self.folder_sizes.lock().map(|m| m.clone()).unwrap_or_default();
        s.folder_groups = self.folder_groups.lock().map(|m| m.clone()).unwrap_or_default();
        s.sort_column = settings::sort_number(self.tab().sort);
        s.sort_descending = self.tab().descending;
        s
    }

    /// Turns hidden files on or off, in every tab.
    pub fn set_show_hidden(&mut self, on: bool) {
        self.settings.show_hidden = on;
        for t in &mut self.tabs {
            t.show_hidden = on;
            t.sort_again();
        }
        // A search looks again, with or without what's in hidden folders.
        for i in 0..self.tabs.len() {
            if self.tabs[i].is_searching() {
                self.start_search(i, false);
            }
        }
        self.tab_mut().reveal_focus = true;
        self.say(if on { "Showing hidden files" } else { "Hiding hidden files" });
    }

    /// Shows protected operating-system files too, while hidden files are shown ("ShowSystem";
    /// Explorer's "Hide protected operating system files", the other way round).
    pub fn set_show_system(&mut self, on: bool) {
        self.settings.show_system = on;
        for t in &mut self.tabs {
            t.show_system = on;
            t.sort_again();
        }
        for i in 0..self.tabs.len() {
            if self.tabs[i].is_searching() {
                self.start_search(i, false);
            }
        }
        let keys = self.keys(Action::HiddenFiles);
        self.say(match (on, self.settings.show_hidden) {
            (true, true) => "Showing protected system files.".to_string(),
            (true, false) => keymap::say_with(&keys, "Protected system files show when hidden files do ({keys}).", "Protected system files show when hidden files do."),
            (false, _) => "Hiding protected system files.".to_string(),
        });
    }

    /// The file list's row height for the "Size" setting, in DIPs.
    pub fn row_height(&self) -> f32 {
        row_height(self.settings.size, self.theme.row_h)
    }

    /// Changes the row and text size ("Size"). Every tab keeps the same rows on screen.
    pub fn set_list_size(&mut self, s: ListSize) {
        let (old, new) = (self.row_height(), row_height(s, self.theme.row_h));
        self.settings.size = s;
        // (Rows only: the icon views' tiles don't change with the row size.)
        for t in self.tabs.iter_mut().filter(|t| matches!(t.view_mode, ViewMode::Details | ViewMode::Tree)) {
            t.scroll = t.scroll / old * new;
        }
        self.tab_mut().reveal_focus = true;
    }

    /// Folders above files, or sorted together with them ("FoldersFirst").
    /// "Folder sizes" (the column titles' menu): folders show their total size, or none.
    pub fn set_folder_sizes(&mut self, on: bool) {
        self.settings.folder_sizes = on;
        for t in &mut self.tabs {
            t.sizes_asked = false;
            if !on {
                for e in t.folder.entries.iter_mut().filter(|e| e.kind == folder::EntryKind::Folder) {
                    e.size = 0;
                }
                t.rebuild_view();
            }
        }
        self.size_folders();
    }

    pub fn set_folders_first(&mut self, on: bool) {
        self.settings.folders_first = on;
        for t in &mut self.tabs {
            t.folders_first = on;
            t.sort_again();
        }
        self.tab_mut().reveal_focus = true;
    }

    /// The custom sort order to sort with, while it's on ("CustomSort"; "SortRecipe", or the
    /// starter rules when there are none yet).
    pub fn custom_order(&self) -> Option<Arc<Recipe>> {
        self.settings.custom_sort.then(|| sortrecipe::cached(self.settings.sort_recipe.as_deref().unwrap_or(sortrecipe::STARTER)))
    }

    /// The rules as read for their views (-large_icons…): the custom sort order's text, used
    /// whether sorting by it is on or off. With custom views off: no rules, so no folder has a
    /// view of its own.
    pub fn view_rules(&self) -> Arc<Recipe> {
        let text = if self.settings.custom_views { self.settings.sort_recipe.as_deref().unwrap_or(sortrecipe::STARTER) } else { "" };
        sortrecipe::cached(text)
    }

    /// VIEW > Custom views (and Settings): folders show the view the rules give them, or not.
    pub fn set_custom_views(&mut self, on: bool) {
        self.settings.custom_views = on;
        let sort = self.settings.custom_sort;
        self.set_custom_sort(sort, None);
        self.say(if on { "View rules on." } else { "View rules off." });
    }

    /// Turns the custom sort order on or off, with new rules when `recipe` is given (the sort
    /// editor, the SORT menu, Settings), and sorts every tab again at once. New rules also show
    /// each tab's folder in the view they give it (or the tab's own, when they no longer give one).
    pub fn set_custom_sort(&mut self, on: bool, recipe: Option<String>) {
        if let Some(text) = recipe {
            self.settings.sort_recipe = Some(text);
        }
        self.settings.custom_sort = on;
        let custom = self.custom_order();
        let views = self.view_rules();
        let mut views_changed = false;
        for t in &mut self.tabs {
            t.custom = custom.clone();
            // (A column picked for now gives way: the rules just changed, or were turned on.)
            t.column_now = false;
            // (Only when the rules changed: turning sorting on or off keeps a view picked by hand.)
            // (Compared by their text: other rules read meanwhile, in the editor say, make the
            // same rules a new copy.)
            if !t.views.as_ref().is_some_and(|v| Arc::ptr_eq(v, &views) || v.source == views.source) {
                t.views = Some(views.clone());
                views_changed |= tree::follow_view_rules(t);
            }
            t.rebuild_view();
        }
        if views_changed {
            self.sync_branch_watch();
        }
        self.tab_mut().reveal_focus = true;
    }

    /// A column picked while the custom sort order decides this folder: the column sorts this
    /// folder for now, until the tab goes to another one, and the status bar says so. The custom
    /// order stays on for every other folder and tab. (In a folder it has no rules for, the column
    /// just sorts that folder anyway.) Home and Duplicates, in an order of their own, are sorted by
    /// the column from then on too.
    fn column_for_now(&mut self, key: SortKey) {
        let dupes = self.tab().search.as_ref().is_some_and(|s| s.is_dupes());
        if recent::is_recent(&self.tab().folder.path) || dupes {
            self.tab_mut().column_now = true;
        } else if self.tab().custom_here().is_some() {
            self.tab_mut().column_now = true;
            // (A click on these words in the status bar goes back to the custom order.)
            let bin = recycle::is_bin(&self.tab().folder.path);
            self.say(format!("Sorted by {}.", column_title(key, bin)));
        }
    }

    /// Whether a column sorts the folder on screen for now, where the custom sort order would.
    pub fn custom_order_waits(&self) -> bool {
        let t = self.tab();
        let dupes = t.search.as_ref().is_some_and(|s| s.is_dupes());
        t.column_now && !dupes && !t.folder.path.is_empty() && !recent::is_recent(&t.folder.path) && !extraplaces::is_machines(&t.folder.path) && t.custom.as_ref().is_some_and(|r| r.applies(&t.folder.path))
    }

    /// A click on "Sorted by Name." (or "Column for now") in the status bar: the custom sort order
    /// sorts this folder again, in place of the column picked for now.
    pub fn back_to_custom_order(&mut self) {
        if !self.custom_order_waits() {
            return;
        }
        let t = self.tab_mut();
        t.column_now = false;
        t.sort_again();
        t.reveal_focus = true;
        self.note = None;
    }

    /// Shows or hides one of the columns next to Name ("modified", "created", "type", "size",
    /// "dimensions", "length"). Tabs sorted by a column that goes away are sorted by name again.
    pub fn set_column(&mut self, name: &str, on: bool) {
        self.settings.set_column(name, on);
        let hidden = |key: SortKey| match key {
            SortKey::Date => !self.settings.shows_column("modified"),
            SortKey::Created => !self.settings.shows_column("created"),
            SortKey::Type => !self.settings.shows_column("type"),
            SortKey::Size => !self.settings.shows_column("size"),
            SortKey::Dimensions => !self.settings.shows_column("dimensions"),
            SortKey::Length => !self.settings.shows_column("length"),
            SortKey::Name | SortKey::Folder => false,
        };
        let resort: Vec<usize> = (0..self.tabs.len()).filter(|&i| hidden(self.tabs[i].sort)).collect();
        for i in resort {
            self.tabs[i].set_sort(SortKey::Name, false);
        }
    }

    /// Turns the error log on or off (Settings > Error log).
    pub fn set_error_log(&mut self, on: bool) {
        self.settings.error_log = on;
        log::set_error_log(on);
    }

    /// Glint's files moved (Settings > About > Portable, in this window or another): the colour
    /// tags and the skins are read from their new place (`tags_refresh` reads the tags again).
    pub fn files_moved(&mut self) {
        self.tags.kept_in(crate::settings::config_now().join(crate::tags::FILE_NAME));
        self.skins.folder_moved();
    }

    /// Whether Ctrl+Shift+T has a tab to bring back.
    pub fn can_reopen_tab(&self) -> bool {
        !self.closed.is_empty()
    }

    /// Tells background threads which window to wake. Picks up anything that finished already.
    pub fn attach_window(&mut self, hwnd: HWND) -> bool {
        self.hwnd.store(hwnd.0 as isize, Ordering::SeqCst);
        self.icons.set_window(hwnd);
        // The watch started before the window existed: now it can ask to hear about drive ejects.
        self.watcher.window_ready();
        // The copy queue's list repaints as its copies go (copyqueue.rs).
        let h = self.hwnd.clone();
        crate::fileops::copyqueue::set_wake(move || wake(&h));
        // The skins folder: watched from now on, and listed in the background (app/skins.rs).
        self.skins.window_ready(hwnd);
        self.receive()
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    pub fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }

    /// How the shortcut for `a` shows now in this window ("" when it has none), for the messages
    /// that name it.
    pub fn keys(&self, a: Action) -> String {
        keymap::KeyMap::of_settings(&self.settings).text(a)
    }

    /// Shows a short note in the status bar for a few seconds.
    pub fn say(&mut self, text: impl Into<String>) {
        self.note = Some((text.into(), Instant::now()));
        self.note_undo = None;
        self.workspace_undo = None;
    }

    /// A note with an Undo button after it in the status bar (what was just done can be undone).
    pub fn say_undoable(&mut self, text: impl Into<String>) {
        self.say(text);
        self.note_undo = Some(self.history.changes());
    }

    /// How long the current note shows.
    fn note_seconds(&self) -> f64 {
        if self.note_undo.is_some() {
            UNDO_NOTE_SECONDS
        } else {
            NOTE_SECONDS
        }
    }

    /// The status-bar note, while it is still fresh.
    pub fn note(&self) -> Option<&str> {
        let seconds = self.note_seconds();
        self.note.as_ref().filter(|(_, at)| at.elapsed().as_secs_f64() < seconds).map(|(text, _)| text.as_str())
    }

    /// Whether the note on show offers Undo (and what it said is still what Ctrl+Z would undo).
    pub fn note_offers_undo(&self) -> bool {
        self.note_undo == Some(self.history.changes()) && self.note().is_some() && (self.workspace_undo.is_some() || self.history.can_undo())
    }

    /// How long the current note still shows (the window sets a timer to take it away).
    pub fn note_time_left(&self) -> Option<std::time::Duration> {
        let (_, at) = self.note.as_ref()?;
        std::time::Duration::from_secs_f64(self.note_seconds()).checked_sub(at.elapsed()).filter(|d| !d.is_zero())
    }

    /// Settings' own tab is the one on screen.
    pub fn on_settings(&self) -> bool {
        self.settings_tab && self.settings_shown
    }

    /// The tab after the one on screen, or before it, round the ends: its place in the tab row,
    /// where Settings' tab comes last (`tabs.len()`).
    pub fn tab_beside(&self, forward: bool) -> usize {
        let count = self.tabs.len() + usize::from(self.settings_tab);
        let now = if self.on_settings() { self.tabs.len() } else { self.active };
        (now + if forward { 1 } else { count - 1 }) % count
    }

    /// Runs a folder/tab/item command. Returns false for commands that belong to the window
    /// (minimise, theme, path editing...), which window.rs handles itself.
    pub fn run(&mut self, cmd: Command) -> bool {
        // The Recycle Bin's items aren't ordinary files: while it's on screen (or on its way, or
        // just left), file commands do the bin's own thing (app/bin.rs).
        if self.bin_command(&cmd) {
            self.fix_split();
            self.sync_watch();
            self.sync_split_watch();
            return true;
        }
        match cmd {
            Command::Navigate(p) => self.navigate(&p),
            Command::DiskSpace(drive) => self.open_disk_space(drive),
            Command::Eject(root) => self.eject(root),
            Command::DiskLookAgain(drive) => self.look_at_disk(&drive, true),
            Command::DisksLookAgain => self.look_at_all_disks(true),
            Command::ShowItem(path) => self.show_item(&path),
            Command::DeleteItems(paths) => self.delete_items(paths),
            Command::Back => self.back(),
            Command::Forward => self.forward(),
            Command::BackBy(steps) => self.back_by(steps),
            Command::ForwardBy(steps) => self.forward_by(steps),
            Command::Up => self.up(),
            Command::Refresh => self.refresh(),
            Command::NewTab => {
                let p = match self.settings.new_tab {
                    NewTab::Same => self.tab().path.clone(),
                    NewTab::Home => self.settings.home_place(),
                    NewTab::ThisPc => String::new(),
                };
                self.open_tab(p);
            }
            Command::NewTabAt(p) => self.open_tab(folder::normalize(&p)),
            Command::CloseTab(i) => {
                if self.tabs.get(i).is_some_and(|t| t.pinned) {
                    self.say("This tab is pinned. Right-click it to close it, or unpin it first.");
                } else {
                    self.close_tab(i);
                }
            }
            Command::ForceCloseTab(i) => self.close_tab(i),
            Command::TogglePinTab(i) => self.toggle_pin_tab(i),
            Command::DuplicateTab(i) => self.duplicate_tab(i),
            Command::CloseOtherTabs(i) => {
                if i < self.tabs.len() {
                    // From the right, so each closed tab remembers the place it can go back to.
                    // Pinned tabs stay.
                    let keep = self.tabs[i].id;
                    for j in (0..self.tabs.len()).rev() {
                        if self.tabs[j].id != keep && !self.tabs[j].pinned {
                            self.close_tab(j);
                        }
                    }
                }
            }
            Command::ReopenClosedTab => self.reopen_closed_tab(),
            Command::ToggleHidden => self.set_show_hidden(!self.settings.show_hidden),
            Command::SwitchTab(i) => {
                if i < self.tabs.len() {
                    self.active = i;
                }
            }
            Command::NextTab => self.active = (self.active + 1) % self.tabs.len(),
            Command::PrevTab => self.active = (self.active + self.tabs.len() - 1) % self.tabs.len(),
            Command::OpenSelected => self.open_selected(),
            Command::OpenEntry(i) => self.open_entry(i),
            Command::CopyPath => self.copy_paths(),
            Command::ShowInExplorer => self.show_in_explorer(),
            Command::OpenInNewTabs => self.open_in_new_tabs(),
            Command::NewTabBehind(p) => self.open_tab_behind(folder::normalize(&p)),
            Command::OpenWith => self.open_with(),
            Command::Properties => self.properties(),
            Command::Share => self.share(),
            Command::OpenTerminal(dir) => self.open_terminal(dir),
            Command::SortBy(key) => {
                // While the custom sort order decides, no column is the sorted one (its title has no
                // arrow), so a click on one is a first click, not a second that turns it around.
                let custom = self.tab().custom_here().is_some();
                self.column_for_now(key);
                let t = self.tab_mut();
                // Newest, biggest and longest first feel natural.
                let desc = if t.sort == key && !custom { !t.descending } else { matches!(key, SortKey::Date | SortKey::Created | SortKey::Size | SortKey::Dimensions | SortKey::Length) };
                t.set_sort(key, desc);
            }
            Command::SetSort(key, desc) => {
                self.column_for_now(key);
                self.tab_mut().set_sort(key, desc);
            }
            Command::SetGroup(by) => self.tab_mut().set_group(by),
            Command::SetCustomSort(on) => self.set_custom_sort(on, None),
            Command::SetCustomViews(on) => self.set_custom_views(on),
            Command::CopyFiles => self.copy_files(false),
            Command::CutFiles => self.copy_files(true),
            Command::Paste => self.paste(None),
            Command::PasteInto(folder) => self.paste(Some(folder)),
            Command::Delete { permanent } => self.delete(permanent),
            Command::SaveWorkspace => self.ask_workspace_name(),
            Command::SaveWorkspaceChanges => self.save_workspace_changes(),
            Command::OpenWorkspace(i) => self.open_workspace(i),
            Command::LeaveWorkspace => self.leave_workspace(),
            Command::AddWorkspace(i) => self.add_workspace(i),
            Command::RenameWorkspace(i) => self.ask_workspace_rename(i),
            Command::RemoveWorkspace(i) => self.remove_workspace(i),
            Command::RenameMany => self.ask_rename_many(),
            Command::FindDuplicates => self.find_duplicates(),
            Command::SelectExtraCopies => self.select_extra_copies(),
            Command::EndDuplicates => {
                let i = self.active;
                if self.tabs[i].search.as_ref().is_some_and(|s| s.is_dupes()) {
                    self.end_search(i, true);
                }
            }
            // (While a workspace's note offers Undo, that's the last thing done.)
            Command::Undo if self.workspace_undo.is_some() && self.note_offers_undo() => self.undo_workspace(),
            Command::Undo => self.undo(false),
            Command::Redo => self.undo(true),
            Command::NewFolder => self.new_item(true),
            Command::NewTextFile => self.new_item(false),
            Command::Rename { dir, from, to } => self.rename(dir, from, to),
            Command::SetFilter(text) => self.set_filter(text),
            Command::ToggleSubfolders => self.toggle_subfolders(),
            Command::OpenFileLocation => self.open_file_location(),
            Command::TogglePin(path) => self.toggle_pin(&path),
            Command::ToggleFavorites => self.toggle_favorites(),
            Command::SetView(mode) => self.set_view(mode),
            Command::SetIconSize(px) => self.set_icon_size(px as f32),
            Command::ToggleSplit => self.toggle_split(),
            Command::OtherPane => self.focus_other_pane(),
            Command::OpenInOtherSide => self.open_in_other_side(),
            Command::MoveTab(from, to) => self.move_tab(from, to),
            Command::SendToOtherSide { moving } => self.send_to_other_side(moving),
            Command::Extract { own_folder } => self.extract_archive(own_folder),
            Command::ExtractInside { all } => self.extract_inside(all),
            Command::Compress(format) => self.compress(format),
            Command::CompressAsk => self.ask_pack(),
            Command::Convert(to) => {
                let paths = self.chosen();
                self.convert(paths, to)
            }
            Command::ConvertFiles(paths, to) => self.convert(paths, to),
            Command::TagSelected(tag) => self.tag_selected(Some(tag)),
            Command::UntagSelected => self.tag_selected(None),
            _ => return false,
        }
        self.fix_split();
        // A tab restored at start is read the first time it's shown (this also starts its watch).
        self.ensure_loaded(self.active);
        // The watch follows the active tab (another tab, another folder, a tab closed).
        self.sync_watch();
        self.sync_split_watch();
        self.size_folders();
        true
    }

    /// Folder sizes (foldersize.rs): the folders of the open tab - and of split view's other half -
    /// get their sizes: the ones already known at once, the others in the background. Only on the
    /// PC's own drives (a USB stick or a network drive would be read through and through), only for
    /// folders, not search results.
    fn size_folders(&mut self) {
        self.size_tab(0, Some(self.active));
        self.size_tab(1, self.split_index());
    }

    /// `size_folders` for tab `i`, with sizer `slot` (0: the active tab's, 1: the other half's).
    fn size_tab(&mut self, slot: usize, i: Option<usize>) {
        let Some(t) = i.and_then(|i| self.tabs.get(i)) else {
            if self.sizing[slot].take().is_some() {
                self.sizer[slot].cancel();
            }
            return;
        };
        let id = t.id;
        if t.sizes_asked && self.sizing[slot].as_ref().is_some_and(|(s, _)| *s == id) {
            return;
        }
        let wanted = self.settings.folder_sizes
            && t.loading.is_none()
            && t.search.is_none()
            && !t.folder.path.is_empty()
            && t.folder.path == t.path
            && !folder::is_place(&t.folder.path)
            && crate::archive::split(&t.folder.path).is_none()
            && fileops::has_recycle_bin(&t.folder.path);
        if !wanted {
            if self.sizing[slot].take().is_some() {
                self.sizer[slot].cancel();
            }
            return;
        }
        let t = &mut self.tabs[i.unwrap_or_default()];
        t.sizes_asked = true;
        t.folder.order = None; // sizes change below
        let mut index = HashMap::new();
        let mut dirs = Vec::new();
        let mut known = false;
        let base = t.folder.path.clone();
        for (i, e) in t.folder.entries.iter_mut().enumerate() {
            if e.kind != folder::EntryKind::Folder || e.target().is_some() {
                continue;
            }
            let path = e.path_in(&base);
            if let Some(bytes) = self.sizer[slot].known(&path) {
                known |= e.size != bytes;
                e.size = bytes;
                continue;
            }
            index.insert(path.to_lowercase(), i);
            dirs.push(path);
        }
        if known && t.sort == SortKey::Size {
            t.sort_again();
        }
        self.sizing[slot] = Some((id, index));
        if dirs.is_empty() {
            self.sizer[slot].cancel();
            return;
        }
        let (tx, hwnd) = (self.tx.clone(), self.hwnd.clone());
        self.sizer[slot].ask(id, dirs, move |tab_id, dir, bytes| {
            if tx.send(Loaded::FolderSize { tab_id, dir, bytes }).is_err() {
                return false;
            }
            wake(&hwnd);
            true
        });
    }

    /// A folder's size came in: it shows in the Size column (and the list sorts again by it).
    fn folder_sized(&mut self, tab_id: u64, dir: &str, bytes: u64) -> bool {
        let Some((_, index)) = self.sizing.iter().flatten().find(|(s, _)| *s == tab_id) else { return false };
        let Some(&i) = index.get(&dir.to_lowercase()) else { return false };
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab_id) else { return false };
        let base = t.folder.path.clone();
        let Some(e) = t.folder.entries.get_mut(i).filter(|e| e.kind == folder::EntryKind::Folder && e.path_in(&base).eq_ignore_ascii_case(dir)) else { return false };
        e.size = bytes;
        t.folder.order = None;
        // (Sorted by size: the list sorts again once, after this batch of news - `receive`.)
        t.resize_sort = t.sort == SortKey::Size;
        true
    }

    // ------------------------------------------------------------ navigation

    /// Go to `input` (anything a person might type) in the current tab. A name or relative path
    /// ("src", "..\Music") is taken from the folder the tab is in, like Explorer's address bar;
    /// "~", "%USERPROFILE%" and "This PC" work too (folder.rs `normalize`), and so do Windows'
    /// "shell:" places ("shell:startup", "shell:Downloads\Setup"). A shell: place that isn't a
    /// folder on disk (Control Panel...) opens in File Explorer. A file opens in
    /// its app, and the tab stays where it is.
    pub fn navigate(&mut self, input: &str) {
        let typed = input.trim().trim_matches('"').trim();
        if typed.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("shell:")) {
            match shell::shell_folder(typed) {
                Some(path) => self.go(&path),
                None => {
                    shell::show_in_explorer(typed, false);
                    self.say("Glint can't show that place, so it opened in File Explorer.");
                }
            }
            return;
        }
        self.go(input);
    }

    fn go(&mut self, input: &str) {
        // (Typed in other capitals: the folder's real names show. Not waited for long: a disk
        // that has spun down, or a link to a server that's away, would freeze the window.)
        self.go_to(folder::real_case_within(&folder::resolve(input, &self.tab().path), folder::REAL_CASE_WAIT));
    }

    /// Goes to `path`, an item in the listing of `place`. The disk named it, so its capitals are
    /// right and the disk isn't asked again before anything happens. (Home, a tag's page: kept from
    /// before, maybe in other capitals, so those are looked up as typed ones are.)
    fn go_to_listed(&mut self, path: &str, place: &str) {
        if folder::is_place(place) {
            return self.navigate(path);
        }
        self.go_to(folder::resolve(path, &self.tab().path));
    }

    fn go_to(&mut self, path: String) {
        let t = self.tab_mut();
        if path == t.path {
            self.refresh();
            return;
        }
        let old = std::mem::replace(&mut t.path, path);
        t.back.push(old);
        let forward = std::mem::take(&mut t.forward);
        t.select_after_load = None;
        self.start_load(self.active);
        self.tab_mut().opens_file = Some(forward);
    }

    pub fn back(&mut self) {
        self.back_by(1);
    }

    pub fn forward(&mut self) {
        self.forward_by(1);
    }

    /// Back `steps` places at once: the places passed go on Forward's list, as if Back had been
    /// pressed that many times (but the folder is read only once).
    pub fn back_by(&mut self, steps: usize) {
        let t = self.tab_mut();
        if steps == 0 || steps > t.back.len() {
            return;
        }
        let old = t.path.clone();
        for _ in 0..steps {
            let prev = t.back.pop().unwrap_or_default();
            let passed = std::mem::replace(&mut t.path, prev);
            t.forward.push(passed);
        }
        t.select_after_load = child_name(&t.path, &old);
        self.start_load(self.active);
    }

    /// Forward `steps` places at once (see `back_by`).
    pub fn forward_by(&mut self, steps: usize) {
        let t = self.tab_mut();
        if steps == 0 || steps > t.forward.len() {
            return;
        }
        let old = t.path.clone();
        for _ in 0..steps {
            let next = t.forward.pop().unwrap_or_default();
            let passed = std::mem::replace(&mut t.path, next);
            t.back.push(passed);
        }
        t.select_after_load = child_name(&t.path, &old);
        self.start_load(self.active);
    }

    pub fn up(&mut self) {
        let t = self.tab_mut();
        let Some(parent) = extraplaces::above(&t.path) else { return };
        let old = std::mem::replace(&mut t.path, parent);
        t.select_after_load = child_name(&t.path, &old);
        t.back.push(old);
        t.forward.clear();
        self.start_load(self.active);
    }

    /// F5: the folder is read again - or, while search results are shown, the search runs again.
    pub fn refresh(&mut self) {
        // F5: folder sizes are worked out again too.
        let path = self.tab().path.clone();
        if !path.is_empty() {
            self.sizer.iter().for_each(|s| s.forget(&path));
        }
        self.start_load(self.active);
        self.refresh_drives();
        self.refresh_extras();
    }

    fn open_tab(&mut self, path: String) {
        let at = if self.tabs.is_empty() { 0 } else { self.active + 1 };
        let mut tab = self.make_tab(path);
        if let Some(cur) = self.tabs.get(self.active) {
            (tab.sort, tab.descending) = (cur.sort, cur.descending);
            tab.set_own_view(cur.own_view);
        }
        let at = self.insert_tab(at, tab);
        self.active = at;
        self.start_load(at);
    }

    /// Puts a tab in the row at `at` - or, for a tab that isn't pinned, after the pinned ones at
    /// least. Returns where it went.
    /// A tab dragged along the tab row. Pinned tabs stay at the left, before the others; the
    /// tab Glint is in stays the one it's in.
    fn move_tab(&mut self, from: usize, to: usize) {
        if from >= self.tabs.len() {
            return;
        }
        let pinned = self.tabs.iter().filter(|t| t.pinned).count();
        let to = if self.tabs[from].pinned { to.min(pinned.saturating_sub(1)) } else { to.max(pinned) }.min(self.tabs.len() - 1);
        if to == from {
            return;
        }
        let active = self.tab().id;
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.active = self.tabs.iter().position(|t| t.id == active).unwrap_or(0);
    }

    fn insert_tab(&mut self, at: usize, tab: Tab) -> usize {
        let pinned = self.tabs.iter().take_while(|t| t.pinned).count();
        let at = if tab.pinned { at.min(pinned) } else { at.max(pinned) }.min(self.tabs.len());
        self.tabs.insert(at, tab);
        at
    }

    /// Pins tab `i` (it moves to the end of the pinned tabs at the left), or unpins it (it moves
    /// to just after them).
    fn toggle_pin_tab(&mut self, i: usize) {
        if i >= self.tabs.len() {
            return;
        }
        if self.workspace_undo.is_some() {
            self.note = None; // (its Undo counts on the same pinned tabs)
        }
        let active_id = self.tab().id;
        let mut tab = self.tabs.remove(i);
        tab.pinned = !tab.pinned;
        let pinned = self.tabs.iter().take_while(|t| t.pinned).count();
        self.tabs.insert(pinned, tab);
        self.active = self.tabs.iter().position(|t| t.id == active_id).unwrap_or(0);
    }

    /// A copy of tab `i` (folder, history, sort) right after it, made active.
    fn duplicate_tab(&mut self, i: usize) {
        let Some(src) = self.tabs.get(i) else { return };
        let (path, back, forward, sort, descending, view) = (src.path.clone(), src.back.clone(), src.forward.clone(), src.sort, src.descending, src.own_view);
        let mut tab = self.make_tab(path);
        (tab.back, tab.forward, tab.sort, tab.descending) = (back, forward, sort, descending);
        tab.set_own_view(view);
        let at = self.insert_tab(i + 1, tab);
        self.active = at;
        self.start_load(at);
    }

    fn close_tab(&mut self, i: usize) {
        if self.tabs.len() <= 1 || i >= self.tabs.len() {
            return;
        }
        let t = self.tabs.remove(i);
        self.closed.push(ClosedTab::of(i, &t));
        let_go(t.folder);
        if self.closed.len() > CLOSED_TABS_KEPT {
            self.closed.remove(0);
        }
        if self.active > i || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
    }

    /// Ctrl+Shift+T: the tab closed last comes back where it was, with its history.
    fn reopen_closed_tab(&mut self) {
        let Some(c) = self.closed.pop() else {
            self.say("No closed tabs to bring back.");
            return;
        };
        let at = self.put_back(c);
        self.active = at;
        self.start_load(at);
    }

    /// A closed tab where it was, not read yet; returns its place.
    fn put_back(&mut self, c: ClosedTab) -> usize {
        let at = c.index.min(self.tabs.len());
        let mut tab = self.make_tab(c.path);
        (tab.back, tab.forward, tab.sort, tab.descending) = (c.back, c.forward, c.sort, c.descending);
        tab.set_own_view(c.view);
        tab.pinned = c.pinned;
        self.insert_tab(at, tab)
    }

    /// Starts reading the tab's folder on a background thread. While the tab shows search results
    /// of that folder (F5, a file job changed something in it), the search runs again instead;
    /// going to another folder ends the search.
    fn start_load(&mut self, tab_index: usize) {
        self.tabs[tab_index].opens_file = None;
        if let Some(root) = self.tabs[tab_index].search.as_ref().map(|s| s.root.clone()) {
            if self.tabs[tab_index].path == root {
                self.note = None;
                self.start_search(tab_index, false);
                return;
            }
            self.end_search(tab_index, false);
        }
        let generation = self.next_generation;
        self.next_generation += 1;
        self.note = None;
        // Watch the active tab's folder from before it is read, so nothing that changes in between
        // is missed (watch.rs; the read waits a moment for the watch to be under way).
        let armed = self.watch_tab(tab_index);
        let t = &mut self.tabs[tab_index];
        if t.path != t.folder.path {
            t.filter.clear();
            t.renamed.clear();
        }
        t.stale = false; // this read brings everything (a change seen while it runs sets it again)
        t.git_asked = None; // and Git is asked again after it (F5)
        // A quiet re-read still under way began before this read: if it came in after it, it would
        // put an older listing back (a file deleted meanwhile showing again). It's dropped.
        t.reloading = None;
        t.loading = Some(Pending { generation, started: Instant::now() });
        let by = t.sort_ahead();
        let (tab_id, path, tx, hwnd) = (t.id, t.path.clone(), self.tx.clone(), self.hwnd.clone());
        if let Some(drive) = crate::diskpage::diskspace::drive_of_location(&path) {
            // Disk space: its page shows the drive's look, started here if there isn't one yet.
            self.look_at_disk(&drive, false);
        }
        if recent::is_recent(&path) {
            // Home lists the pinned folders and the favorites too.
            recent::set_extras(&self.settings.pinned, &self.settings.favorites);
        }
        let started = shell::background("read folder", move || {
            let _com = ComGuard::init();
            armed.wait();
            let (tx1, hwnd1) = (tx.clone(), hwnd.clone());
            let mut early = move |folder| {
                if tx1.send(Loaded::Early { tab_id, generation, folder }).is_ok() {
                    wake(&hwnd1);
                }
            };
            // A network folder that doesn't answer within a second shows its last seen files
            // meanwhile (lastseen.rs). (Not a computer's own list of what it shares: that isn't kept.)
            if crate::folder::lastseen::is_network(&path) && !extraplaces::is_server(&path) && crate::archive::split(&path).is_none() {
                let (tx2, hwnd2) = (tx.clone(), hwnd.clone());
                crate::folder::lastseen::read(
                    &path,
                    by,
                    early,
                    |folder| {
                        if tx.send(Loaded::Folder { tab_id, generation, folder, finished: Instant::now() }).is_ok() {
                            wake(&hwnd);
                        }
                    },
                    move |folder| {
                        if tx2.send(Loaded::Reached { tab_id, folder }).is_ok() {
                            wake(&hwnd2);
                        }
                    },
                );
                return;
            }
            let folder = folder::read_sorted(&path, by, Some(&mut early));
            // Send first, then wake the window (see `attach_window` for why this order matters).
            if tx.send(Loaded::Folder { tab_id, generation, folder, finished: Instant::now() }).is_ok() {
                wake(&hwnd);
            }
        });
        if !started {
            // No thread to be had (the system is out of resources): say so instead of loading forever.
            let error = Some(keymap::say_with(&self.keys(Action::Refresh), "Failed to read this folder. Try again with {keys}.", "Failed to read this folder. Refresh to try again."));
            let t = &mut self.tabs[tab_index];
            t.loading = None;
            apply_listing(t, Folder { path: t.path.clone(), error, ..Default::default() });
            return;
        }
        // The folders open in the tree view are read again with it (F5, a file job changed them).
        self.read_branches_again(tab_index);
    }

    /// Reads the drive list again in the background (at start, on refresh, when a drive appears).
    pub fn refresh_drives(&mut self) {
        self.drives_asked += 1;
        let (tx, hwnd, asked) = (self.tx.clone(), self.hwnd.clone(), self.drives_asked);
        // If no thread can be had, the drive list just stays as it is until the next refresh.
        shell::background("read drives", move || {
            if tx.send(Loaded::Drives(asked, folder::read_drives())).is_ok() {
                wake(&hwnd);
            }
        });
    }

    /// Ejects a drive in the background (the button on its line in the sidebar). Windows asks this
    /// window to let go of it first (`device_change`), so the UI thread must stay free.
    fn eject(&mut self, root: String) {
        if self.ejecting.contains(&root) {
            return;
        }
        let Some(name) = self.drives.iter().find(|d| d.root == root).map(|d| d.name.clone()) else { return };
        let (tx, hwnd, r, n) = (self.tx.clone(), self.hwnd.clone(), root.clone(), name.clone());
        let started = shell::background("eject", move || {
            let done = crate::sidebar::eject::eject(&r);
            if tx.send(Loaded::Ejected { root: r, name: n, done }).is_ok() {
                wake(&hwnd);
            }
        });
        if started {
            self.say(format!("Ejecting {name}."));
            self.ejecting.push(root);
        } else {
            self.say(format!("Failed to eject {name}. Try again."));
        }
    }

    /// Looks for the cloud and Linux folders again (one look at a time: it can take a while).
    fn refresh_extras(&mut self) {
        if self.extras_asked {
            return;
        }
        let (tx, hwnd) = (self.tx.clone(), self.hwnd.clone());
        self.extras_asked = shell::background("cloud and Linux folders", move || {
            if tx.send(Loaded::Extras(crate::sidebar::extraplaces::find_extras())).is_ok() {
                wake(&hwnd);
            }
        });
    }

    /// Takes in finished background work. Returns true if anything visible changed.
    pub fn receive(&mut self) -> bool {
        let mut changed = false;
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Loaded::Disk { drive, result } => {
                    self.disk_looked(drive, result);
                    changed = true;
                }
                Loaded::DiskProgress => changed = true,
                Loaded::Ejected { root, name, done } => {
                    self.ejecting.retain(|r| *r != root);
                    self.git_ejected(!done);
                    self.say(if done { format!("{name} can be taken out now.") } else { format!("Failed to eject {name}. Something on it is still in use.") });
                    self.refresh_drives();
                    changed = true;
                }
                Loaded::Extras(found) => {
                    self.extras_asked = false;
                    self.extras = found;
                    changed = true;
                }
                Loaded::Drives(asked, d) => {
                    if asked < self.drives_shown {
                        continue; // an older read that took longer than a newer one
                    }
                    self.drives_shown = asked;
                    self.drives = d;
                    // This PC, wherever it's open, shows the new list too (a USB stick came or went).
                    // (Not over the results of a search of every drive: This PC is read again when
                    // the search ends.)
                    for t in self.tabs.iter_mut().filter(|t| t.path.is_empty() && t.folder.path.is_empty() && t.load_ms.is_some() && !t.is_searching()) {
                        if t.reloading.is_some() {
                            t.stale = true;
                        } else if t.loading.is_none() {
                            merge_listing(t, folder::drives_folder(self.drives.clone()), &[], row_height(self.settings.size, self.theme.row_h));
                        }
                    }
                    changed = true;
                }
                Loaded::Reached { tab_id, folder } => {
                    // Only over the last seen files of that very folder (not gone elsewhere, no newer
                    // read on its way).
                    let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab_id) else { continue };
                    if t.folder.last_seen.is_none() || t.loading.is_some() || folder.path != t.path || t.is_searching() {
                        continue;
                    }
                    if folder.error.is_some() {
                        // The real answer is an error (no permission, gone): it shows instead.
                        apply_listing(t, folder);
                        changed = true;
                        continue;
                    }
                    let renamed = std::mem::take(&mut t.renamed);
                    merge_listing(t, folder, &renamed, row_height(self.settings.size, self.theme.row_h));
                    t.folder.last_seen = None;
                    t.folder.error = None;
                    changed = true;
                }
                Loaded::Reload { tab_id, generation, folder } => {
                    let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab_id) else { continue };
                    if t.reloading != Some(generation) {
                        continue;
                    }
                    t.reloading = None;
                    // Gone elsewhere meanwhile, or a read of it (F5, say) is on its way anyway. While
                    // search results are shown, the folder is read again when the search ends.
                    if t.loading.is_some() || folder.path != t.path || t.is_searching() {
                        continue;
                    }
                    let tag_page = extraplaces::is_tag_page(&t.path);
                    let merging = Instant::now();
                    let read_ms = folder.read_ms;
                    let renamed = std::mem::take(&mut t.renamed);
                    let different = merge_listing(t, folder, &renamed, row_height(self.settings.size, self.theme.row_h));
                    changed |= different;
                    if different {
                        Self::git_appeared(t);
                        files::rename_appeared(t); // made by Windows' "New ›"
                    }
                    if watch::verbose() {
                        log::line(&format!(
                            "watch: read \"{}\" again: {} items, read {read_ms:.1} ms, merged {:.1} ms, {}",
                            t.path,
                            t.folder.entries.len(),
                            merging.elapsed().as_secs_f64() * 1000.0,
                            if different { "changed" } else { "no change" }
                        ));
                    }
                    if t.folder.error.is_some() {
                        self.watcher.let_go(t.id); // it may be being deleted (see watch.rs)
                        self.split_watch.let_go(t.id);
                    }
                    if t.stale {
                        // Changed again while being read (read again below): keep the renames for
                        // the next merge.
                        t.renamed = renamed;
                    }
                    // A folder that takes long to read isn't read again sooner than four times that
                    // (a folder of 100,000 files that keeps changing would otherwise be read nonstop).
                    let cost = Duration::try_from_secs_f64(read_ms / 1000.0).unwrap_or_default() + merging.elapsed();
                    // (A tag's page isn't watched: waiting for a drive that's away says nothing about the
                    // folder that is.)
                    if !tag_page {
                        self.watcher.set_gap(cost.saturating_mul(4));
                    }
                }
                Loaded::FileOp { after, outcome } => {
                    self.after_file_op(after, outcome);
                    changed = true;
                }
                Loaded::Search { tab_id, generation, batch } => {
                    let Some(i) = self.tabs.iter().position(|t| t.id == tab_id) else { continue };
                    let t = &mut self.tabs[i];
                    if t.search.as_ref().is_some_and(|s| s.generation == generation) {
                        let done = batch.done;
                        take_results(t, batch);
                        changed = true;
                        if let Some(s) = t.search.as_ref().filter(|_| done) {
                            log::line(&format!(
                                "search for \u{201c}{}\u{201d} in \"{}\": {} result(s){}, {:.0} ms after asking",
                                s.walked,
                                s.root,
                                t.folder.entries.len(),
                                if s.capped { " (the most it shows)" } else { "" },
                                s.started.elapsed().as_secs_f64() * 1000.0
                            ));
                            // It stopped at the most it shows, and the filter has been narrowed down
                            // since: what it left out may be what is looked for now.
                            if s.capped && !s.is_dupes() && s.query != s.walked {
                                self.start_search(i, true);
                            }
                        }
                    }
                }
                Loaded::FolderSize { tab_id, dir, bytes } => {
                    changed |= self.folder_sized(tab_id, &dir, bytes);
                }
                Loaded::DupesGone { tab_id, gone } => {
                    if let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab_id && t.search.is_some()) {
                        if t.search.as_ref().is_some_and(|s| s.is_dupes()) {
                            prune_duplicates(t, &gone);
                        } else {
                            // Search results that are gone (deleted, moved away) just leave the list.
                            update_results(t, Vec::new(), &gone.into_iter().collect::<Vec<_>>());
                            t.rebuild_view();
                        }
                        changed = true;
                    }
                }
                Loaded::Extracted { result, then, ask } => {
                    self.extracted(result, then, ask);
                    changed = true;
                }
                Loaded::BinChanged => {
                    self.bin_changed(); // read again below
                    changed = true;
                }
                Loaded::Branch { tab_id, key, generation, folder } => {
                    changed |= self.branch_read(tab_id, &key, generation, folder);
                }
                Loaded::Early { tab_id, generation, folder } => {
                    let row_h = row_height(self.settings.size, self.theme.row_h);
                    let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab_id) else { continue };
                    // (Not when a search has begun, or over a folder being read again: that one is on
                    // screen whole, and stays until all of it is read.)
                    let first = t.folder.path != folder.path;
                    if t.loading.as_ref().is_none_or(|p| p.generation != generation) || t.is_searching() || !(first || t.folder.early) {
                        continue;
                    }
                    take_early(t, folder, row_h);
                    changed = true;
                }
                Loaded::Folder { tab_id, generation, folder, finished } => {
                    let on_screen = self.tabs.get(self.active).is_some_and(|a| a.id == tab_id);
                    let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab_id) else { continue };
                    let Some(p) = t.loading.take_if(|p| p.generation == generation) else { continue };
                    let opens_file = t.opens_file.take();
                    if let Some(forward) = opens_file.filter(|_| folder.error.as_deref() == Some(folder::NOT_A_FOLDER) && folder.path == t.path) {
                        // A file's path was typed (or pasted) into the path bar: it opens in its app,
                        // and the tab goes back to the folder it showed, which is still on screen
                        // (with Forward as it was).
                        shell::open(&folder.path);
                        if let Some(prev) = t.back.pop() {
                            t.path = prev;
                        }
                        t.forward = forward;
                        // (The folder it was on its way to hadn't come in yet: that one's read now.)
                        let behind = !fileops::same_path(&t.folder.path, &t.path);
                        let name = folder::file_name(&folder.path).to_string();
                        self.say(format!("Opened \u{201c}{name}\u{201d}."));
                        if let Some(i) = self.tabs.iter().position(|t| t.id == tab_id).filter(|_| behind) {
                            self.start_load(i);
                        }
                        changed = true;
                        continue;
                    }
                    if let Some(s) = t.search.as_mut().filter(|s| s.root == folder.path) {
                        // The folder came in after its search began: it waits with the search (the
                        // status bar shows its drive's free space meanwhile).
                        t.folder.space = folder.space.clone();
                        s.listing = folder;
                        t.load_ms = Some(finished.saturating_duration_since(p.started).as_secs_f64() * 1000.0);
                        continue;
                    }
                    let applying = Instant::now();
                    // Looking into an archive that needs its password first: asked for, and read
                    // again with it (on the tab on screen only; another tab says so in its list).
                    let ask = folder.ask.clone().filter(|_| on_screen);
                    // (Last seen files, of a server that went away on the way, take their place instead.)
                    if t.folder.early && t.select_after_load.is_none() && folder.error.is_none() && folder.last_seen.is_none() {
                        // Its first items are on screen: the rest joins them, and nothing jumps.
                        merge_listing(t, folder, &[], row_height(self.settings.size, self.theme.row_h));
                        t.folder.early = false;
                        files::select_pending(t);
                        files::rename_appeared(t);
                    } else {
                        apply_listing(t, folder);
                    }
                    // "Opened in": reading on the background thread + sorting here. Time the result
                    // spent waiting for the UI thread (only at start-up, while the window is being
                    // made) is not the folder's fault, so it's left out.
                    let ms = (finished.saturating_duration_since(p.started) + applying.elapsed()).as_secs_f64() * 1000.0;
                    t.load_ms = Some(ms);
                    log::line(&format!(
                        "opened \"{}\": {} items, read {:.1} ms, ready {:.1} ms after asking",
                        if t.path.is_empty() { "This PC" } else { &t.path },
                        t.folder.entries.len(),
                        t.folder.read_ms,
                        ms
                    ));
                    if t.folder.error.is_some() {
                        self.watcher.let_go(t.id); // it may be being deleted (see watch.rs)
                        self.split_watch.let_go(t.id);
                    }
                    if let Some(ask) = ask {
                        self.ask_password(ask, forms::Retry::Reload(tab_id));
                    }
                    changed = true;
                }
            }
        }
        for t in self.tabs.iter_mut().filter(|t| t.resize_sort) {
            t.resize_sort = false;
            t.sort_again();
        }
        self.size_folders();
        // News from the folder watch.
        for (tab_id, event) in self.watcher.take().into_iter().chain(self.split_watch.take()) {
            changed |= self.on_watch(tab_id, event);
        }
        // ...and from the watches of the folders open in the tree view.
        self.branch_news();
        // ...and from Git.
        changed |= self.git_news();
        // Read again what changed, or changed while it was being read - once per tab, and only
        // when no read of it is under way.
        for i in 0..self.tabs.len() {
            let t = &self.tabs[i];
            if t.stale && t.loading.is_none() && t.reloading.is_none() {
                self.reload(i, Armed::none());
            }
        }
        self.fix_split();
        self.sync_watch();
        self.sync_split_watch();
        changed
    }

    // ------------------------------------------------------------ watching (see watch.rs)

    /// Keeps the folder watch on the active tab's folder. Cheap; called after every command and
    /// whenever background work comes in.
    fn sync_watch(&mut self) {
        let i = self.active;
        if i >= self.tabs.len() {
            return;
        }
        // The Recycle Bin is watched its own way (app/bin.rs), and so are folders open in the tree
        // view (app/tree.rs).
        self.sync_bin_watch();
        self.sync_branch_watch();
        self.sync_git();
        let t = &self.tabs[i];
        if self.hidden || !watch::can_watch(&t.path) {
            self.watcher.stop(); // This PC
            return;
        }
        if self.watcher.is_on(t.id, &t.path) {
            return;
        }
        let armed = self.watcher.watch(t.id, &t.path);
        // Not watched until now (it was in the background): anything may have changed since it
        // was read. Read it again quietly - after the watch is under way, so nothing slips through.
        let t = &mut self.tabs[i];
        if t.loading.is_some() {
            t.stale = true;
        } else {
            self.reload(i, armed);
        }
    }

    /// For a read of tab `i` that is about to start: watches its folder if it's the active tab
    /// (unless it's watched already) and returns the signal the read waits for.
    fn watch_tab(&mut self, i: usize) -> Armed {
        if i != self.active {
            return Armed::none();
        }
        let t = &self.tabs[i];
        if self.hidden || !watch::can_watch(&t.path) {
            self.watcher.stop();
            return Armed::none();
        }
        if self.watcher.is_working(t.id, &t.path) {
            return self.watcher.armed();
        }
        // Not watched, or the watch stopped working (F5 tries again).
        self.watcher.watch(t.id, &t.path)
    }

    /// Reads tab `i`'s folder again in the background and merges it in (`merge_listing`): the
    /// watch saw a change, or the tab wasn't watched while in the background. Nothing on screen
    /// changes until it's there, and then only what changed. If a read of it is under way already,
    /// this one follows when that's done. `armed`: wait for a watch that is just starting.
    fn reload(&mut self, i: usize, armed: Armed) {
        let Some(t) = self.tabs.get_mut(i) else { return };
        if t.is_searching() {
            // Search results are on screen: the folder is read again when the search ends.
            t.stale = false;
            return;
        }
        if t.loading.is_some() || t.reloading.is_some() {
            t.stale = true;
            return;
        }
        if t.folder.path != t.path {
            t.stale = false;
            return; // nothing of this folder on screen yet: its first read brings everything
        }
        let generation = self.next_generation;
        self.next_generation += 1;
        let t = &mut self.tabs[i];
        t.stale = false;
        t.reloading = Some(generation);
        let by = t.sort_ahead();
        let (tab_id, path, tx, hwnd) = (t.id, t.path.clone(), self.tx.clone(), self.hwnd.clone());
        let started = shell::background("read folder again", move || {
            let _com = ComGuard::init();
            armed.wait();
            let folder = folder::read_sorted(&path, by, None);
            if tx.send(Loaded::Reload { tab_id, generation, folder }).is_ok() {
                wake(&hwnd);
            }
        });
        if !started {
            // No thread to be had: the list stays as it is until the next change or F5.
            self.tabs[i].reloading = None;
        }
    }

    /// What the folder watch saw. Returns true if something on screen changed.
    fn on_watch(&mut self, tab_id: u64, event: watch::Event) -> bool {
        let Some(i) = self.tabs.iter().position(|t| t.id == tab_id) else { return false };
        match event {
            watch::Event::Changed { renamed } => {
                // Read again at the end of `receive` (or once the read under way is done).
                let t = &mut self.tabs[i];
                if t.renamed.len() < 4096 {
                    t.renamed.extend(renamed);
                }
                t.stale = true;
                false
            }
            watch::Event::Moved(to) => {
                let from = self.tabs[i].path.clone();
                self.folder_moved(&from, &to);
                if self.tabs[i].loading.is_some() || self.tabs[i].is_searching() {
                    // The read under way is of the old name; search results have their old paths.
                    self.start_load(i);
                }
                if i == self.active {
                    self.say(format!("This folder was renamed to \u{201c}{}\u{201d}.", folder::file_name(&to)));
                }
                // sync_watch (end of `receive`) now watches it under its new name and reads it again.
                true
            }
        }
    }

    /// A folder was renamed (or moved) from `from` to `to`: every tab in it or below it, and their
    /// Back and Forward lists, follow it - as in Explorer. (Glint's own renames can call this too.)
    pub fn folder_moved(&mut self, from: &str, to: &str) {
        for t in &mut self.tabs {
            let shown = t.folder.path.clone();
            let searched = t.search.as_mut().map(|s| [&mut s.root, &mut s.listing.path]).into_iter().flatten();
            for p in [&mut t.path, &mut t.folder.path].into_iter().chain(searched).chain(t.back.iter_mut()).chain(t.forward.iter_mut()) {
                if let Some(moved) = moved_path(p, from, to) {
                    *p = moved;
                }
            }
            // The custom sort order can have rules for one place and not the other: sorted again
            // now (the reading that follows finds the same items, and leaves the order alone).
            // Its folded group headings stay folded.
            if let Some(moved) = moved_path(&t.folded_in, from, to) {
                t.folded_in = moved;
            }
            if t.folder.path != shown {
                t.rebuild_view();
            }
        }
        // So do the steps Ctrl+Z can undo.
        self.history.folder_moved(from, to);
        // Pinned folders (and the names given to them) and Favorites follow it, in their places.
        for p in self.settings.pinned.iter_mut().chain(self.settings.favorites.iter_mut()) {
            if let Some(moved) = moved_path(p, from, to) {
                *p = moved;
            }
        }
        let names = std::mem::take(&mut self.settings.pin_names);
        self.settings.pin_names = names.into_iter().map(|(p, n)| (moved_path(&p, from, to).unwrap_or(p), n)).collect();
        // So do the view, icon size and Group by picked in it and in the folders inside it.
        moved_keys(&self.folder_views, from, to);
        moved_keys(&self.folder_sizes, from, to);
        moved_keys(&self.folder_groups, from, to);
        // Its rules in the custom sort order (and those of the folders in it) follow it too, and
        // in the editor's copy (sortwin.rs).
        if self.rules_editor_open {
            self.rules_moved.push((from.to_string(), to.to_string()));
        }
        if let Some(text) = self.settings.sort_recipe.as_deref().and_then(|t| sortrecipe::moved(t, from, to)) {
            let on = self.settings.custom_sort;
            self.set_custom_sort(on, Some(text));
        }
    }

    /// The Folder rules editor is open (or made again): renames are kept for it from now on.
    pub fn rules_editor_opened(&mut self) {
        self.rules_editor_open = true;
    }

    /// The Folder rules editor closed: the renames kept for it aren't needed any more.
    pub fn rules_editor_closed(&mut self) {
        self.rules_editor_open = false;
        self.rules_moved.clear();
    }

    /// A day has gone by since the lists were sorted (past midnight, or the clock was changed):
    /// they are sorted and grouped again, so "Today" and "Yesterday" mean today and yesterday.
    /// True when that happened (paint again).
    pub fn new_day(&mut self) -> bool {
        let today = local_day(&sortrecipe::Clock::now());
        if today == self.day_seen {
            return false;
        }
        self.day_seen = today;
        for t in &mut self.tabs {
            t.rebuild_view();
        }
        true
    }

    /// How long until the next local midnight, for the window's timer that calls `new_day`.
    pub fn ms_until_new_day(&self) -> u32 {
        ms_until_next_day(&sortrecipe::Clock::now())
    }

    /// WM_DEVICECHANGE (window.rs): a drive came or went, or Windows asks Glint to let go of a
    /// drive that is about to be ejected (watch.rs).
    pub fn device_change(&mut self, event: u32, data: isize) {
        if watch::verbose() {
            log::line(&format!("device change {event:#06x}"));
        }
        let mut ejecting: Vec<String> = Vec::new();
        ejecting.extend(self.watcher.device_event(event, data));
        ejecting.extend(self.split_watch.device_event(event, data));
        ejecting.extend(self.git.device_event(event, data));
        // Folders open in the tree view let go of an ejected drive too.
        for w in &self.branch_watch {
            ejecting.extend(w.device_event(event, data));
        }
        // A Disk space scan of the drive asks to hear about it on its own.
        ejecting.extend(self.disk_device_event(event, data));
        // And so do folder sizes being added up and searches under way there: Windows would say
        // the drive is still in use.
        let drive = |p: &str| p.get(..2).filter(|d| d.ends_with(':')).map(str::to_ascii_uppercase);
        let drives: Vec<String> = ejecting.iter().filter_map(|p| drive(p)).collect();
        if !drives.is_empty() {
            let on = |p: &str| drive(p).is_some_and(|d| drives.contains(&d));
            for (slot, i) in [(0, Some(self.active)), (1, self.split_index())] {
                if i.and_then(|i| self.tabs.get(i)).is_some_and(|t| on(&t.folder.path)) {
                    self.sizer[slot].let_go();
                }
            }
            for i in 0..self.tabs.len() {
                if self.tabs[i].search.as_ref().is_some_and(|s| !s.done && on(&s.root)) {
                    self.end_search(i, false);
                }
            }
            self.cancel_disk_looks(&drives);
            // And a Git that is reading there.
            self.git_let_go(&drives);
        }
        if event == DBT_DEVICEQUERYREMOVEFAILED {
            self.git_ejected(true);
        }
        if matches!(event, DBT_DEVICEARRIVAL | DBT_DEVICEREMOVECOMPLETE) {
            self.git_ejected(false);
            // Disk space's finished looks there may be of another disk now, and that disk of
            // another kind.
            search::forget_drives(&watch::volume_letters(data));
            self.forget_disk_looks(&watch::volume_letters(data));
            self.refresh_drives(); // This PC and the sidebar update when the list arrives
        }
        if event == DBT_DEVICEARRIVAL {
            // The drive the tab was on may be back (a USB stick plugged in again): read it again,
            // which also watches it again.
            let t = self.tab();
            if t.folder.error.is_some() && t.loading.is_none() && t.reloading.is_none() && t.folder.path == t.path && !t.path.is_empty() {
                self.start_load(self.active);
            }
        }
    }

    // ------------------------------------------------------------ items

    pub fn open_entry(&mut self, index: usize) {
        let t = self.tab();
        let Some(e) = t.folder.entries.get(index) else { return };
        let path = e.path_in(&t.folder.path);
        let place = t.folder.path.clone();
        if e.is_container() {
            self.go_to_listed(&path, &place);
        } else if recent::guessed(&t.folder, index) || extraplaces::guessed(&t.folder, index) {
            // A favorite on another computer (or a tagged item on a drive that didn't answer) that
            // looks like a file by its name: going there shows it if it's a folder after all, and
            // opens it if it's a file (see `go`).
            self.navigate(&path);
        } else if crate::archive::is_archive_name(&e.name) {
            // A .zip or .7z opens like a folder (archive.rs) - one inside another too, at its path
            // inside that one ("outer.zip\sub\inner.zip"), so Up, Back and the path bar go back
            // into the outer archive, not to Glint's temporary folder it's read from.
            self.go_to_listed(&path, &place);
        } else if let Some((archive, inner)) = crate::archive::split(&t.folder.path) {
            // A file inside a .zip or .7z: taken out to Glint's temporary folder, then opened there.
            let item = if inner.is_empty() { e.name.to_string() } else { format!("{inner}\\{}", e.name) };
            self.extract_then(archive, vec![item], Then::Open);
        } else {
            shell::open(&path);
        }
    }

    fn open_selected(&mut self) {
        let t = self.tab();
        let mut chosen = t.selected_entries();
        if chosen.is_empty() {
            chosen.extend(t.focus_in_sight());
        }
        // A folder among them: go into the first one (like Explorer in the same window).
        if let Some(&dir) = chosen.iter().find(|&&i| t.folder.entries[i].is_container()) {
            self.open_entry(dir);
            return;
        }
        for &i in chosen.iter().take(16) {
            self.open_entry(i);
        }
    }

    fn selected_paths(&self) -> Vec<String> {
        let t = self.tab();
        let chosen = t.selected_entries();
        if chosen.is_empty() {
            return vec![t.path.clone()];
        }
        chosen.iter().map(|&i| t.folder.entries[i].path_in(&t.folder.path)).collect()
    }

    fn copy_paths(&mut self) {
        // (This PC has no path of its own: nothing is copied over what's on the clipboard.)
        let paths: Vec<String> = self.selected_paths().into_iter().filter(|p| !p.is_empty()).collect();
        if paths.is_empty() {
            self.say("This PC has no path to copy.");
            return;
        }
        // (Nor has a tag's page, with nothing selected.)
        if extraplaces::is_tag_page(&paths[0]) {
            self.say("This page has no path to copy.");
            return;
        }
        let hwnd = HWND(self.hwnd.load(Ordering::SeqCst) as *mut _);
        let text = paths.iter().map(|p| if p.contains(' ') { format!("\"{p}\"") } else { p.clone() }).collect::<Vec<_>>().join("\r\n");
        // (Inside a .zip or .7z it's the path Glint shows there, through the archive: said so. At
        // the archive's top with nothing selected it's the archive file's own path.)
        let t = self.tab();
        let nothing_chosen = t.selected_entries().is_empty();
        let archive = crate::archive::split(&t.folder.path).filter(|(_, inner)| !(nothing_chosen && inner.is_empty())).map(|(archive, _)| archive);
        let note = if shell::copy_text(hwnd, &text) {
            files::paths_copied(paths.len(), archive.as_deref())
        } else {
            "Failed to copy. Try again in a moment.".to_string()
        };
        self.say(note);
    }

    fn show_in_explorer(&mut self) {
        let t = self.tab();
        let chosen = t.selected_entries();
        if chosen.is_empty() && extraplaces::is_tag_page(&t.path) {
            self.say("Only Glint can show this page. Select an item to see it in File Explorer.");
        } else if chosen.is_empty() {
            shell::show_in_explorer(&t.path, false);
        } else {
            // All of them selected there, not just the first. (Search results from several
            // folders: those in the first one's folder, since Explorer shows one folder.)
            let paths = one_folder(chosen.iter().map(|&i| t.folder.entries[i].path_in(&t.folder.path)).collect());
            shell::show_items_in_explorer(paths);
        }
    }

    // ------------------------------------------------------------ more ways to open (menu.rs)

    /// The window, for background jobs that open Windows' own windows or leave a note.
    fn owner(&self) -> shell::Owner {
        shell::Owner::new(HWND(self.hwnd.load(Ordering::SeqCst) as *mut _))
    }

    /// Ctrl+Enter, "Open in new tab": the selected folders open in new tabs - one is shown, several
    /// open behind the current tab in their order - and selected files open in their apps.
    fn open_in_new_tabs(&mut self) {
        let t = self.tab();
        let mut chosen = t.selected_entries();
        if chosen.is_empty() {
            chosen.extend(t.focus_in_sight());
        }
        let (folders, files): (Vec<usize>, Vec<usize>) = chosen.into_iter().partition(|&i| t.folder.entries[i].is_container());
        let folder_paths: Vec<String> = folders.iter().map(|&i| t.folder.entries[i].path_in(&t.folder.path)).collect();
        let file_paths: Vec<String> = files.iter().take(16).map(|&i| t.folder.entries[i].path_in(&t.folder.path)).collect();
        for p in &file_paths {
            shell::open(p);
        }
        match folder_paths.as_slice() {
            [] => {}
            [one] => self.open_tab(one.clone()),
            many => {
                // Each opens right after the current tab, so the last one goes first.
                for p in many.iter().take(32).rev() {
                    self.open_tab_behind(p.clone());
                }
                self.say(format!("Opened {} tabs.", many.len().min(32)));
            }
        }
    }

    /// A new tab at `path` right after the current one, without switching to it (middle-click).
    /// It's read the first time it's shown (`ensure_loaded`), like the tabs restored at start, so
    /// the folder watch stays on the tab on screen.
    fn open_tab_behind(&mut self, path: String) {
        let mut tab = self.make_tab(path);
        if let Some(cur) = self.tabs.get(self.active) {
            (tab.sort, tab.descending) = (cur.sort, cur.descending);
            tab.set_own_view(cur.own_view);
        }
        self.insert_tab(self.active + 1, tab);
    }

    /// Windows' "Open with" window for the one selected file.
    fn open_with(&mut self) {
        let t = self.tab();
        let chosen = t.selected_entries();
        let Some(&i) = chosen.first().filter(|_| chosen.len() == 1) else { return };
        let e = &t.folder.entries[i];
        if e.is_container() {
            return;
        }
        if let Some((archive, inner)) = crate::archive::split(&t.folder.path) {
            // Inside a .zip or .7z: taken out first, as for opening it (open_entry).
            let item = if inner.is_empty() { e.name.to_string() } else { format!("{inner}\\{}", e.name) };
            self.extract_then(archive, vec![item], Then::OpenWith);
        } else {
            shell::open_with(self.owner(), &e.path_in(&t.folder.path));
        }
    }

    /// Alt+Enter, "Properties": Windows' Properties window for the selection, or for the folder.
    fn properties(&mut self) {
        let t = self.tab();
        if (t.path.is_empty() || extraplaces::is_network(&t.path) || extraplaces::is_tag_page(&t.path)) && t.selected_entries().is_empty() {
            return; // This PC and Network themselves have none worth showing here, and a tag's page none
        }
        let all = self.selected_paths();
        // Windows' Properties is for items of one folder (search results can come from several:
        // the others would be looked for in the first one's folder).
        let paths = one_folder(all.clone());
        if paths.len() < all.len() {
            self.say("Properties shows the items of one folder at a time.");
        }
        if !shellmenu::properties(self.owner().hwnd(), paths) {
            self.say("Failed to show the properties. Try again.");
        }
    }

    /// Windows' Share window for the selected files (folders can't be shared).
    fn share(&mut self) {
        let t = self.tab();
        let files: Vec<String> = t.selected_entries().iter().map(|&i| &t.folder.entries[i]).filter(|e| e.kind == folder::EntryKind::File).map(|e| e.path_in(&t.folder.path)).collect();
        if !files.is_empty() && !fileops::share::show(self.owner().hwnd(), files) {
            self.say("Failed to open Windows' Share.");
        }
    }

    /// Ctrl+`, "Open in terminal". On This PC, Network and a tag's page (no folder), in the home folder.
    fn open_terminal(&mut self, dir: String) {
        let dir = if dir.is_empty() || extraplaces::is_network(&dir) || extraplaces::is_tag_page(&dir) { shell::home() } else { dir };
        shell::open_terminal(self.owner(), &dir, self.settings.terminal);
    }

    // ------------------------------------------------------------ the filter and searching subfolders

    /// The search bar changed: the list shows only what matches, the first match selected (if
    /// nothing else is). With Subfolders on, the subfolders are searched too
    /// (after a short pause, so each key typed doesn't start a new search; and not again while the
    /// text only narrows down what is searched for already).
    pub fn set_filter(&mut self, text: String) {
        let i = self.active;
        let t = &mut self.tabs[i];
        if t.filter == text {
            return;
        }
        t.filter = text;
        t.rebuild_sorted();
        t.scroll = 0.0;
        if self.tabs[i].search.as_ref().is_some_and(|s| s.is_dupes()) {
            // Duplicates on screen: the filter only narrows them down.
        } else if self.search_wanted(i) {
            if !self.narrow_search(i) {
                self.start_search(i, true);
            }
        } else if self.tabs[i].is_searching() {
            self.end_search(i, true);
        }
        let t = &mut self.tabs[i];
        if !t.filter.trim().is_empty() && t.selected_entries().is_empty() && !t.view.is_empty() && !t.waiting_long() {
            t.select_only_row(0);
            t.reveal_focus = true;
        }
    }

    /// Whether the search tab `i` has already covers its filter text too, so that filtering its
    /// results (done as they are shown) is all it takes (search.rs `narrow`).
    fn narrow_search(&mut self, i: usize) -> bool {
        let show = (self.settings.show_hidden, self.settings.show_system);
        let t = &mut self.tabs[i];
        let deep = self.subfolders || t.path.is_empty();
        t.search.as_mut().is_some_and(|s| s.narrow(&t.filter, &t.path, deep, show))
    }

    /// Whether tab `i` should show search results: Subfolders is on, something is typed in the
    /// filter, and the tab is in a folder that could be read (This PC only holds drives, the
    /// Recycle Bin is filtered as it is; a folder that's gone keeps saying so).
    fn search_wanted(&self, i: usize) -> bool {
        self.tabs.get(i).is_some_and(|t| {
            let listing = t.search.as_ref().map_or(&t.folder, |s| &s.listing);
            let unreadable = listing.error.is_some() && listing.path == t.path;
            // (Duplicates stay on screen until Esc, or until the tab goes elsewhere.)
            let dupes = t.search.as_ref().is_some_and(|s| s.is_dupes());
            // This PC: every drive is searched (search.rs). Not inside a .zip or .7z.
            // In This PC, typing in the search bar searches every drive straight away (its own list is
            // just the drives).
            let typed = !t.filter.trim().is_empty();
            // Words in quotes look inside files: a search of the folder itself, Subfolders or not.
            let inside = typed && !folder::split_quotes(&t.filter.to_lowercase()).0.is_empty();
            let searchable = !folder::is_place(&t.path) && !unreadable && crate::archive::split(&t.path).is_none();
            dupes || (t.path.is_empty() && typed) || ((self.subfolders || inside) && typed && searchable)
        })
    }

    /// The Subfolders switch (Ctrl+Shift+F, or its button next to the search bar).
    fn toggle_subfolders(&mut self) {
        if recycle::is_bin(&self.tab().path) {
            self.say("Can't search subfolders in the Recycle Bin.");
            return;
        }
        if recent::is_recent(&self.tab().path) {
            self.say("Can't search subfolders in Home.");
            return;
        }
        if extraplaces::is_machines(&self.tab().path) || extraplaces::is_tag_page(&self.tab().path) {
            self.say("Can't search subfolders here.");
            return;
        }
        self.subfolders = !self.subfolders;
        let i = self.active;
        // Duplicates on screen give way to the search.
        if self.tabs[i].search.as_ref().is_some_and(|s| s.is_dupes()) {
            self.end_search(i, true);
        }
        if self.search_wanted(i) {
            self.start_search(i, false);
        } else if self.tabs[i].is_searching() {
            self.end_search(i, true);
        }
        let pc = self.tab().path.is_empty();
        self.say(match (self.subfolders, pc) {
            (true, true) => "Searching every drive",
            (true, false) => "Searching subfolders too",
            (false, _) => "Searching this folder only",
        });
    }

    /// Starts (or starts again) searching tab `i`'s folder for its filter text. `typing`: the
    /// filter was just typed into - wait a moment first, and keep showing the last results
    /// (narrowed down by the filter) until new ones come; otherwise they're cleared at once.
    fn start_search(&mut self, i: usize, typing: bool) {
        let dupes = self.tabs[i].search.as_ref().is_some_and(|s| s.is_dupes());
        self.start_search_for(i, typing, dupes);
    }

    /// A file job changed something under tab `i`'s search results (app/files.rs): the search runs
    /// again quietly. The results stay on screen, with the scroll and the selection, and only what
    /// changed changes (a whole-drive search would otherwise blank and start over for each rename
    /// anywhere on the drive).
    pub(crate) fn refresh_search(&mut self, i: usize) {
        if self.tabs[i].search.as_ref().is_none_or(|s| s.is_dupes()) {
            return;
        }
        // (As when typing: a short wait first, so a burst of jobs runs it once, and no clearing.)
        self.start_search(i, true);
        if let Some(s) = self.tabs[i].search.as_mut() {
            s.refresh = Some(Default::default());
            s.fresh = true;
        }
    }

    /// "Find duplicates" (right-click in a folder's empty space): files under the folder with the
    /// same content, in sets, shown like search results (dupes.rs). Del sends the ones picked to the
    /// Recycle Bin; Esc goes back to the folder.
    fn find_duplicates(&mut self) {
        let t = self.tab();
        if t.path.is_empty() {
            self.say("Open a drive or folder first, then look for duplicates there.");
            return;
        }
        if folder::is_place(&t.path) || crate::archive::split(&t.path).is_some() {
            self.say("Glint can only look for duplicates in a drive or folder.");
            return;
        }
        let i = self.active;
        self.tabs[i].filter.clear();
        self.tabs[i].column_now = false; // the sets as they're found, whatever column sorted the folder
        // No passing note here: the list and the status bar say it is checking for as long as it
        // is (dupes.rs), and a note would go on saying so for seconds after a quick scan has ended.
        self.start_search_for(i, false, true);
    }

    /// "Select extra copies": in each set of duplicates, every file but the first one in the list is
    /// selected, ready for Del.
    fn select_extra_copies(&mut self) {
        let t = self.tab_mut();
        if !t.search.as_ref().is_some_and(|s| s.is_dupes()) {
            return;
        }
        t.clear_selection();
        // (Sorted by a column, a set's files needn't be next to each other.)
        let mut seen = std::collections::HashSet::new();
        for row in 0..t.view.len() {
            let Some(i) = t.index_at(row) else { continue };
            if !seen.insert(t.folder.entries[i].free()) {
                t.selected[i] = true;
                t.focus.get_or_insert(i);
            }
        }
        t.anchor = t.focus;
    }

    fn start_search_for(&mut self, i: usize, typing: bool, dupes: bool) {
        let generation = self.next_generation;
        self.next_generation += 1;
        let (tx, hwnd) = (self.tx.clone(), self.hwnd.clone());
        let (show_hidden, show_system) = (self.settings.show_hidden, self.settings.show_system);
        let t = &mut self.tabs[i];
        let (root, query, tab_id) = (t.path.clone(), t.filter.trim().to_string(), t.id);
        let listing = match t.search.take() {
            Some(mut old) => {
                old.cancel();
                std::mem::take(&mut old.listing)
            }
            None => {
                // Search results and the tree view don't mix: the open folders close.
                tree::close_all(t);
                // The folder's own listing waits with the search; the list shows the results.
                let space = t.folder.space.clone();
                let listing = std::mem::replace(&mut t.folder, Folder { path: root.clone(), space, ..Default::default() });
                t.selected.clear();
                (t.focus, t.anchor) = (None, None);
                // What a file job wanted selected (by name) or named belongs to the folder's
                // listing, not to the results.
                (t.pending_select, t.rename_request, t.appear) = (None, None, None);
                t.rebuild_view();
                t.scroll = 0.0;
                listing
            }
        };
        let deep = self.subfolders || root.is_empty();
        let ask = search::Ask { root, query, generation, show_hidden, show_system, pause: typing, dupes, deep };
        let started = search::start(ask, listing, move |batch| {
            if tx.send(Loaded::Search { tab_id, generation, batch }).is_err() {
                return false;
            }
            wake(&hwnd);
            true
        });
        match started {
            Ok(s) => {
                t.search = Some(s);
                if !typing {
                    clear_results(t);
                }
            }
            Err(listing) => {
                // No thread to be had: the folder comes back, filtered as usual.
                t.folder = listing;
                t.selected = vec![false; t.folder.entries.len()];
                (t.focus, t.anchor) = (None, None);
                t.rebuild_view();
                self.say("Failed to start searching. Try again.");
            }
        }
    }

    /// Ends tab `i`'s search: the folder's own listing comes back (filtered as the filter says).
    /// Results selected in the folder itself stay selected. `catch_up`: read the folder again
    /// quietly afterwards, since changes weren't followed during the search.
    fn end_search(&mut self, i: usize, catch_up: bool) {
        let t = &mut self.tabs[i];
        let Some(mut s) = t.search.take() else { return };
        s.cancel();
        if s.is_dupes() {
            t.column_now = false; // a column picked for now was for the duplicates
        }
        // What stays selected: results that are right in the folder.
        let keep: std::collections::HashSet<String> = t
            .selected_entries()
            .into_iter()
            .filter_map(|e| t.folder.entries.get(e))
            .filter(|e| fileops::same_path(folder::result_folder(e), &s.root))
            .map(|e| e.lower.to_string())
            .collect();
        let_go(std::mem::replace(&mut t.folder, std::mem::take(&mut s.listing)));
        t.selected = vec![false; t.folder.entries.len()];
        (t.focus, t.anchor) = (None, None);
        if t.sort == SortKey::Folder {
            (t.sort, t.descending) = (SortKey::Name, false);
        }
        t.sort_again();
        t.scroll = 0.0;
        for (e, entry) in t.folder.entries.iter().enumerate() {
            if keep.contains(&*entry.lower) && t.pos[e] != u32::MAX {
                t.selected[e] = true;
                t.focus.get_or_insert(e);
            }
        }
        t.anchor = t.focus;
        t.reveal_focus = true;
        if catch_up {
            self.reload(i, Armed::none());
        }
    }

    /// Goes to the folder `path` is in, with it selected.
    fn show_item(&mut self, path: &str) {
        let Some(dir) = folder::parent(path) else { return self.navigate(path) };
        self.navigate(&dir);
        let i = self.active;
        self.tabs[i].select_after_load = Some(folder::file_name(path).to_string());
    }

    /// "Open file location" on a search result: its folder opens (without the filter) with the
    /// item selected.
    fn open_file_location(&mut self) {
        let t = self.tab();
        let chosen = t.selected_entries();
        let Some(index) = chosen.first().copied().or(t.focus_in_sight()) else { return };
        let path = t.folder.entries[index].path_in(&t.folder.path);
        let (Some(dir), name) = (folder::parent(&path), folder::file_name(&path).to_string()) else { return };
        let i = self.active;
        self.tabs[i].filter.clear();
        self.end_search(i, true);
        if fileops::same_path(&dir, &self.tabs[i].path) {
            // Right in this folder: it's in the listing that just came back.
            let t = &mut self.tabs[i];
            t.clear_selection();
            if let Some(row) = t.folder.entries.iter().position(|e| *e.lower == name.to_lowercase()).and_then(|e| t.row_of(e)) {
                t.select_only_row(row);
                t.reveal_focus = true;
            }
        } else {
            self.navigate(&dir);
            self.tabs[i].select_after_load = Some(name);
        }
    }

    // ------------------------------------------------------------ names

    /// What a folder is called on screen: "This PC", "Local Disk (C:)", "Downloads", "Recycle Bin",
    /// "Network", "Tag: Red".
    pub fn display_name(&self, path: &str) -> String {
        if path.is_empty() {
            return "This PC".into();
        }
        if recycle::is_bin(path) {
            return recycle::NAME.into();
        }
        if recent::is_recent(path) {
            return recent::NAME.into();
        }
        if let Some(name) = extraplaces::name_of(path) {
            return name;
        }
        if let Some(drive) = crate::diskpage::diskspace::drive_of_location(path) {
            return format!("{} \u{b7} {}", crate::diskpage::diskspace::NAME, self.display_name(&drive));
        }
        if let Some(d) = self.drive_for_root(path) {
            return d.name.clone();
        }
        if path.len() <= 3 && path.as_bytes().get(1) == Some(&b':') {
            return format!("Local Disk ({}:)", &path[..1]);
        }
        folder::file_name(path).to_string()
    }

    fn drive_for_root(&self, path: &str) -> Option<&Drive> {
        let p = path.trim_end_matches('\\');
        if p.len() != 2 || !p.ends_with(':') {
            return None;
        }
        self.drives.iter().find(|d| d.root[..2].eq_ignore_ascii_case(p))
    }

    /// The steps of a path for the path bar, from This PC down:
    /// [("This PC", ""), ("Local Disk (C:)", "C:\"), ("Users", "C:\Users"), ...].
    pub fn path_steps(&self, path: &str) -> Vec<(String, String)> {
        if recycle::is_bin(path) {
            // One step (Up still goes to This PC).
            return vec![(recycle::NAME.to_string(), path.to_string())];
        }
        if recent::is_recent(path) {
            return vec![(recent::NAME.to_string(), path.to_string())];
        }
        if extraplaces::is_tag_page(path) {
            return vec![(self.display_name(path), path.to_string())];
        }
        if crate::diskpage::diskspace::is_disk(path) {
            return vec![("This PC".to_string(), String::new()), (self.display_name(path), path.to_string())];
        }
        let mut chain = vec![path.to_string()];
        let mut cur = path.to_string();
        while let Some(p) = extraplaces::above(&cur) {
            chain.push(p.clone());
            cur = p;
        }
        chain.reverse();
        chain.into_iter().map(|p| (self.display_name(&p), p)).collect()
    }
}

/// If `child` is directly inside `parent`, its name (so going up can select where you came from).
fn child_name(parent: &str, child: &str) -> Option<String> {
    (extraplaces::above(child).as_deref() == Some(parent)).then(|| {
        if parent.is_empty() || extraplaces::is_network(parent) {
            child.to_string() // a drive root or a computer; matched against the entries by target below
        } else {
            folder::file_name(child).to_string()
        }
    })
}

/// The file list's row height for a "Size" setting, in DIPs: the skin's row height (`small`, 28
/// in AMD Radeon) at Small, a little more at Medium and Large.
pub fn row_height(s: ListSize, small: f32) -> f32 {
    match s {
        ListSize::Small => small,
        ListSize::Medium => small + size::ROW_EXTRA_MEDIUM,
        // Never too low for the big icons.
        ListSize::Large => (small + size::ROW_EXTRA_LARGE).max(size::ICON_LARGE + 8.0),
    }
}

/// The paths that are in the same folder as the first one (all of them, normally; search results
/// can come from several folders, and Windows' own windows and menus work on one folder's items).
fn one_folder(paths: Vec<String>) -> Vec<String> {
    let Some(dir) = paths.first().and_then(|p| folder::parent(p)) else { return paths };
    paths.into_iter().filter(|p| folder::parent(p).is_some_and(|d| fileops::same_path(&d, &dir))).collect()
}

/// Takes search results into the tab (search.rs): they join the list in their sorted place. The
/// first ones of a new search replace the previous search's; whatever was selected and is found
/// again stays selected (by full path, since names repeat across folders). With nothing selected,
/// the first match is, as when filtering.
fn take_results(t: &mut Tab, batch: search::Batch) {
    let Some(s) = t.search.as_mut() else { return };
    // Run again after a file job (`refresh_search`): the results on screen are updated in place,
    // and nothing else moves.
    if let Some(seen) = s.refresh.as_mut() {
        seen.extend(batch.entries.iter().chain(&batch.changed).filter_map(|e| e.target().map(str::to_string)));
        (s.done, s.capped) = (batch.done, batch.capped);
        let mut found = batch.changed;
        found.extend(batch.entries);
        update_results(t, found, &batch.gone);
        // (Also when it stopped at the most it shows: the list is then what this run found, as a
        // new search's would be, instead of growing by a different set each time.)
        // A selected one stays then, though: that run may just not have got to it (its threads go
        // in no fixed order), and what was deleted or moved away leaves the list anyway.
        if batch.done {
            let seen = t.search.as_mut().and_then(|s| s.refresh.take()).unwrap_or_default();
            let kept = |i: usize| batch.capped && t.selected.get(i).copied().unwrap_or(false);
            let gone: Vec<String> = t.folder.entries.iter().enumerate().filter(|&(i, _)| !kept(i)).filter_map(|(_, e)| e.target().map(str::to_string)).filter(|p| !seen.contains(p)).collect();
            update_results(t, Vec::new(), &gone);
        }
        t.rebuild_view();
        return;
    }
    let replace = !s.fresh;
    (s.fresh, s.done, s.capped) = (true, batch.done, batch.capped);
    if let Some(summary) = batch.summary {
        s.dupes = Some(summary);
    }
    let keep: std::collections::HashSet<String> =
        if replace { t.selected_entries().into_iter().map(|e| t.item_key(e)).collect() } else { Default::default() };
    if replace {
        clear_results(t);
    }
    let left = !batch.gone.is_empty();
    if !batch.changed.is_empty() || left {
        update_results(t, batch.changed, &batch.gone);
    }
    let start = t.folder.entries.len();
    t.folder.entries.extend(batch.entries);
    t.selected.resize(t.folder.entries.len(), false);
    for e in start..t.folder.entries.len() {
        if !keep.is_empty() && keep.contains(&t.item_key(e)) {
            t.selected[e] = true;
            t.focus.get_or_insert(e);
        }
    }
    if t.search.as_ref().is_some_and(|s| !s.is_dupes()) {
        // (What is known about the names of the ones before still counts, unless some of them left:
        // one found again keeps its place and its name.)
        if left {
            t.folder.names = None;
        }
        t.folder.names.get_or_insert_default().grow(&t.folder.entries, !batch.done);
    }
    t.sort_again();
    if t.anchor.is_none() {
        t.anchor = t.focus;
    }
    if t.search.as_ref().is_some_and(|s| s.is_dupes()) {
        // Duplicates: the cursor starts on the first, but nothing is chosen for you (Del would
        // delete it, and Esc would only clear it instead of going back to the folder).
        if t.focus.is_none() && !t.view.is_empty() {
            t.focus = t.index_at(0);
            t.anchor = t.focus;
        }
    } else if t.selected_entries().is_empty() && !t.view.is_empty() {
        t.select_only_row(0);
    }
}

/// After a file job changed something under the duplicates on screen: the files that are gone
/// (`gone`, found on a background thread: app/files.rs) leave the list, and so does a set that has
/// only one file left.
fn prune_duplicates(t: &mut Tab, gone: &std::collections::HashSet<String>) {
    let keep: Vec<bool> = t.folder.entries.iter().map(|e| e.target().is_some_and(|p| !gone.contains(p))).collect();
    let mut count: HashMap<u64, usize> = HashMap::new();
    for (e, &k) in t.folder.entries.iter().zip(&keep) {
        if k {
            *count.entry(e.free()).or_default() += 1;
        }
    }
    let old = std::mem::take(&mut t.folder.entries);
    let selected = std::mem::take(&mut t.selected);
    for ((e, k), s) in old.into_iter().zip(keep).zip(selected) {
        if k && count.get(&e.free()).copied().unwrap_or(0) > 1 {
            t.folder.entries.push(e);
            t.selected.push(s);
        }
    }
    (t.focus, t.anchor) = (None, None);
    t.rebuild_view();
    if let Some(first) = t.selected_entries().first().copied() {
        (t.focus, t.anchor) = (Some(first), Some(first));
    }
}

/// The index's results as the walk found them again (search.rs): `changed` take the place of the
/// results with the same path (new ones go at the end), and the results at the paths in `gone`
/// leave the list. The selection and the cursor stay on the same items.
fn update_results(t: &mut Tab, changed: Vec<Entry>, gone: &[String]) {
    let at: HashMap<&str, usize> = t.folder.entries.iter().enumerate().filter_map(|(i, e)| Some((e.target()?, i))).collect();
    let spots: Vec<Option<usize>> = changed.iter().map(|e| e.target().and_then(|p| at.get(p).copied())).collect();
    drop(at);
    for (e, spot) in changed.into_iter().zip(spots) {
        match spot {
            Some(i) => t.folder.entries[i] = e,
            None => {
                t.folder.entries.push(e);
                t.selected.push(false);
            }
        }
    }
    if gone.is_empty() {
        return;
    }
    let gone: std::collections::HashSet<&str> = gone.iter().map(String::as_str).collect();
    let keep: Vec<bool> = t.folder.entries.iter().map(|e| !e.target().is_some_and(|p| gone.contains(p))).collect();
    // Where each item that stays will be.
    let mut moved = Vec::with_capacity(keep.len());
    let mut n = 0;
    for &k in &keep {
        moved.push(k.then_some(n));
        n += usize::from(k);
    }
    let mut k = keep.iter();
    t.folder.entries.retain(|_| *k.next().unwrap_or(&true));
    let mut k = keep.iter();
    t.selected.retain(|_| *k.next().unwrap_or(&true));
    t.focus = t.focus.and_then(|i| moved.get(i).copied().flatten());
    t.anchor = t.anchor.and_then(|i| moved.get(i).copied().flatten());
}

/// No search results (yet).
fn clear_results(t: &mut Tab) {
    let_go(Folder { entries: std::mem::take(&mut t.folder.entries), ..Default::default() });
    t.selected.clear();
    (t.focus, t.anchor) = (None, None);
    t.rebuild_view();
    t.scroll = 0.0;
}

/// Shows the items a folder still being read has so far. What is to be selected in it (a file
/// from "Show in folder", a new item) waits for the whole folder.
fn take_early(t: &mut Tab, mut folder: Folder, row_h: f32) {
    folder.early = true;
    if t.folder.early && t.folder.path == folder.path {
        merge_listing(t, folder, &[], row_h);
        return;
    }
    let waits = (t.select_after_load.take(), t.pending_select.take(), t.appear.take());
    apply_listing(t, folder);
    (t.select_after_load, t.pending_select, t.appear) = waits;
}

/// From this many items on, a list that isn't shown any more is let go of on a thread of its own.
const LET_GO_FROM: usize = 5_000;

/// Lets go of a list that isn't shown any more. (Giving back the memory of 100,000 items one by
/// one takes a while: the window doesn't wait for it.)
fn let_go(old: Folder) {
    if old.entries.len() >= LET_GO_FROM {
        shell::background("old list", move || drop(old));
    }
}

/// The items to find again in a new listing by their keys (lower case, `Entry::key`), and where
/// they are in it. Only they are looked up, so with nothing to find the listing isn't gone through -
/// and never once per item: with 10,000 files selected of 10,000 that would freeze the window for
/// seconds.
struct Wanted<'a>(HashMap<&'a str, Option<usize>>);

impl<'a> Wanted<'a> {
    fn new(keys: impl IntoIterator<Item = &'a str>) -> Wanted<'a> {
        Wanted(keys.into_iter().map(|k| (k, None)).collect())
    }

    /// Item `i` goes by `key` too. (`last`: it takes the place of one before it that does.)
    fn see(&mut self, key: &str, i: usize, last: bool) {
        if let Some(at) = self.0.get_mut(key).filter(|at| last || at.is_none()) {
            *at = Some(i);
        }
    }

    fn at(&self, key: &str) -> Option<usize> {
        self.0.get(key).copied().flatten()
    }
}

/// Puts a freshly read folder into its tab, keeping selection and scroll on a refresh.
pub(crate) fn apply_listing(t: &mut Tab, folder: Folder) {
    let refresh = folder.path == t.folder.path && !t.folder.entries.is_empty();
    // A file to select (Show in folder, a file from outside) takes the place of what was selected:
    // only that file is selected, not it and the ones before.
    let keep_old = refresh && t.select_after_load.is_none();
    // Found again by their key (`Entry::key`): the name - or, in the Recycle Bin, where each item is
    // kept, since it can hold several items of the same name.
    let keep: Vec<String> = if keep_old { t.selected_entries().iter().map(|&i| t.folder.entries[i].key()).collect() } else { Vec::new() };
    let focus_name = t.focus.filter(|_| keep_old).and_then(|i| t.folder.entries.get(i)).map(|e| e.key());
    if folder.path != t.folder.path {
        crate::preview::thumbs::folder_opened(); // (someone is waiting for its pictures)
        t.tree.clear(); // another folder: nothing in it is open in the tree yet
        t.column_now = false; // a column picked for now was for the folder it left
        // Another folder: the view the rules give it, or the tab's own.
        let view = t.view_for(&folder.path);
        let px = t.icon_px_for(&folder.path, view);
        // And its Group by (rebuild_view below shows it).
        t.group_by = t.group_for(&folder.path);
        if t.view_mode != view || t.icon_px != px {
            t.view_mode = view;
            t.icon_px = px;
            t.lines = None; // (a step means something else in another view)
        }
    }
    let_go(std::mem::replace(&mut t.folder, folder));
    t.sizes_asked = false;
    // The folders open in the tree view: their items come after the folder's own again.
    tree::graft_entries(&mut t.tree, &mut t.folder);
    t.selected = vec![false; t.folder.entries.len()];
    t.focus = None;
    t.anchor = None;
    if !refresh {
        t.scroll = 0.0;
    }
    t.rebuild_sorted();
    // What is to be found in the new listing: by name, or by where it really is (a drive's root).
    let names = t.select_after_load.take();
    let lower = names.as_ref().map(|n| n.to_lowercase()).unwrap_or_default();
    let chosen = names.iter().flat_map(|_| std::iter::once(lower.as_str()).chain(lower.split(crate::life::SELECT_SEP)));
    let mut wanted = Wanted::new(keep.iter().chain(&focus_name).map(String::as_str).chain(chosen));
    if !wanted.0.is_empty() {
        for (i, e) in t.folder.entries.iter().enumerate() {
            // (In the tree view an item of an open folder goes by its path only: one of the folder's
            // own that is gone isn't mistaken for it.)
            if e.target().is_none() || !t.tree.is_open() {
                wanted.see(&e.lower, i, false);
            }
            if let Some(target) = e.target() {
                wanted.see(&target.to_lowercase(), i, false);
            }
        }
    }
    let find = |name: &str| wanted.at(name).or_else(|| wanted.at(&name.to_lowercase()));
    for name in &keep {
        if let Some(i) = find(name) {
            t.selected[i] = true;
        }
    }
    if let Some(name) = &focus_name {
        t.focus = find(name);
        t.anchor = t.focus;
    }
    if let Some(names) = &names {
        // (Several, from "Show in folder" for several files: each is selected, the first focused.)
        let mut first = true;
        // (A whole name that is there is one name, "|" and all: an item in a zip made elsewhere.)
        let several: Vec<&str> = if find(names).is_some() { vec![names.as_str()] } else { names.split(crate::life::SELECT_SEP).collect() };
        for name in several {
            if let Some(i) = find(name) {
                t.selected[i] = true;
                if first {
                    t.focus = Some(i);
                    t.anchor = Some(i);
                    t.reveal_focus = true;
                    first = false;
                }
            }
        }
    }
    // After a paste, rename or delete: the new items (app/files.rs).
    files::select_pending(t);
    files::rename_appeared(t);
}

/// Puts a fresh read of the folder a tab already shows into it (the folder changed, or the tab
/// wasn't watched while in the background), so that nothing jumps:
/// - the selection, the cursor, the Shift-anchor and the row at the top of the list stay on the
///   same items, found again by name - or by their new name when they were renamed (`renamed`:
///   old, new, lower case);
/// - new items appear in their sorted place, deleted ones vanish;
/// - the filter, the sort and the scroll position stay.
///
/// Returns false when nothing in the list changed (only the free space, say). `row_h`: the list's
/// row height (the "Size" setting).
fn merge_listing(t: &mut Tab, mut folder: Folder, renamed: &[(String, String)], row_h: f32) -> bool {
    // (Only the folder's own items count: the tree view's open folders have watches of their own.)
    let same = if t.tree.is_open() { tree::same_own_listing(&t.folder, &folder) } else { same_listing(&t.folder, &folder) };
    if same {
        t.folder.space = folder.space.take();
        t.folder.read_ms = folder.read_ms;
        t.folder.visit = folder.visit.take();
        let_go(folder);
        return false;
    }
    // What to find again: drives by their root ("e:\" keeps its place when the stick's label
    // changes), everything else by its name.
    let key = |e: &Entry| e.target().map_or_else(|| e.lower.to_string(), str::to_lowercase);
    let key_of = |i: usize| t.folder.entries.get(i).map(key);
    let selected: Vec<String> = t.selected_entries().into_iter().filter_map(key_of).collect();
    let focus = t.focus.and_then(key_of);
    let anchor = t.anchor.and_then(key_of);
    // The row at the top: it stays where it is on screen, even if items came or went above it.
    // (At the very top the list stays at the top, so new items there show.) In the icon and List
    // views a step holds several items (a row of tiles, a column of names): `Tab::lines`.
    let (row_h, per_line) = t.lines.filter(|(h, n)| *h > 0.0 && *n > 0).unwrap_or((row_h, 1));
    let top_line = (t.scroll / row_h).floor().max(0.0) as usize;
    let offset = t.scroll - top_line as f32 * row_h;
    let top = if t.scroll > 0.0 { t.index_at(top_line * per_line).and_then(key_of) } else { None };

    let_go(std::mem::replace(&mut t.folder, folder));
    t.sizes_asked = false;
    tree::graft_entries(&mut t.tree, &mut t.folder);
    t.selected = vec![false; t.folder.entries.len()];
    t.focus = None;
    t.anchor = None;
    t.rebuild_sorted();

    let old = || selected.iter().chain(&focus).chain(&anchor).chain(&top).map(String::as_str);
    if old().next().is_none() {
        return true; // nothing to find again
    }
    let mut wanted = Wanted::new(old().chain(renamed.iter().map(|(_, new)| new.as_str())));
    for (i, e) in t.folder.entries.iter().enumerate() {
        match e.target() {
            None => wanted.see(&e.lower, i, true),
            Some(target) => wanted.see(&target.to_lowercase(), i, true),
        }
    }
    let find = |name: &str| -> Option<usize> {
        // The name itself, or else where renames took it (a -> b -> c), never round in circles.
        let mut name = name;
        for _ in 0..=renamed.len().min(64) {
            if let Some(i) = wanted.at(name) {
                return Some(i);
            }
            name = renamed.iter().rev().find(|(old, _)| old == name).map(|(_, new)| new.as_str())?;
        }
        None
    };
    for name in &selected {
        if let Some(i) = find(name).filter(|&i| t.row_of(i).is_some()) {
            t.selected[i] = true;
        }
    }
    t.focus = focus.as_deref().and_then(find);
    t.anchor = anchor.as_deref().and_then(find).or(t.focus);
    if let Some(row) = top.as_deref().and_then(find).and_then(|i| t.row_of(i)) {
        t.scroll = (row / per_line) as f32 * row_h + offset;
    }
    true
}

/// Whether two reads of a folder list the same things, in the same order.
fn same_listing(a: &Folder, b: &Folder) -> bool {
    a.error == b.error && a.entries.len() == b.entries.len() && a.entries.iter().zip(&b.entries).all(|(x, y)| same_entry(x, y))
}

/// Whether two reads found an item the same.
fn same_entry(x: &Entry, y: &Entry) -> bool {
    // (A folder's size is Glint's own sum, not something the read finds: foldersize.rs.)
    x.name == y.name && x.kind == y.kind && (x.size == y.size || x.kind == folder::EntryKind::Folder) && x.modified == y.modified && x.attributes == y.attributes && x.free() == y.free() && x.target() == y.target()
}

/// `path` after the folder `from` became `to`: itself, or anything inside it. None if it isn't
/// affected. (Windows paths: case doesn't matter.)
pub(crate) fn moved_path(path: &str, from: &str, to: &str) -> Option<String> {
    if from.is_empty() || path.len() < from.len() || !path.is_char_boundary(from.len()) {
        return None;
    }
    let (head, rest) = path.split_at(from.len());
    let inside = rest.is_empty() || rest.starts_with('\\') || from.ends_with('\\');
    (inside && head.to_lowercase() == from.to_lowercase()).then(|| format!("{to}{rest}"))
}

/// The entries of a by-folder map (keys as `folder_key` makes them) for `from` and the folders in
/// it, put under `to`. One already there for the new path is replaced.
fn moved_keys<V>(map: &Mutex<std::collections::BTreeMap<String, V>>, from: &str, to: &str) {
    let Ok(mut m) = map.lock() else { return };
    let (from, to) = (folder_key(from), folder_key(to));
    let keys: Vec<String> = m.keys().filter(|k| moved_path(k, &from, &to).is_some()).cloned().collect();
    for k in keys {
        if let (Some(v), Some(new)) = (m.remove(&k), moved_path(&k, &from, &to)) {
            m.insert(folder_key(&new), v);
        }
    }
}

/// The local day of `clock` (days since 1601).
fn local_day(clock: &sortrecipe::Clock) -> i64 {
    (clock.now as i64 + clock.offset).div_euclid(DAY_100NS)
}

/// A day in FILETIME steps (100 ns).
const DAY_100NS: i64 = 864_000_000_000;

/// Milliseconds from `clock` until a moment after the next local midnight.
fn ms_until_next_day(clock: &sortrecipe::Clock) -> u32 {
    let local = clock.now as i64 + clock.offset;
    let left = (local.div_euclid(DAY_100NS) + 1) * DAY_100NS - local;
    (left / 10_000 + 1000).clamp(1000, u32::MAX as i64) as u32
}

/// Wakes the window: there is news in a channel (safe from any thread; a stale handle just fails).
pub(crate) fn wake(hwnd: &AtomicIsize) {
    let h = hwnd.load(Ordering::SeqCst);
    if h != 0 {
        // SAFETY: posting to a window handle is safe even if the window is gone (the call just fails).
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), WM_APP_LOADED, WPARAM(0), LPARAM(0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folder::EntryKind;

    /// With Subfolders on: typing more of a word only filters what the search finds, typing less
    /// brings the wider results back, and anything else goes through the disk again.
    #[test]
    fn typing_more_of_a_word_doesnt_search_again() {
        let dir = std::env::temp_dir().join(format!("glint-app-test-narrow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        for f in ["report a.txt", "replay.txt", "other.txt", "sub\\report b.txt", "sub\\rest.txt"] {
            std::fs::write(dir.join(f), "x").unwrap();
        }
        let mut a = AppState::for_tests(Settings::default());
        a.hidden = true; // (no folder watch in a test)
        a.subfolders = true;
        let path = dir.to_string_lossy().into_owned();
        a.tabs[0].path = path.clone();
        apply_listing(&mut a.tabs[0], folder::read(&path));
        fn found(a: &AppState) -> Vec<String> {
            let mut names: Vec<String> = a.tab().view.iter().map(|&i| a.tab().folder.entries[i as usize].name.to_string()).collect();
            names.sort();
            names
        }
        let search = |a: &AppState| a.tab().search.as_ref().map(|s| (s.generation, s.query.clone(), s.walked.clone())).unwrap();
        let wait = |a: &mut AppState, what: &str| {
            for _ in 0..1000 {
                a.receive();
                if a.tab().search.as_ref().is_some_and(|s| s.done) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("{what} didn't end in time");
        };
        a.set_filter("r".into());
        let first = search(&a).0;
        // (At once, so the first one is still waiting for the typing to pause.)
        a.set_filter("rep".into());
        let (walk, _, walked) = search(&a);
        assert!(walk != first && walked == "rep", "started over");
        wait(&mut a, "the search");
        assert_eq!(found(&a), ["replay.txt", "report a.txt", "report b.txt"]);
        for (typed, names) in [
            ("repo", vec!["report a.txt", "report b.txt"]),
            ("report B", vec!["report b.txt"]),
            ("report bz", vec![]),
            ("repl", vec!["replay.txt"]),
            ("rep", vec!["replay.txt", "report a.txt", "report b.txt"]),
        ] {
            a.set_filter(typed.into());
            assert_eq!(search(&a), (walk, typed.to_string(), "rep".to_string()), "{typed}: filtered only");
            assert_eq!(found(&a), names, "{typed}");
            assert_eq!(a.tab().selected_entries().is_empty(), names.is_empty(), "{typed}: something to act on");
        }
        // Wider than what was searched for: searched again.
        a.set_filter("re".into());
        let wider = search(&a);
        assert!(wider.0 != walk && wider.2 == "re");
        wait(&mut a, "the wider search");
        assert_eq!(found(&a), ["replay.txt", "report a.txt", "report b.txt", "rest.txt"]);
        // A pattern isn't a word.
        a.set_filter("rep*.txt".into());
        assert_ne!(search(&a).0, wider.0);
        wait(&mut a, "the search for a pattern");
        assert_eq!(found(&a).len(), 3);
        // Narrowed while the search still runs, and then that one stops at the most it shows: what is
        // typed now is searched for on its own.
        a.set_filter("re".into());
        wait(&mut a, "the search once more");
        let id = a.tab().id;
        let (generation, ..) = search(&a);
        a.tab_mut().search.as_mut().unwrap().done = false;
        a.set_filter("rest".into());
        assert_eq!(search(&a), (generation, "rest".into(), "re".into()));
        let batch = search::Batch { done: true, capped: true, ..Default::default() };
        a.tx.send(Loaded::Search { tab_id: id, generation, batch }).unwrap();
        a.receive();
        let last = search(&a);
        assert!(last.0 != generation && last.2 == "rest", "{last:?}");
        wait(&mut a, "the last search");
        assert_eq!(found(&a), ["rest.txt"]);
        drop(a);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The search bar and a folder sorted while it was read show what sorting from the start would.
    #[test]
    fn the_kept_order_gives_the_same_list() {
        let names: Vec<String> = (0..3_000u32).map(|i| format!("{} {}.txt", ["Alfa", "beta", "\u{c5}l"][i as usize % 3], i.wrapping_mul(997) % 3_001)).collect();
        let entries: Vec<Entry> = names.iter().enumerate().map(|(i, n)| Entry { size: i as u64 % 5, attributes: if i % 11 == 0 { 2 } else { 0 }, ..file(n) }).collect();
        for key in [SortKey::Name, SortKey::Size] {
            let mut t = Tab::new(1, "C:\\t".into());
            (t.sort, t.descending) = (key, true);
            let mut read = Folder { path: "C:\\t".into(), entries: entries.clone(), ..Default::default() };
            read.order = folder::Order::new(&read.entries, t.sort_ahead().unwrap());
            apply_listing(&mut t, read);
            assert!(t.folder.order.is_some(), "used as it came");
            let mut plain = Tab::new(2, "C:\\t".into());
            (plain.sort, plain.descending) = (key, true);
            apply_listing(&mut plain, Folder { path: "C:\\t".into(), entries: entries.clone(), ..Default::default() });
            assert!(t.view == plain.view && t.pos == plain.pos && t.visible_total == plain.visible_total);
            for typed in ["a", "al", "alfa 1", "", "zzz", "\u{e5}l", "size:>2", ""] {
                (t.filter, plain.filter) = (typed.into(), typed.into());
                t.rebuild_sorted();
                plain.rebuild_view();
                assert!(t.view == plain.view && t.pos == plain.pos && t.visible_total == plain.visible_total, "{key:?} {typed:?}");
            }
            // Sorted another way, or changed: the kept order isn't used.
            t.descending = false;
            plain.descending = false;
            t.rebuild_sorted();
            plain.rebuild_view();
            assert!(t.view == plain.view);
            t.folder.entries[5] = Entry { size: 99, ..file("zz last.txt") };
            plain.folder.entries[5] = t.folder.entries[5].clone();
            t.rebuild_view();
            plain.rebuild_view();
            assert!(t.view == plain.view && t.folder.order.is_none());
        }
    }

    /// A big folder that changes: the same with nothing to find again as with much, and long lists
    /// that are let go of on another thread change nothing.
    #[test]
    fn a_big_folder_that_changes_keeps_its_place() {
        let names: Vec<String> = (0..6_000).map(|i| format!("f{i}.txt")).collect();
        let all = |more: &[&str]| listing(&names.iter().map(String::as_str).chain(more.iter().copied()).collect::<Vec<_>>());
        let mut t = Tab::new(1, "C:\\x".into());
        apply_listing(&mut t, all(&[]));
        assert!(merge_listing(&mut t, all(&["a.txt"]), &[], 20.0));
        assert!(t.view.len() == 6_001 && t.selected_entries().is_empty() && t.focus.is_none() && t.anchor.is_none() && t.scroll == 0.0);
        // Scrolled, nothing selected: the row at the top stays there as one comes above it.
        t.scroll = 100.0 * 20.0 + 5.0;
        let at_top = t.entry_at(100).unwrap().name.clone();
        assert!(merge_listing(&mut t, all(&["a.txt", "b.txt"]), &[], 20.0));
        assert_eq!((t.scroll, t.entry_at(101).unwrap().name.clone()), (101.0 * 20.0 + 5.0, at_top));
        // Everything selected: everything that is still there stays so, and the cursor too.
        t.select_all();
        t.focus = t.index_at(5_000);
        let on = t.entry_at(5_000).unwrap().name.clone();
        assert!(merge_listing(&mut t, all(&["b.txt", "c.txt"]), &[], 20.0));
        assert_eq!(t.selected_entries().len(), 6_001, "c.txt is new");
        assert_eq!(t.focus.map(|i| t.folder.entries[i].name.clone()), Some(on.clone()));
        apply_listing(&mut t, all(&["c.txt", "D.txt"]));
        assert_eq!(t.selected_entries().len(), 6_000, "F5: b.txt is gone, and D.txt new");
        assert_eq!(t.focus.map(|i| t.folder.entries[i].name.clone()), Some(on));
        t.select_after_load = Some("d.TXT|f7.txt".into());
        apply_listing(&mut t, all(&["c.txt", "D.txt"]));
        assert_eq!(t.selected_entries().iter().map(|&i| &*t.folder.entries[i].name).collect::<Vec<_>>(), ["D.txt", "f7.txt"]);
    }

    /// A folder still being read shows its first items; the rest joins them and nothing jumps.
    #[test]
    fn first_items_stay_put_when_the_rest_comes() {
        let part = |names: &[&str]| Folder { path: "C:\\t".into(), entries: names.iter().map(|n| file(n)).collect(), ..Default::default() };
        let mut t = Tab::new(1, "C:\\t".into());
        t.select_after_load = Some("c.txt".into());
        take_early(&mut t, part(&["d.txt", "b.txt"]), 20.0);
        assert!(t.folder.early && t.view.len() == 2 && t.select_after_load.is_some(), "what is to be selected waits");
        t.select_after_load = None;
        t.select_only_row(1);
        take_early(&mut t, part(&["d.txt", "b.txt", "a.txt"]), 20.0);
        assert!(t.folder.early);
        assert_eq!(t.focus.map(|i| t.folder.entries[i].name.to_string()).as_deref(), Some("d.txt"));
        merge_listing(&mut t, part(&["d.txt", "b.txt", "a.txt", "c.txt"]), &[], 20.0);
        assert!(!t.folder.early && t.view.len() == 4);
        assert_eq!(t.selected_entries().len(), 1);
        assert_eq!(t.focus.map(|i| t.folder.entries[i].name.to_string()).as_deref(), Some("d.txt"));
    }

    /// How long a big folder takes to read, sort, sort again by a click on each column and merge
    /// again after a change, and the memory its list takes. Only when asked for: GLINT_OPEN_DIR is a
    /// folder for the made-up files (they go in a new folder in it, which is taken away again),
    /// GLINT_OPEN_FILES how many (100,000 if not set).
    #[test]
    #[ignore]
    fn opening_speed_check() {
        let place = std::env::var("GLINT_OPEN_DIR").expect("GLINT_OPEN_DIR isn't set");
        let many: usize = std::env::var("GLINT_OPEN_FILES").map_or(100_000, |n| n.trim().parse().unwrap());
        let dir = std::path::Path::new(&place).join(format!("glint-opening-{}", std::process::id()));
        std::fs::create_dir(&dir).expect("a new folder in GLINT_OPEN_DIR");
        // Taken away whatever happens below.
        struct Gone(std::path::PathBuf);
        impl Drop for Gone {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _gone = Gone(dir.clone());
        let name = |i: usize| match i % 5 {
            0 => format!("IMG_{i:06}.JPG"),
            1 => format!("invoice {} ({}).pdf", i.wrapping_mul(7919) % many, i % 7),
            2 => format!("Report {} final.docx", i.wrapping_mul(104_729) % many),
            3 => format!("\u{e5}rsm\u{f8}te {i}.txt"),
            _ => format!("track{:03} - song {i}.mp3", i % 400),
        };
        for i in 0..many {
            std::fs::write(dir.join(name(i)), &b"0123456789"[..i % 10]).unwrap();
        }
        let path = dir.to_string_lossy().into_owned();
        let ms = |t: Instant| t.elapsed().as_secs_f64() * 1000.0;
        // What the program's heap holds now, in bytes.
        let heap = || {
            use windows::Win32::System::Memory::{GetProcessHeap, HeapSummary, HEAP_SUMMARY};
            let mut s = HEAP_SUMMARY { cb: std::mem::size_of::<HEAP_SUMMARY>() as u32, ..Default::default() };
            // SAFETY: this process's own heap; `s` is a valid out-value that says its size.
            unsafe {
                let _ = HeapSummary(GetProcessHeap().unwrap(), 0, &mut s);
            }
            s.cbAllocated
        };
        let by = |key: SortKey| folder::Sorting { key, descending: false, folders_first: true };
        eprintln!("{many} files, {} bytes for each entry itself", std::mem::size_of::<Entry>());
        for round in 1..=3 {
            let before = heap();
            let t = Instant::now();
            let read = folder::read(&path);
            let took = ms(t);
            assert_eq!(read.entries.len(), many);
            eprintln!("round {round}: read {took:.1} ms, {} heap bytes for each entry", heap().saturating_sub(before) / many);
            for key in [SortKey::Name, SortKey::Date] {
                // (On a thread of its own, as the thread that reads a folder does.)
                let took = std::thread::scope(|s| s.spawn(|| {
                    let t = Instant::now();
                    assert_eq!(folder::Order::new(&read.entries, by(key)).unwrap().rows.len(), many);
                    ms(t)
                }).join().unwrap());
                eprintln!("round {round}: sorted by {key:?} while reading {took:.1} ms");
            }
        }
        // As a tab has it.
        let mut t = Tab::new(1, path.clone());
        let start = Instant::now();
        let read = std::thread::scope(|s| s.spawn(|| folder::read_sorted(&path, Some(by(SortKey::Name)), None)).join().unwrap());
        let ready = ms(start);
        let start = Instant::now();
        apply_listing(&mut t, read);
        eprintln!("opened: read and sorted {ready:.1} ms, put in the tab {:.1} ms", ms(start));
        let before = heap();
        for round in 1..=3 {
            for key in [SortKey::Size, SortKey::Date, SortKey::Type, SortKey::Created, SortKey::Name] {
                for descending in [false, true] {
                    let start = Instant::now();
                    t.set_sort(key, descending);
                    eprintln!("click {round}: {key:?}{} {:.1} ms", if descending { " the other way" } else { "" }, ms(start));
                }
            }
        }
        eprintln!("kept after those clicks: {} KB more", heap().saturating_sub(before) / 1024);
        t.set_sort(SortKey::Name, false);
        // One file more each time, with nothing selected, then with a row selected and the list scrolled.
        for round in 0..6 {
            std::fs::write(dir.join(format!("new file {round}.txt")), b"new").unwrap();
            let read = std::thread::scope(|s| s.spawn(|| folder::read_sorted(&path, Some(by(SortKey::Name)), None)).join().unwrap());
            let what = if round < 3 { "nothing selected" } else { "one selected, scrolled" };
            if round == 3 {
                t.select_only_row(many / 2);
                t.scroll = 5000.0;
            }
            let start = Instant::now();
            assert!(merge_listing(&mut t, read, &[], 20.0));
            eprintln!("a changed folder merged in, {what}: {:.1} ms", ms(start));
            assert_eq!((t.view.len(), t.selected_entries().len()), (many + round + 1, usize::from(round >= 3)));
        }
    }

    fn file(name: &str) -> Entry {
        Entry {
            name: name.into(),
            lower: name.to_lowercase().into(),
            kind: EntryKind::File,
            size: 1,
            modified: 0,
            created: 0,
            attributes: 0,
            about: folder::FileType::new(folder::extension(name), Arc::from("File")),
            rare: None,
        }
    }

    /// Results that come in one batch after another are in the order they'd have all at once, and so
    /// is every sort of them, also once some of them left.
    #[test]
    fn results_that_come_bit_by_bit_are_in_order() {
        let entry = |i: usize| result(&format!("C:\\x\\{}\\{} {}.txt", ["b", "a", "c10", "c9"][i % 4], ["Bild", "bild", "\u{e5}l"][i % 3], i.wrapping_mul(7919) % 700));
        let mut t = Tab::new(1, "C:\\x".into());
        t.folder.path = "C:\\x".into();
        t.search = Some(search::test_search("C:\\x"));
        let check = |t: &mut Tab, what: &str| {
            for (key, descending) in [(SortKey::Folder, false), (SortKey::Name, true), (SortKey::Size, false), (SortKey::Name, false)] {
                t.set_sort(key, descending);
                let quick = t.view.clone();
                t.rebuild_view();
                assert_eq!(t.view, quick, "{what}: {key:?} {descending}");
            }
        };
        for n in 0..6 {
            take_results(&mut t, search::Batch { entries: (n * 300..(n + 1) * 300).map(entry).collect(), done: n == 5, ..Default::default() });
            let quick = t.view.clone();
            assert_eq!(quick.len(), (n + 1) * 300);
            t.rebuild_view();
            assert_eq!(t.view, quick, "batch {n}");
            if n == 3 {
                check(&mut t, "while more come");
            }
        }
        check(&mut t, "done");
        if let Some(s) = t.search.as_mut() {
            s.done = false;
        }
        let gone: Vec<String> = t.folder.entries.iter().step_by(5).filter_map(|e| e.target().map(str::to_string)).collect();
        let grown = Entry { size: 99, ..entry(1) };
        take_results(&mut t, search::Batch { entries: (1_800..1_900).map(entry).collect(), changed: vec![grown], gone, ..Default::default() });
        let quick = t.view.clone();
        t.rebuild_view();
        assert_eq!(t.view, quick, "some gone, some new, one changed");
        check(&mut t, "after some left");
    }

    fn listing(names: &[&str]) -> Folder {
        Folder { path: "C:\\x".into(), entries: names.iter().map(|n| file(n)).collect(), ..Default::default() }
    }

    /// Network, the computers on it and a tag's page have names and steps of their own, and Up goes
    /// from a shared folder to its computer (which is selected in Network then).
    #[test]
    fn network_and_a_tags_page_are_named_and_lead_up() {
        let mut app = AppState::for_tests(Settings::default());
        let steps = |app: &AppState, p: &str| app.path_steps(p).into_iter().map(|(name, _)| name).collect::<Vec<_>>();
        assert_eq!(steps(&app, "\\\\NAS\\Photos\\2026"), ["This PC", "Network", "NAS", "Photos", "2026"]);
        assert_eq!(steps(&app, extraplaces::NETWORK), ["This PC", "Network"]);
        assert_eq!(steps(&app, "glint:tag:red"), ["Tag: Red"]);
        assert_eq!(steps(&app, "\\\\wsl.localhost\\Ubuntu"), ["This PC", "Linux", "Ubuntu"]);
        assert_eq!(child_name(extraplaces::NETWORK, "\\\\NAS").as_deref(), Some("\\\\NAS"));
        assert_eq!(child_name("\\\\NAS", "\\\\NAS\\Photos").as_deref(), Some("Photos"));
        assert_eq!(app.display_name("glint:tag:purple"), "Tag: Purple");
        // Neither is searched below, nor has it a path to copy.
        app.tabs[0].path = "glint:tag:red".into();
        app.tabs[0].folder.path = "glint:tag:red".into();
        app.toggle_subfolders();
        assert!(!app.subfolders);
        app.copy_paths();
        assert_eq!(app.note(), Some("This page has no path to copy."));
    }

    /// A tag's page can be sorted by where its items are, as search results can; another folder can't.
    #[test]
    fn a_tags_page_sorts_by_location() {
        let mut t = Tab::new(1, "glint:tag:red".into());
        let entries = ["D:\\b\\1.txt", "C:\\z\\2.txt", "C:\\a\\3.txt"].iter().map(|p| Entry { rare: folder::Rare::at(p.to_string()), ..file(folder::file_name(p)) }).collect::<Vec<_>>();
        apply_listing(&mut t, Folder { path: "glint:tag:red".into(), entries, ..Default::default() });
        t.set_sort(SortKey::Folder, false);
        let names = |t: &Tab| t.view.iter().map(|&i| t.folder.entries[i as usize].name.to_string()).collect::<Vec<_>>();
        assert_eq!(names(&t), ["3.txt", "2.txt", "1.txt"]);
        apply_listing(&mut t, listing(&["a.txt"]));
        assert_eq!(t.sort, SortKey::Name);
    }

    /// Group by is offered only where groups show; a pick anywhere else changes nothing.
    #[test]
    fn group_by_only_where_groups_show() {
        let mut app = AppState::for_tests(Settings::default());
        let t = &mut app.tabs[0];
        for (path, offered) in [("", false), (recent::LOCATION, false), (extraplaces::NETWORK, false), ("\\\\nas", false), ("glint:tag:red", true), ("C:\\x", true), (crate::fileops::recycle::LOCATION, true)] {
            t.path = path.into();
            t.folder.path = path.into();
            t.view_mode = ViewMode::Details;
            assert_eq!(t.can_group(), offered, "{path:?}");
        }
        t.path = "C:\\x".into();
        t.folder.path = "C:\\x".into();
        for (view, offered) in [(ViewMode::List, false), (ViewMode::Tree, false), (ViewMode::Large, true)] {
            t.view_mode = view;
            assert_eq!(t.can_group(), offered, "{view:?}");
        }
        t.view_mode = ViewMode::List;
        t.set_group(GroupBy::Type);
        assert!(t.group_by.is_none());
        assert_eq!(t.group_for("C:\\x"), GroupBy::None);
        t.view_mode = ViewMode::Details;
        t.set_group(GroupBy::Type);
        assert_eq!(t.group_by, GroupBy::Type);
    }

    /// A click on a listed folder goes there without asking the disk how it spells it: the listing
    /// says so already. A typed path, and one from a page that only remembers it, are looked up.
    #[test]
    fn a_click_on_a_listed_folder_asks_the_disk_nothing() {
        let dir = std::env::temp_dir().join(format!("glint-listed-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Photos")).unwrap();
        let d = dir.to_string_lossy().into_owned();
        // (A listing that spells it another way than the disk shows which of the two is used.)
        let (listed, real) = (format!("{d}\\PHOTOS"), folder::real_case(&format!("{d}\\PHOTOS")));
        assert_ne!(listed, real);
        let mut a = AppState::for_tests(Settings::default());
        let show = |a: &mut AppState, place: &str, e: Entry| {
            let t = &mut a.tabs[0];
            t.path = place.into();
            t.loading = None;
            apply_listing(t, Folder { path: place.into(), entries: vec![e], ..Default::default() });
        };
        let photos = |target: Option<String>| Entry { kind: EntryKind::Folder, rare: target.and_then(folder::Rare::at), ..file("PHOTOS") };
        show(&mut a, &d, photos(None));
        a.open_entry(0);
        assert_eq!((a.tab().path.as_str(), a.tab().back.last()), (listed.as_str(), Some(&d)), "as listed");
        assert!(a.tab().loading.is_some());
        // Typed, and from Home. (Tried again: a busy PC may not answer in time, and then it's as typed.)
        let looked_up = |a: &mut AppState, go: &dyn Fn(&mut AppState)| {
            (0..50).any(|_| {
                std::thread::sleep(Duration::from_millis(20));
                go(a);
                a.tab().path == real
            })
        };
        assert!(looked_up(&mut a, &|a| {
            show(a, &d, photos(None));
            a.navigate("photos");
        }));
        assert!(looked_up(&mut a, &|a| {
            show(a, recent::LOCATION, photos(Some(listed.clone())));
            a.open_entry(0);
        }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Last seen files that come after a server's first rows (it went away on the way) take their
    /// place, marked as what they are.
    #[test]
    fn last_seen_files_take_the_place_of_first_rows() {
        let mut app = AppState::for_tests(Settings::default());
        let path = "\\\\nas\\shared";
        let of = |names: &[&str], last_seen| Folder { path: path.into(), entries: names.iter().map(|n| file(n)).collect(), last_seen, ..Default::default() };
        let t = &mut app.tabs[0];
        t.path = path.into();
        t.loading = Some(Pending { generation: 77, started: Instant::now() });
        let tab_id = t.id;
        app.tx.send(Loaded::Early { tab_id, generation: 77, folder: of(&["a.txt"], None) }).unwrap();
        assert!(app.receive());
        assert!(app.tabs[0].folder.early && app.tabs[0].view.len() == 1);
        app.tx.send(Loaded::Folder { tab_id, generation: 77, folder: of(&["a.txt", "b.txt"], Some(5)), finished: Instant::now() }).unwrap();
        assert!(app.receive());
        let t = &app.tabs[0];
        assert!(!t.folder.early && t.folder.last_seen == Some(5) && t.view.len() == 2 && t.loading.is_none());
    }

    /// The last seen files of a slow server give way to its real answer, an error too.
    #[test]
    fn a_late_error_replaces_last_seen_files() {
        let mut app = AppState::for_tests(Settings::default());
        let path = "\\\\nas\\shared";
        app.tabs[0].path = path.into();
        apply_listing(&mut app.tabs[0], Folder { path: path.into(), entries: vec![file("old.txt")], last_seen: Some(1), error: Some(folder::NETWORK_GONE.into()), ..Default::default() });
        let id = app.tabs[0].id;
        app.tx.send(Loaded::Reached { tab_id: id, folder: Folder { path: path.into(), error: Some("Access is denied.".into()), ..Default::default() } }).unwrap();
        assert!(app.receive());
        assert_eq!(app.tabs[0].folder.error.as_deref(), Some("Access is denied."));
        assert!(app.tabs[0].folder.entries.is_empty() && app.tabs[0].folder.last_seen.is_none());
    }

    /// A folder renamed in Glint is told to the Folder rules editor, whose own copy of the rules
    /// must follow it too (or its next change would put the old path back).
    #[test]
    fn renames_are_kept_for_the_rules_editor() {
        let mut app = AppState::for_tests(Settings { sort_recipe: Some("in C:\\r\\Old (\n-z_to_a\n)".into()), ..Default::default() });
        app.rules_editor_opened();
        app.folder_moved("C:\\r\\Old", "C:\\r\\New");
        assert_eq!(app.rules_moved, vec![("C:\\r\\Old".to_string(), "C:\\r\\New".to_string())]);
        assert!(app.settings.sort_recipe.as_deref().unwrap().contains("C:\\r\\New"));
    }

    /// With the Folder rules editor closed, renames aren't kept for it (the list grew with every
    /// rename for the whole session); closing it lets go of what it was kept.
    #[test]
    fn renames_arent_kept_while_the_rules_editor_is_closed() {
        let mut app = AppState::for_tests(Settings::default());
        for i in 0..5 {
            app.folder_moved(&format!("C:\\r\\A{i}"), &format!("C:\\r\\B{i}"));
        }
        assert!(app.rules_moved.is_empty());
        app.rules_editor_opened();
        app.folder_moved("C:\\r\\Old", "C:\\r\\New");
        assert_eq!(app.rules_moved.len(), 1);
        app.rules_editor_closed();
        assert!(app.rules_moved.is_empty());
    }

    /// A folder renamed in Glint takes its pin (and the pin's name), its Favorite, and the view,
    /// icon size and Group by picked in it (and in the folders inside it) along.
    #[test]
    fn pins_favorites_and_picks_follow_a_renamed_folder() {
        let mut app = AppState::for_tests(Settings {
            pinned: vec!["C:\\pins\\Alpha".into(), "C:\\other".into()],
            favorites: vec!["C:\\pins\\Alpha\\a.txt".into(), "C:\\pins\\Alphabet".into()],
            ..Default::default()
        });
        app.settings.pin_names.insert("C:\\pins\\Alpha".into(), "Work".into());
        app.folder_groups.lock().unwrap().insert("c:\\pins\\alpha".into(), GroupBy::Type);
        app.folder_views.lock().unwrap().insert("c:\\pins\\alpha\\inner".into(), ViewMode::Large);
        app.folder_sizes.lock().unwrap().insert("c:\\pins\\alphabet".into(), 64);
        app.tabs[0].folded_in = "C:\\pins\\Alpha".into();
        app.tabs[0].folder_groups = app.folder_groups.clone();
        app.folder_moved("C:\\pins\\Alpha", "C:\\pins\\Beta");
        assert_eq!(app.settings.pinned, vec!["C:\\pins\\Beta", "C:\\other"]);
        assert_eq!(app.pin_name("C:\\pins\\Beta"), "Work");
        assert_eq!(app.settings.favorites, vec!["C:\\pins\\Beta\\a.txt", "C:\\pins\\Alphabet"]);
        assert_eq!(app.folder_groups.lock().unwrap().iter().collect::<Vec<_>>(), vec![(&"c:\\pins\\beta".to_string(), &GroupBy::Type)]);
        assert!(app.folder_views.lock().unwrap().contains_key("c:\\pins\\beta\\inner"));
        assert!(app.folder_sizes.lock().unwrap().contains_key("c:\\pins\\alphabet"), "a folder whose name only starts the same stays");
        assert_eq!(app.tabs[0].folded_in, "C:\\pins\\Beta");
        assert_eq!(app.tabs[0].group_for("C:\\pins\\Beta"), GroupBy::Type);
        assert_eq!(app.tabs[0].group_for("C:\\pins\\Alpha"), GroupBy::None);
    }

    /// Group by picked while the next folder loads is for that folder, not the one still shown.
    #[test]
    fn group_by_picked_while_loading_goes_to_the_new_folder() {
        let mut app = AppState::for_tests(Settings::default());
        let t = &mut app.tabs[0];
        t.view_mode = ViewMode::Details;
        t.path = "C:\\Here".into();
        t.folder.path = "C:\\Here".into();
        t.path = "C:\\Slow".into();
        t.set_group(GroupBy::Date);
        assert_eq!(t.group_for("C:\\Slow"), GroupBy::Date);
        assert_eq!(t.group_for("C:\\Here"), GroupBy::None);
        assert!(t.group_by.is_none(), "the folder still shown isn't grouped");
        apply_listing(t, Folder { path: "C:\\Slow".into(), entries: vec![file("a.txt")], ..Default::default() });
        assert_eq!(t.group_by, GroupBy::Date);
    }

    /// After midnight the date groups are worked out again.
    #[test]
    fn date_groups_move_on_at_midnight() {
        let c = |now: u64| sortrecipe::Clock { now, offset: 0, zone: sortrecipe::Zone::Fixed };
        let day = DAY_100NS as u64;
        assert_eq!(local_day(&c(5 * day + day / 2)), 5);
        assert_eq!(ms_until_next_day(&c(5 * day + day / 2)), 12 * 3600 * 1000 + 1000);
        assert_eq!(ms_until_next_day(&c(6 * day - 10_000)), 1001, "a moment after midnight");
        let mut app = AppState::for_tests(Settings::default());
        assert!(!app.new_day(), "the same day");
        app.day_seen -= 1;
        assert!(app.new_day(), "yesterday's lists are grouped again");
        assert!(!app.new_day());
    }

    /// Disk space's page has its own layout: no Group by there.
    #[test]
    fn no_group_by_on_disk_space() {
        let mut app = AppState::for_tests(Settings::default());
        let t = &mut app.tabs[0];
        t.view_mode = ViewMode::Details;
        let page = crate::diskpage::diskspace::location("X:\\");
        t.path = page.clone();
        t.folder.path = page;
        assert!(!t.can_group());
        t.set_group(GroupBy::Type);
        assert!(t.folder_groups.lock().unwrap().is_empty());
    }

    #[test]
    fn cancel_after_a_wrong_password_takes_back_what_was_said() {
        let mut app = AppState::for_tests(Settings::default());
        let wrong = "Wrong password for \u{201c}a.7z\u{201d}.";
        app.tabs[0].folder.error = Some(wrong.to_string());
        app.say(wrong);
        let ask = crate::archive::Ask { archive: "C:\\a.7z".into(), name: "a.7z".into(), wrong: true };
        app.ask_password(ask, forms::Retry::Reload(app.tabs[0].id));
        assert!(app.form.is_some());
        assert!(app.form_answer(None));
        assert!(app.form.is_none());
        assert_eq!(app.note(), None);
        assert_eq!(app.tabs[0].folder.error.as_deref(), Some("\u{201c}a.7z\u{201d} has a password."));
        // Another note stays.
        app.say("Copied 3 items.");
        let ask = crate::archive::Ask { archive: "C:\\a.7z".into(), name: "a.7z".into(), wrong: true };
        app.ask_password(ask, forms::Retry::Reload(app.tabs[0].id));
        app.form_answer(None);
        assert_eq!(app.note(), Some("Copied 3 items."));
    }

    #[test]
    fn pinned_tabs_stay_at_the_left_and_only_close_from_their_menu() {
        let mut app = AppState::for_tests(Settings::default());
        let b = app.make_tab("C:\\b".into());
        app.tabs.push(b);
        let c = app.make_tab("C:\\c".into());
        app.tabs.push(c);
        // Pinning the last tab moves it to the left.
        app.run(Command::TogglePinTab(2));
        assert_eq!(app.tabs.iter().map(|t| t.path.as_str()).collect::<Vec<_>>(), vec!["C:\\c", "C:\\", "C:\\b"]);
        assert!(app.tabs[0].pinned);
        // ×, Ctrl+W and a middle-click leave it; "Close other tabs" too.
        app.run(Command::CloseTab(0));
        assert_eq!(app.tabs.len(), 3);
        app.run(Command::CloseOtherTabs(1));
        assert_eq!(app.tabs.iter().map(|t| t.path.as_str()).collect::<Vec<_>>(), vec!["C:\\c", "C:\\"]);
        // A new tab opened from the pinned one goes after the pinned tabs.
        app.active = 0;
        app.open_tab_behind("C:\\d".into());
        assert_eq!(app.tabs[1].path, "C:\\d");
        // Its menu's "Close tab" closes it.
        app.run(Command::ForceCloseTab(0));
        assert!(app.tabs.iter().all(|t| !t.pinned));
    }

    #[test]
    fn split_view_shows_another_tab_and_swaps_halves() {
        let mut app = AppState::for_tests(Settings::default());
        // One tab: split view opens a second of the same folder for the other half.
        app.run(Command::ToggleSplit);
        assert_eq!(app.tabs.len(), 2);
        assert_eq!((app.active, app.split_index()), (0, Some(1)));
        // A click in the other half (or F6): the halves' tabs swap.
        app.run(Command::OtherPane);
        assert_eq!((app.active, app.split_index()), (1, Some(0)));
        // Picking the other half's tab in the tab row swaps them back.
        app.run(Command::SwitchTab(0));
        assert_eq!((app.active, app.split_index()), (0, Some(1)));
        // Its tab closed with no other left: split view ends.
        app.run(Command::CloseTab(1));
        assert_eq!(app.split_index(), None);
        assert!(app.split.is_none());
    }

    #[test]
    fn a_dragged_tab_moves_but_pinned_tabs_stay_first() {
        let mut app = AppState::for_tests(Settings::default());
        for p in ["C:\\b", "C:\\c", "C:\\d"] {
            let t = app.make_tab(p.into());
            app.tabs.push(t);
        }
        app.tabs[0].pinned = true;
        let path = |a: &AppState| a.tabs.iter().map(|t| t.path.clone()).collect::<Vec<_>>();
        app.active = 3;
        app.run(Command::MoveTab(3, 1));
        assert_eq!(path(&app), ["C:\\", "C:\\d", "C:\\b", "C:\\c"]);
        assert_eq!(app.active, 1, "still in the tab that moved");
        app.run(Command::MoveTab(1, 0));
        assert_eq!(path(&app)[0], "C:\\", "not in front of a pinned tab");
        app.run(Command::MoveTab(0, 3));
        assert_eq!(path(&app)[0], "C:\\", "a pinned tab stays with the pinned ones");
    }

    #[test]
    fn split_view_comes_back_and_opens_folders_on_the_other_side() {
        let mut app = AppState::for_tests(Settings::default());
        app.hidden = true; // (no folder watch in a test)
        app.reopen_split("D:\\photos".into());
        assert_eq!(app.split_index().map(|i| app.tabs[i].path.clone()), Some("D:\\photos".to_string()));
        assert_eq!(app.snapshot().split_folder.as_deref(), Some("D:\\photos"), "saved for next time");
        // "Open in other side": the other half goes there; Glint stays in this one.
        app.tabs[0] = tab_with(&["sub"]);
        app.tabs[0].folder.entries[0].kind = folder::EntryKind::Folder;
        app.tabs[0].select_only_row(0);
        app.run(Command::OpenInOtherSide);
        assert_eq!(app.active, 0);
        assert_eq!(app.tabs[1].path, "C:\\x\\sub");
        assert_eq!(app.tabs[1].back, vec!["D:\\photos".to_string()]);
    }

    /// Show in folder twice into the folder a tab shows (a browser's downloads): the second file
    /// takes the first one's place. Only it is selected, with the cursor on it.
    #[test]
    fn a_file_from_outside_replaces_the_selection() {
        let mut t = tab_with(&["a.txt", "b.txt", "c.txt", "d.txt"]);
        for name in ["b.txt", "d.txt", "a.txt"] {
            t.select_after_load = Some(name.into());
            apply_listing(&mut t, listing(&["a.txt", "b.txt", "c.txt", "d.txt"]));
            assert_eq!(selected(&t), vec![name]);
            assert_eq!(focused(&t), Some(name));
        }
        // An ordinary refresh still keeps what is selected.
        t.select_only_row(2);
        apply_listing(&mut t, listing(&["a.txt", "b.txt", "c.txt", "d.txt"]));
        assert_eq!(selected(&t), vec!["c.txt"]);
    }

    fn tab_with(names: &[&str]) -> Tab {
        let mut t = Tab::new(1, "C:\\x".into());
        apply_listing(&mut t, listing(names));
        t
    }

    fn shown(t: &Tab) -> Vec<&str> {
        (0..t.view.len()).filter_map(|r| t.entry_at(r)).map(|e| &*e.name).collect()
    }

    fn selected(t: &Tab) -> Vec<&str> {
        t.selected_entries().iter().map(|&i| &*t.folder.entries[i].name).collect()
    }

    fn focused(t: &Tab) -> Option<&str> {
        t.focus.map(|i| &*t.folder.entries[i].name)
    }

    #[test]
    fn a_pattern_selects_matching_items_and_hides_nothing() {
        let mut t = tab_with(&["report.pdf", "setup.exe", "Invoice.PDF", "photo.jpg"]);
        assert_eq!(crate::menu::commandbox::select_matching(&mut t, "*.pdf"), 2);
        let mut got = selected(&t);
        got.sort();
        assert_eq!(got, vec!["Invoice.PDF", "report.pdf"]);
        assert_eq!(shown(&t).len(), 4, "the other files stay in view");
        assert_eq!(focused(&t), selected(&t).first().copied(), "the cursor is on the first one");
        assert!(t.reveal_focus);
        // A pattern nothing matches leaves nothing selected.
        assert_eq!(crate::menu::commandbox::select_matching(&mut t, "IMG_*"), 0);
        assert!(selected(&t).is_empty());
    }

    #[test]
    fn merging_keeps_selection_and_cursor_by_name() {
        let mut t = tab_with(&["b.txt", "d.txt", "f.txt"]);
        t.select_only_row(1); // d.txt
        t.select_range_to(2, true); // d.txt and f.txt, cursor on f.txt, anchor on d.txt
        // A file came before them, one went; the listing comes back in another order.
        assert!(merge_listing(&mut t, listing(&["f.txt", "a.txt", "d.txt"]), &[], size::ROW_H));
        assert_eq!(shown(&t), vec!["a.txt", "d.txt", "f.txt"], "new items in their sorted place, deleted ones gone");
        assert_eq!(selected(&t), vec!["d.txt", "f.txt"]);
        assert_eq!(focused(&t), Some("f.txt"));
        assert_eq!(t.anchor.map(|i| &*t.folder.entries[i].name), Some("d.txt"));
    }

    #[test]
    fn merging_follows_renamed_items() {
        let mut t = tab_with(&["a.txt", "b.txt"]);
        t.select_only_row(0);
        let renamed = vec![("a.txt".to_string(), "a2.txt".to_string()), ("a2.txt".to_string(), "z.txt".to_string())];
        merge_listing(&mut t, listing(&["b.txt", "z.txt"]), &renamed, size::ROW_H);
        assert_eq!(selected(&t), vec!["z.txt"], "renamed twice, still selected");
        assert_eq!(focused(&t), Some("z.txt"));
        // Renames that go round in circles end.
        let circle = vec![("q".to_string(), "r".to_string()), ("r".to_string(), "q".to_string())];
        let mut gone = tab_with(&["q"]);
        gone.select_only_row(0);
        merge_listing(&mut gone, listing(&["other"]), &circle, size::ROW_H);
        assert!(selected(&gone).is_empty());
    }

    #[test]
    fn merging_keeps_the_rows_on_screen_still() {
        let names: Vec<String> = (10..60).map(|i| format!("f{i}.txt")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut t = tab_with(&refs);
        t.scroll = 10.0 * size::ROW_H + 5.0; // f20.txt at the top, a little scrolled into it
        let mut more = refs.clone();
        more.extend(["a1.txt", "a2.txt", "a3.txt"]); // three new items above it
        merge_listing(&mut t, listing(&more), &[], size::ROW_H);
        assert_eq!(t.entry_at((t.scroll / size::ROW_H) as usize).map(|e| &*e.name), Some("f20.txt"));
        assert_eq!(t.scroll, 13.0 * size::ROW_H + 5.0);
        // At the very top it stays at the top, so new items there show.
        t.scroll = 0.0;
        let mut even_more = more.clone();
        even_more.push("a0.txt");
        merge_listing(&mut t, listing(&even_more), &[], size::ROW_H);
        assert_eq!(t.scroll, 0.0);
        assert_eq!(t.entry_at(0).map(|e| &*e.name), Some("a0.txt"));
    }

    #[test]
    fn merging_the_same_listing_changes_nothing() {
        let mut t = tab_with(&["a.txt", "b.txt"]);
        t.select_only_row(1);
        let mut again = listing(&["a.txt", "b.txt"]);
        again.space = Some(folder::Space { drive: "C:".into(), free: 42 });
        assert!(!merge_listing(&mut t, again, &[], size::ROW_H));
        assert_eq!(selected(&t), vec!["b.txt"]);
        assert_eq!(t.folder.space.as_ref().map(|s| s.free), Some(42), "the free space is still updated");
        // An item that changed size is a change.
        let mut bigger = listing(&["a.txt", "b.txt"]);
        bigger.entries[0].size = 99;
        assert!(merge_listing(&mut t, bigger, &[], size::ROW_H));
        assert_eq!(selected(&t), vec!["b.txt"]);
    }

    #[test]
    fn back_and_forward_several_places_at_once() {
        let mut a = AppState::for_tests(Settings::default());
        let t = a.tab_mut();
        t.path = "C:\\a\\b\\c".into();
        t.back = vec!["C:\\".into(), "C:\\a".into(), "C:\\a\\b".into()];
        a.back_by(2);
        assert_eq!(a.tab().path, "C:\\a");
        assert_eq!(a.tab().back, ["C:\\"]);
        // Forward goes back the way it came: b first, then c.
        assert_eq!(a.tab().forward, ["C:\\a\\b\\c", "C:\\a\\b"]);
        a.forward_by(2);
        assert_eq!((a.tab().path.as_str(), a.tab().forward.len(), a.tab().back.len()), ("C:\\a\\b\\c", 0, 3));
        // Further than the list goes: nothing happens.
        a.back_by(4);
        assert_eq!(a.tab().path, "C:\\a\\b\\c");
    }

    /// Waits for the tab's folder to be read, and takes it in.
    fn settle(a: &mut AppState) {
        for _ in 0..1000 {
            a.receive();
            if a.tab().loading.is_none() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("{} wasn't read in time", a.tab().path);
    }

    /// Opens the item called `name` in the tab's folder, as a double-click does, and waits for
    /// what it shows.
    fn open_named(a: &mut AppState, name: &str) {
        let i = a.tab().folder.entries.iter().position(|e| e.name == name.into()).unwrap_or_else(|| panic!("no {name} in {}", a.tab().path));
        a.open_entry(i);
        settle(a);
    }

    /// The names the tab shows, sorted, and its error.
    fn showing(a: &AppState) -> (Vec<String>, Option<String>) {
        let mut names: Vec<String> = a.tab().folder.entries.iter().map(|e| e.name.to_string()).collect();
        names.sort();
        (names, a.tab().folder.error.clone())
    }

    fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, data) in entries {
            w.start_file(*name, zip::write::SimpleFileOptions::default()).expect("start");
            w.write_all(data).expect("write");
        }
        w.finish().expect("finish").into_inner()
    }

    #[test]
    fn up_back_and_forward_from_a_zip_in_a_zip_stay_inside_the_outer_zip() {
        let dir = std::env::temp_dir().join(format!("glint-app-nested-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        // outer #1.zip > sub > mid #2.zip > level2 > deep #3.zip > deep.txt
        let deep = zip_of(&[("deep.txt", b"bottom")]);
        let mid = zip_of(&[("level2/deep #3.zip", &deep), ("two.txt", b"2")]);
        std::fs::write(dir.join("outer #1.zip"), zip_of(&[("sub/mid #2.zip", &mid), ("one.txt", b"1")])).expect("write");
        let home = dir.to_string_lossy().into_owned();
        let outer = format!("{home}\\outer #1.zip");
        let mut a = AppState::for_tests(Settings::default());
        a.navigate(&outer);
        settle(&mut a);
        assert_eq!(showing(&a), (vec!["one.txt".into(), "sub".into()], None));
        for name in ["sub", "mid #2.zip", "level2", "deep #3.zip"] {
            open_named(&mut a, name);
        }
        // The path is the way in, through the outer zip: not Glint's temporary folder.
        let deepest = format!("{outer}\\sub\\mid #2.zip\\level2\\deep #3.zip");
        assert_eq!(a.tab().path, deepest);
        assert_eq!(showing(&a), (vec!["deep.txt".into()], None));
        // Up from each level, back to the folder that holds the outer zip.
        let ups = [
            (format!("{outer}\\sub\\mid #2.zip\\level2"), vec!["deep #3.zip"]),
            (format!("{outer}\\sub\\mid #2.zip"), vec!["level2", "two.txt"]),
            (format!("{outer}\\sub"), vec!["mid #2.zip"]),
            (outer.clone(), vec!["one.txt", "sub"]),
            (home.clone(), vec!["outer #1.zip"]),
        ];
        for (path, names) in &ups {
            a.up();
            settle(&mut a);
            assert_eq!(a.tab().path, *path);
            assert_eq!(showing(&a), (names.iter().map(|n| n.to_string()).collect(), None), "{path}");
        }
        // Back the same way down again, then Forward up again.
        for (path, names) in ups.iter().rev().skip(1).chain([&(deepest.clone(), vec!["deep.txt"])]) {
            a.back();
            settle(&mut a);
            assert_eq!(a.tab().path, *path);
            assert_eq!(showing(&a), (names.iter().map(|n| n.to_string()).collect(), None), "{path}");
        }
        for (path, names) in &ups {
            a.forward();
            settle(&mut a);
            assert_eq!(a.tab().path, *path);
            assert_eq!(showing(&a), (names.iter().map(|n| n.to_string()).collect(), None), "{path}");
        }
        // Typed into the path bar, the deepest one opens the same way.
        a.navigate(&format!("{deepest}\\"));
        settle(&mut a);
        assert_eq!(showing(&a), (vec!["deep.txt".into()], None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_folder_that_vanishes_and_comes_back() {
        let mut t = tab_with(&["a.txt"]);
        t.select_only_row(0);
        let gone = Folder { path: "C:\\x".into(), error: Some("This folder doesn't exist.".into()), ..Default::default() };
        assert!(merge_listing(&mut t, gone, &[], size::ROW_H));
        assert!(t.view.is_empty() && t.folder.error.is_some());
        assert!(merge_listing(&mut t, listing(&["a.txt", "new.txt"]), &[], size::ROW_H));
        assert_eq!(shown(&t), vec!["a.txt", "new.txt"]);
        assert!(t.folder.error.is_none());
    }

    fn result(path: &str) -> Entry {
        Entry { rare: folder::Rare::at(path.to_string()), ..file(folder::file_name(path)) }
    }

    fn selected_paths(t: &Tab) -> Vec<String> {
        t.selected_entries().iter().map(|&i| t.folder.entries[i].path_in(&t.folder.path)).collect()
    }

    /// A search that stopped at the most it shows, run again quietly after a file job (which may
    /// find a different set of that many): the list ends up as the new run found it, instead of
    /// growing with every job.
    #[test]
    fn a_capped_search_run_again_doesnt_grow() {
        let mut t = Tab::new(1, "C:\\x".into());
        t.folder.path = "C:\\x".into();
        t.search = Some(search::test_search("C:\\x"));
        let paths = |names: &[&str]| names.iter().map(|n| result(&format!("C:\\x\\{n}"))).collect::<Vec<_>>();
        take_results(&mut t, search::Batch { entries: paths(&["a", "b", "c"]), done: true, capped: true, ..Default::default() });
        if let Some(s) = t.search.as_mut() {
            s.refresh = Some(Default::default());
        }
        take_results(&mut t, search::Batch { entries: paths(&["a", "d", "e"]), done: true, capped: true, ..Default::default() });
        let mut names: Vec<&str> = t.folder.entries.iter().map(|e| &*e.name).collect();
        names.sort();
        assert_eq!(names, ["a", "d", "e"]);
        assert!(t.search.as_ref().is_some_and(|s| s.refresh.is_none()));
    }

    /// The run again of a search that stopped at the most it shows may find another set of that
    /// many (its threads go in no fixed order): a selected result it didn't get to stays.
    #[test]
    fn a_capped_search_run_again_keeps_the_selected_result() {
        let mut t = Tab::new(1, "C:\\x".into());
        t.folder.path = "C:\\x".into();
        t.search = Some(search::test_search("C:\\x"));
        let paths = |names: &[&str]| names.iter().map(|n| result(&format!("C:\\x\\{n}"))).collect::<Vec<_>>();
        take_results(&mut t, search::Batch { entries: paths(&["a", "b", "c"]), done: true, capped: true, ..Default::default() });
        let b = t.folder.entries.iter().position(|e| e.name == "b".into()).unwrap();
        t.selected.iter_mut().for_each(|s| *s = false);
        t.selected[b] = true;
        if let Some(s) = t.search.as_mut() {
            s.refresh = Some(Default::default());
        }
        take_results(&mut t, search::Batch { entries: paths(&["a", "d", "e"]), done: true, capped: true, ..Default::default() });
        let mut names: Vec<&str> = t.folder.entries.iter().map(|e| &*e.name).collect();
        names.sort();
        assert_eq!(names, ["a", "b", "d", "e"]);
        let picked: Vec<&str> = t.folder.entries.iter().enumerate().filter(|(i, _)| t.selected[*i]).map(|(_, e)| &*e.name).collect();
        assert_eq!(picked, ["b"]);
    }

    #[test]
    fn results_from_the_index_are_brought_up_to_date_in_place() {
        let mut t = Tab::new(1, "C:\\x".into());
        t.folder.path = "C:\\x".into();
        t.search = Some(search::test_search("C:\\x"));
        let first = search::Batch { entries: ["C:\\x\\a.txt", "C:\\x\\gone.txt", "C:\\x\\c.txt"].iter().map(|p| result(p)).collect(), ..Default::default() };
        take_results(&mut t, first);
        let c = t.folder.entries.iter().position(|e| e.name == "c.txt".into()).unwrap();
        t.select_only_row(t.view.iter().position(|&i| i as usize == c).unwrap());
        // The walk: c.txt has grown, d.txt is new.
        let grown = Entry { size: 99, ..result("C:\\x\\c.txt") };
        take_results(&mut t, search::Batch { entries: vec![result("C:\\x\\d.txt")], changed: vec![grown], ..Default::default() });
        assert_eq!(t.folder.entries.len(), 4, "changed in place, not twice");
        assert_eq!(t.folder.entries.iter().find(|e| e.name == "c.txt".into()).unwrap().size, 99);
        // gone.txt was deleted since: it goes, and c.txt stays the one selected and under the cursor.
        take_results(&mut t, search::Batch { gone: vec!["C:\\x\\gone.txt".into()], done: true, ..Default::default() });
        let mut names: Vec<&str> = t.folder.entries.iter().map(|e| &*e.name).collect();
        names.sort();
        assert_eq!(names, ["a.txt", "c.txt", "d.txt"]);
        assert_eq!(t.selected.len(), 3);
        assert_eq!(selected_paths(&t), vec!["C:\\x\\c.txt"]);
        assert_eq!(t.focus.map(|i| &*t.folder.entries[i].name), Some("c.txt"));
        // A path given twice, or one not shown, is no trouble.
        take_results(&mut t, search::Batch { gone: vec!["C:\\x\\nowhere".into(), "C:\\x\\a.txt".into(), "C:\\x\\a.txt".into()], ..Default::default() });
        assert_eq!(t.folder.entries.len(), 2);
    }

    #[test]
    fn search_results_stream_in_and_keep_the_selection_by_path() {
        let mut t = Tab::new(1, "C:\\x".into());
        t.folder.path = "C:\\x".into();
        t.search = Some(search::test_search("C:\\x"));
        let batch = |paths: &[&str], done: bool| search::Batch { entries: paths.iter().map(|p| result(p)).collect(), done, ..Default::default() };
        take_results(&mut t, batch(&["C:\\x\\b\\r.txt", "C:\\x\\a\\r.txt"], false));
        assert_eq!(t.view.len(), 2);
        assert_eq!(selected_paths(&t), vec!["C:\\x\\a\\r.txt"], "the first match is selected");
        // Two results with the same name are told apart by their paths.
        assert_ne!(t.item_key(0), t.item_key(1));
        assert_eq!(t.item_key(0), "c:\\x\\b\\r.txt");
        // The second is picked; more come in: it stays the one selected.
        t.select_only_row(1);
        take_results(&mut t, batch(&["C:\\x\\c\\r.txt"], true));
        assert_eq!(selected_paths(&t), vec!["C:\\x\\b\\r.txt"]);
        assert!(t.search.as_ref().is_some_and(|s| s.done && !s.capped));
        // A new search's first results replace the old ones; what is found again stays selected.
        if let Some(s) = t.search.as_mut() {
            s.fresh = false;
        }
        take_results(&mut t, batch(&["C:\\x\\b\\r.txt", "C:\\x\\d\\r.txt"], false));
        assert_eq!(t.folder.entries.len(), 2);
        assert_eq!(selected_paths(&t), vec!["C:\\x\\b\\r.txt"]);
        // Outside a search, an item's key is its name.
        let plain = tab_with(&["A.txt"]);
        assert_eq!(plain.item_key(0), "a.txt");
    }

    /// Find duplicates: nothing is selected for you as the sets come in (so the first Esc goes back
    /// to the folder, and Del deletes nothing unasked); the cursor is on the first file, and what
    /// you select yourself stays selected.
    #[test]
    fn duplicates_come_in_with_nothing_selected() {
        let mut t = Tab::new(1, "C:\\x".into());
        t.folder.path = "C:\\x".into();
        let mut s = search::test_search("C:\\x");
        s.dupes = Some(Default::default());
        t.search = Some(s);
        let batch = |paths: &[&str], done: bool| search::Batch { entries: paths.iter().map(|p| result(p)).collect(), done, ..Default::default() };
        take_results(&mut t, batch(&["C:\\x\\a.txt", "C:\\x\\sub\\a.txt"], false));
        assert!(t.selected_entries().is_empty());
        assert_eq!(t.focus_row(), Some(0));
        // The cursor moved, then more sets came: it stays where it was.
        t.focus = t.index_at(1);
        take_results(&mut t, batch(&["C:\\x\\b.txt", "C:\\x\\c.txt"], false));
        assert_eq!((t.focus_row(), t.selected_entries().len()), (Some(1), 0));
        let row_b = (0..t.view.len()).find(|&r| t.entry_at(r).is_some_and(|e| e.target() == Some("C:\\x\\b.txt"))).unwrap();
        t.select_only_row(row_b);
        take_results(&mut t, batch(&[], true));
        assert_eq!(selected_paths(&t), vec!["C:\\x\\b.txt"]);
        // None found: no cursor.
        let mut empty = Tab::new(2, "C:\\y".into());
        empty.search = t.search.take();
        if let Some(s) = empty.search.as_mut() {
            s.fresh = false;
        }
        take_results(&mut empty, batch(&[], true));
        assert_eq!((empty.focus, empty.selected_entries().len()), (None, 0));
    }

    #[test]
    fn only_items_of_one_folder_go_to_windows() {
        let paths = vec!["C:\\a\\1.txt".to_string(), "C:\\b\\2.txt".to_string(), "c:\\A\\3.txt".to_string()];
        assert_eq!(one_folder(paths), vec!["C:\\a\\1.txt", "c:\\A\\3.txt"]);
        assert!(one_folder(Vec::new()).is_empty());
    }

    #[test]
    fn row_heights_follow_the_size_setting() {
        assert_eq!(row_height(ListSize::Small, size::ROW_H), size::ROW_H);
        assert_eq!((row_height(ListSize::Medium, size::ROW_H), row_height(ListSize::Large, size::ROW_H)), (34.0, 44.0), "AMD Radeon: as before skins");
        assert!(row_height(ListSize::Medium, 24.0) > row_height(ListSize::Small, 24.0));
        assert!(row_height(ListSize::Large, 20.0) >= size::ICON_LARGE + 8.0, "room for the big icons");
    }

    #[test]
    fn tabs_follow_a_renamed_folder() {
        assert_eq!(moved_path("C:\\a\\b", "C:\\a\\b", "C:\\a\\c").as_deref(), Some("C:\\a\\c"));
        assert_eq!(moved_path("C:\\a\\b\\deep", "c:\\A\\B", "C:\\a\\c").as_deref(), Some("C:\\a\\c\\deep"), "case doesn't matter");
        assert_eq!(moved_path("C:\\a\\bb", "C:\\a\\b", "C:\\a\\c"), None, "a folder that only starts the same");
        assert_eq!(moved_path("C:\\a", "C:\\a\\b", "C:\\a\\c"), None);
        assert_eq!(moved_path("", "C:\\a", "C:\\b"), None);
        assert_eq!(moved_path("C:\\é\\x", "C:\\é", "C:\\e").as_deref(), Some("C:\\e\\x"));
    }

    #[test]
    fn this_pc_has_no_path_to_copy() {
        let mut a = AppState::for_tests(Settings::default());
        a.tabs[0].path = String::new();
        a.copy_paths();
        assert_eq!(a.note(), Some("This PC has no path to copy."));
    }

    #[test]
    fn a_column_clicked_while_the_custom_order_sorts_is_a_first_click() {
        let mut a = AppState::for_tests(Settings { custom_sort: true, ..Default::default() });
        a.hidden = true; // (no folder watch in a test)
        let custom = a.custom_order();
        a.tabs[0] = tab_with(&["b.txt", "a.txt", "c.txt"]);
        a.tabs[0].custom = custom;
        // Under the custom order the tab is still sorted by name, A to Z, but no column shows it.
        a.run(Command::SortBy(SortKey::Name));
        assert!(a.tab().custom_here().is_none() && a.settings.custom_sort, "the column for now; the custom order stays on");
        assert_eq!(shown(a.tab()), ["a.txt", "b.txt", "c.txt"], "A to Z, as a first click on Name sorts");
        // Clicked again: turned around.
        a.run(Command::SortBy(SortKey::Name));
        assert_eq!(shown(a.tab()), ["c.txt", "b.txt", "a.txt"]);
    }

    #[test]
    fn the_search_bar_keeps_items_by_size_too() {
        let mut t = tab_with(&["small.txt", "big.iso", "draft.iso"]);
        t.folder.entries[1].size = 5 << 20;
        t.folder.entries[2].size = 5 << 20;
        t.filter = "size:>1mb -draft".into();
        t.rebuild_view();
        assert_eq!(shown(&t), ["big.iso"]);
        t.filter = "size:".into();
        t.rebuild_view();
        assert_eq!(shown(&t).len(), 3, "nothing after the colon yet: everything");
    }

    #[test]
    fn a_column_click_sorts_just_that_folder_for_now() {
        let mut a = AppState::for_tests(Settings { custom_sort: true, sort_recipe: Some("-z_to_a\n".into()), ..Default::default() });
        a.hidden = true; // (no folder watch in a test)
        let custom = a.custom_order();
        a.tabs[0] = tab_with(&["b.txt", "a.txt", "c.txt"]);
        a.tabs[0].custom = custom;
        a.tabs[0].rebuild_view();
        assert_eq!(shown(a.tab()), ["c.txt", "b.txt", "a.txt"], "Z to A, as the rules say");
        a.run(Command::SortBy(SortKey::Name));
        assert_eq!(shown(a.tab()), ["a.txt", "b.txt", "c.txt"]);
        assert_eq!(a.note(), Some("Sorted by Name."));
        // A click on the note: the custom order again.
        a.back_to_custom_order();
        assert_eq!(shown(a.tab()), ["c.txt", "b.txt", "a.txt"]);
        assert!(a.note().is_none() && a.tab().custom_here().is_some());
        a.run(Command::SortBy(SortKey::Name));
        // Read again (F5): still the column.
        apply_listing(a.tab_mut(), listing(&["b.txt", "a.txt", "c.txt"]));
        assert_eq!(shown(a.tab()), ["a.txt", "b.txt", "c.txt"]);
        // Another folder: the rules again.
        apply_listing(a.tab_mut(), Folder { path: "C:\\y".into(), entries: vec![file("b.txt"), file("a.txt")], ..Default::default() });
        assert_eq!(shown(a.tab()), ["b.txt", "a.txt"]);
        // SORT > Custom order, with a column for now: the rules again (not off).
        a.tab_mut().column_now = true;
        a.run(Command::SetCustomSort(true));
        assert!(a.tab().custom_here().is_some());
    }

    #[test]
    fn a_folder_the_custom_order_has_no_rules_for_sorts_by_its_column() {
        // Rules for another folder only: this one keeps its column, and a click on one sorts it
        // without turning the custom order off (it still decides in that other folder).
        let recipe = "in C:\\elsewhere:\n-a_to_z".to_string();
        let mut a = AppState::for_tests(Settings { custom_sort: true, sort_recipe: Some(recipe), ..Default::default() });
        a.hidden = true; // (no folder watch in a test)
        let custom = a.custom_order();
        a.tabs[0] = tab_with(&["b.txt", "a.txt", "c.txt"]);
        a.tabs[0].custom = custom;
        a.tabs[0].set_sort(SortKey::Name, true);
        assert!(a.tab().custom_here().is_none());
        assert_eq!(shown(a.tab()), ["c.txt", "b.txt", "a.txt"], "Z to A, as its column says");
        a.run(Command::SortBy(SortKey::Name));
        assert!(a.settings.custom_sort && a.tab().custom.is_some(), "still on for the other folder");
        assert_eq!(shown(a.tab()), ["a.txt", "b.txt", "c.txt"], "a second click on Name turns it around");
    }

    #[test]
    fn a_folder_with_its_own_rules_is_sorted_by_them() {
        // Only this folder's rules (in brackets): they decide here, and a column click sorts it by
        // that column for now, as with rules for every folder.
        let recipe = "in C:\\x (\n-z_to_a\n)\n# nothing for other folders".to_string();
        let mut a = AppState::for_tests(Settings { custom_sort: true, sort_recipe: Some(recipe), ..Default::default() });
        a.hidden = true; // (no folder watch in a test)
        let custom = a.custom_order();
        a.tabs[0] = tab_with(&["b.txt", "a.txt", "c.txt"]);
        a.tabs[0].custom = custom;
        a.tabs[0].rebuild_view();
        assert!(a.tab().custom_here().is_some());
        assert_eq!(shown(a.tab()), ["c.txt", "b.txt", "a.txt"], "Z to A, as its rules say");
        // Renamed in Glint: its rules follow it.
        a.folder_moved("C:\\x", "C:\\y");
        assert!(a.tab().custom_here().is_some());
        assert_eq!(shown(a.tab()), ["c.txt", "b.txt", "a.txt"]);
        assert!(a.settings.sort_recipe.as_deref().is_some_and(|r| r.starts_with("in C:\\y (")), "{:?}", a.settings.sort_recipe);
        a.run(Command::SortBy(SortKey::Name));
        assert!(a.settings.custom_sort && a.tab().custom_here().is_none(), "the column for now");
        assert_eq!(shown(a.tab()), ["a.txt", "b.txt", "c.txt"], "A to Z, as a first click on Name sorts");
    }

    /// A tab at C:\\x with these view rules (whether custom sort is on or off).
    fn with_views(rules: &str, custom_sort: bool) -> AppState {
        let mut a = AppState::for_tests(Settings { custom_sort, sort_recipe: Some(rules.into()), ..Default::default() });
        a.hidden = true; // (no folder watch in a test)
        let views = a.view_rules();
        a.tabs[0].views = Some(views);
        a.tabs[0].folder_views = a.folder_views.clone();
        a.tabs[0].folder_sizes = a.folder_sizes.clone();
        a
    }

    fn open(a: &mut AppState, path: &str) {
        apply_listing(a.tab_mut(), Folder { path: path.into(), entries: vec![file("a.txt")], ..Default::default() });
    }

    #[test]
    fn custom_views_can_be_turned_off_and_on() {
        let mut a = with_views("in C:\\pics (\n-large_icons\n)\n", false);
        open(&mut a, "C:\\pics");
        assert_eq!(a.tab().view_mode, ViewMode::Large);
        a.run(Command::SetCustomViews(false));
        assert_eq!(a.tab().view_mode, ViewMode::Details, "off: the tab's own view");
        assert_eq!(a.note(), Some("View rules off."));
        a.run(Command::SetCustomViews(true));
        assert_eq!(a.tab().view_mode, ViewMode::Large, "on again: the rule's");
        assert_eq!(a.note(), Some("View rules on."));
    }

    #[test]
    fn a_folder_with_a_view_rule_is_shown_that_way() {
        let mut a = with_views("in C:\\pics (\n-large_icons\n)\n", false);
        open(&mut a, "C:\\x");
        assert_eq!(a.tab().view_mode, ViewMode::Details, "no rule: the tab's own");
        open(&mut a, "C:\\pics");
        assert_eq!(a.tab().view_mode, ViewMode::Large, "with custom sort off too");
        open(&mut a, "C:\\pics\\2026");
        assert_eq!(a.tab().view_mode, ViewMode::Details, "subfolders don't get it");
        // The VIEW button in a folder without a rule: that folder keeps it.
        a.set_view(ViewMode::List);
        assert_eq!((a.tab().view_mode, a.tab().own_view), (ViewMode::List, ViewMode::Details));
        open(&mut a, "C:\\pics");
        assert_eq!(a.tab().view_mode, ViewMode::Large);
        // In the folder with the rule: just for now.
        a.set_view(ViewMode::Tree);
        assert_eq!((a.tab().view_mode, a.tab().own_view), (ViewMode::Tree, ViewMode::Details));
        assert_eq!(a.note(), Some("Tree until you open this folder again."));
        open(&mut a, "C:\\x");
        assert_eq!(a.tab().view_mode, ViewMode::Details, "not the folder it was picked in");
        open(&mut a, "C:\\pics\\2026");
        assert_eq!(a.tab().view_mode, ViewMode::List);
        open(&mut a, "C:\\pics");
        assert_eq!(a.tab().view_mode, ViewMode::Large, "the rule again");
        // Saved: the tab's own view, and the folder's (not the one picked for now under a rule).
        assert_eq!(a.snapshot().tabs[0].view, Some(ViewMode::Details));
        assert_eq!(a.snapshot().folder_views.into_iter().collect::<Vec<_>>(), vec![("c:\\pics\\2026".to_string(), ViewMode::List)]);
        // A refresh keeps a view picked by hand.
        a.set_view(ViewMode::Medium);
        open(&mut a, "C:\\pics");
        assert_eq!(a.tab().view_mode, ViewMode::Medium);
    }

    /// A view picked with VIEW sticks to its folder, as in Explorer: other folders keep theirs, and
    /// it's still there after a restart.
    #[test]
    fn a_folder_keeps_the_view_picked_in_it() {
        let mut a = with_views("", false);
        open(&mut a, "C:\\pics");
        a.set_view(ViewMode::Large);
        assert!(a.note().is_some_and(|n| n.contains("for this folder")));
        open(&mut a, "C:\\docs");
        assert_eq!(a.tab().view_mode, ViewMode::Details, "other folders keep theirs");
        open(&mut a, "C:\\Pics\\");
        assert_eq!(a.tab().view_mode, ViewMode::Large, "whatever the case or a \\ at the end");
        // Glint closed and started again.
        let mut b = with_views("", false);
        *b.folder_views.lock().unwrap() = a.snapshot().folder_views;
        open(&mut b, "C:\\pics");
        assert_eq!(b.tab().view_mode, ViewMode::Large);
        // Back to the usual view: nothing left to remember.
        b.set_view(ViewMode::Details);
        assert!(b.snapshot().folder_views.is_empty());
    }

    #[test]
    fn new_view_rules_show_at_once() {
        let mut a = with_views("-a_to_z\n", true);
        open(&mut a, "C:\\x");
        // Typed in the editor: the folder on screen follows.
        a.set_custom_sort(true, Some("-a_to_z\nin C:\\x (\n-extra_large_icons\n)\n".into()));
        assert_eq!(a.tab().view_mode, ViewMode::ExtraLarge);
        // Custom sort turned off (a column click): views stay, and so does one picked by hand.
        a.set_view(ViewMode::List);
        // (Other rules read meanwhile, by the editor or another window, change nothing.)
        let _ = sortrecipe::cached("-z_to_a\n");
        a.set_custom_sort(false, None);
        assert_eq!(a.tab().view_mode, ViewMode::List);
        // The rule taken out: the tab's own view again.
        a.set_custom_sort(false, Some("-a_to_z\n".into()));
        assert_eq!(a.tab().view_mode, ViewMode::Details);
    }

    #[test]
    fn settings_view_leaves_folders_with_a_view_rule_alone() {
        let mut a = with_views("in C:\\pics (\n-large_icons\n)\n", false);
        open(&mut a, "C:\\pics");
        a.set_view_everywhere(ViewMode::List);
        assert_eq!((a.tab().view_mode, a.tab().own_view), (ViewMode::Large, ViewMode::List));
        open(&mut a, "C:\\x");
        assert_eq!(a.tab().view_mode, ViewMode::List);
        // A view for every folder: everything but the folders with their own.
        let mut a = with_views("-details\nin C:\\pics (\n-large_icons\n)\n", false);
        a.set_view_everywhere(ViewMode::Medium);
        open(&mut a, "C:\\x");
        assert_eq!(a.tab().view_mode, ViewMode::Details);
        // The Recycle Bin keeps the tab's own.
        open(&mut a, crate::fileops::recycle::LOCATION);
        assert_eq!(a.tab().view_mode, ViewMode::Medium);
    }

    // ---- tabs, pinned tabs, workspaces, split view, wheel views

    /// A state with tabs at these folders after the first one (C:\, made for tests).
    fn with_tabs(more: &[&str]) -> AppState {
        let mut app = AppState::for_tests(Settings::default());
        app.hidden = true; // (no folder watch in a test)
        for p in more {
            let t = app.make_tab((*p).into());
            app.tabs.push(t);
        }
        app
    }

    fn paths(a: &AppState) -> Vec<String> {
        a.tabs.iter().map(|t| t.path.clone()).collect()
    }

    /// A pinned tab's Back and Forward places are saved (the nearest 50 each way) and read back;
    /// another tab's aren't, and neither are a workspace's.
    #[test]
    fn a_pinned_tabs_back_and_forward_come_back_after_a_restart() {
        let mut app = with_tabs(&["C:\\b"]);
        app.tabs[0].pinned = true;
        app.tabs[0].back = (0..60).map(|n| format!("C:\\back {n}")).collect();
        app.tabs[0].forward = vec!["C:\\later".into(), "C:\\next".into()];
        app.tabs[1].back = vec!["C:\\old".into()];
        app.tabs[1].forward = vec!["C:\\new".into()];
        let saved = serde_json::from_str::<Settings>(&app.snapshot().to_json()).unwrap().tabs;
        assert_eq!(saved[0].back.len(), settings::HISTORY_SAVED);
        assert_eq!((saved[0].back.first().map(String::as_str), saved[0].back.last().map(String::as_str)), (Some("C:\\back 10"), Some("C:\\back 59")));
        assert_eq!(saved[0].forward, ["C:\\later", "C:\\next"]);
        assert!(saved[1].back.is_empty() && saved[1].forward.is_empty());
        // Back after the restart goes to the place before, Forward to the one after.
        let mut again = with_tabs(&[]);
        again.tabs[0].path = saved[0].path.clone();
        (again.tabs[0].back, again.tabs[0].forward) = (saved[0].back.clone(), saved[0].forward.clone());
        again.back();
        assert_eq!(again.tab().path, "C:\\back 59");
        again.forward();
        again.forward();
        assert_eq!(again.tab().path, "C:\\next");
        // A workspace keeps none.
        save_as(&mut app, "Work");
        assert!(app.settings.workspaces.iter().flat_map(|s| &s.tabs).all(|t| t.back.is_empty() && t.forward.is_empty()));
    }

    #[test]
    fn pinned_tabs_survive_every_way_of_closing_but_their_own_menu() {
        let mut app = with_tabs(&["C:\\b", "C:\\c", "C:\\d"]);
        app.tabs[0].pinned = true;
        app.tabs[1].pinned = true;
        // Close other tabs from a pinned tab: only the pinned ones are left.
        app.run(Command::CloseOtherTabs(0));
        assert_eq!(paths(&app), ["C:\\", "C:\\b"]);
        // Ctrl+W and the middle click leave a pinned tab alone.
        app.run(Command::CloseTab(1));
        app.run(Command::CloseTab(0));
        assert_eq!(app.tabs.len(), 2);
        // A tab number that isn't there changes nothing.
        app.run(Command::CloseTab(9));
        app.run(Command::CloseOtherTabs(9));
        app.run(Command::TogglePinTab(9));
        assert_eq!(app.tabs.len(), 2);
        // The menu's "Close tab" closes one at a time, and never the last tab.
        app.run(Command::ForceCloseTab(1));
        app.run(Command::ForceCloseTab(0));
        assert_eq!(paths(&app), ["C:\\"]);
    }

    #[test]
    fn a_pinned_tab_closed_from_its_menu_comes_back_pinned_and_in_place() {
        let mut app = with_tabs(&["C:\\b", "C:\\c"]);
        app.run(Command::TogglePinTab(1));
        app.run(Command::TogglePinTab(2)); // C:\c goes after C:\b
        assert_eq!(paths(&app), ["C:\\b", "C:\\c", "C:\\"]);
        app.run(Command::ForceCloseTab(0));
        assert_eq!(paths(&app), ["C:\\c", "C:\\"]);
        app.run(Command::ReopenClosedTab);
        assert_eq!(paths(&app), ["C:\\b", "C:\\c", "C:\\"]);
        assert!(app.tabs[0].pinned && app.tabs[1].pinned);
        // A normal tab that was first comes back after the pinned ones, never in front.
        let e = app.make_tab("C:\\e".into());
        app.tabs.push(e);
        app.run(Command::ForceCloseTab(2));
        app.run(Command::ReopenClosedTab);
        assert!(app.tabs[0].pinned && app.tabs[1].pinned && !app.tabs[2].pinned);
    }

    #[test]
    fn pinning_the_only_tab_or_the_last_one_and_unpinning_again() {
        let mut app = AppState::for_tests(Settings::default());
        app.run(Command::TogglePinTab(0));
        assert!(app.tabs[0].pinned);
        app.run(Command::TogglePinTab(0));
        assert!(!app.tabs[0].pinned && app.active == 0);
        // The tab Glint is in stays the one it is in, whichever tab is pinned.
        let mut app = with_tabs(&["C:\\b", "C:\\c"]);
        app.active = 1;
        app.run(Command::TogglePinTab(2));
        assert_eq!(paths(&app), ["C:\\c", "C:\\", "C:\\b"]);
        assert_eq!(app.tab().path, "C:\\b");
        // Unpinned: just after the pinned ones.
        app.run(Command::TogglePinTab(0));
        assert!(app.tabs.iter().all(|t| !t.pinned));
        assert_eq!(app.tab().path, "C:\\b");
    }

    #[test]
    fn dragging_tabs_with_two_pinned_ones_never_crosses_the_line() {
        let mut app = with_tabs(&["C:\\b", "C:\\c", "C:\\d"]);
        app.tabs[0].pinned = true;
        app.tabs[1].pinned = true;
        app.active = 2;
        // Dropped on itself, and a tab that isn't there: nothing moves.
        app.run(Command::MoveTab(2, 2));
        app.run(Command::MoveTab(9, 0));
        assert_eq!(paths(&app), ["C:\\", "C:\\b", "C:\\c", "C:\\d"]);
        assert_eq!(app.active, 2);
        // A normal tab to the very front stops after the pinned ones; a drop far past the end is the end.
        app.run(Command::MoveTab(3, 0));
        assert_eq!(paths(&app), ["C:\\", "C:\\b", "C:\\d", "C:\\c"]);
        app.run(Command::MoveTab(2, 99));
        assert_eq!(paths(&app), ["C:\\", "C:\\b", "C:\\c", "C:\\d"]);
        // A pinned tab dropped at the far end stays the last of the pinned ones.
        app.run(Command::MoveTab(0, 3));
        assert_eq!(paths(&app), ["C:\\b", "C:\\", "C:\\c", "C:\\d"]);
        assert_eq!(app.tab().path, "C:\\c", "the tab Glint is in did not change");
        app.run(Command::MoveTab(3, 2));
        assert_eq!(app.tab().path, "C:\\c");
    }

    #[test]
    fn dragging_with_one_tab_does_nothing() {
        let mut app = AppState::for_tests(Settings::default());
        app.run(Command::MoveTab(0, 5));
        app.run(Command::MoveTab(0, 0));
        assert_eq!(paths(&app), ["C:\\"]);
    }

    /// Saves the tabs as a workspace called `name` the way the form does. False: the form said no.
    fn save_as(app: &mut AppState, name: &str) -> bool {
        app.run(Command::SaveWorkspace);
        let done = app.form_answer(Some(vec![name.to_string()]));
        app.form = None;
        done
    }

    fn names(app: &AppState) -> Vec<&str> {
        app.settings.workspaces.iter().map(|w| w.name.as_str()).collect()
    }

    #[test]
    fn a_workspace_needs_a_name_of_its_own() {
        let mut app = with_tabs(&["C:\\b"]);
        assert!(save_as(&mut app, "Work"));
        assert_eq!(app.settings.open_workspace.as_deref(), Some("Work"));
        assert!(!save_as(&mut app, "WORK") && !save_as(&mut app, "   "));
        assert_eq!(app.settings.workspaces.len(), 1);
        app.run(Command::SaveWorkspace);
        assert!(app.form_answer(None), "cancelled");
        // The same for another name; its own in other letters is fine.
        assert!(save_as(&mut app, "Photos"));
        app.run(Command::RenameWorkspace(0));
        assert!(!app.form_answer(Some(vec!["photos".into()])));
        assert!(app.form_answer(Some(vec![" WORK ".into()])));
        app.run(Command::RenameWorkspace(1));
        assert!(app.form_answer(Some(vec!["Pictures".into()])));
        assert_eq!(names(&app), ["WORK", "Pictures"]);
        assert_eq!(app.settings.open_workspace.as_deref(), Some("Pictures"), "still the open one");
        // The names offered are free ones.
        assert_eq!(app.workspace_suggestion(), "Workspace 1");
    }

    /// No workspace goes to make room for another: the form says to remove one.
    #[test]
    fn there_can_be_only_so_many_workspaces() {
        let mut app = AppState::for_tests(Settings::default());
        for n in 0..settings::MAX_WORKSPACES {
            assert!(save_as(&mut app, &format!("W{n}")));
        }
        assert!(!save_as(&mut app, "One more"));
        assert_eq!((app.settings.workspaces.len(), names(&app)[0]), (settings::MAX_WORKSPACES, "W0"));
    }

    #[test]
    fn opening_a_workspace_swaps_the_tabs_and_undo_brings_them_back() {
        let mut app = with_tabs(&["C:\\b", "C:\\c"]);
        app.tabs[0].pinned = true;
        app.active = 2;
        assert!(save_as(&mut app, "Work"));
        assert_eq!(app.settings.workspaces[0].tabs.iter().map(|t| t.path.as_str()).collect::<Vec<_>>(), ["C:\\b", "C:\\c"], "not the pinned one");
        assert!(!app.workspace_changed());
        // Other tabs, saved too.
        app.run(Command::CloseTab(2));
        app.tabs[1].path = "D:\\photos".into();
        app.tabs[1].back = vec!["D:\\".into()];
        assert!(app.workspace_changed());
        assert!(save_as(&mut app, "Photos"));
        app.tabs[1].path = "D:\\photos\\new".into();

        app.run(Command::OpenWorkspace(0));
        assert_eq!(paths(&app), ["C:\\", "C:\\b", "C:\\c"]);
        assert_eq!((app.active, app.settings.open_workspace.as_deref()), (2, Some("Work")), "in the tab it was saved in");
        assert!(!app.workspace_changed() && app.note_offers_undo());
        // Looking at another of its tabs keeps the Undo.
        app.run(Command::SwitchTab(1));
        assert!(app.note_offers_undo());
        app.run(Command::Undo);
        assert_eq!(paths(&app), ["C:\\", "D:\\photos\\new"]);
        assert_eq!(app.tabs[1].back, ["D:\\"], "with its history");
        assert_eq!(app.settings.open_workspace.as_deref(), Some("Photos"));
        assert!(app.workspace_changed(), "and the change that wasn't saved");
        assert!(!app.note_offers_undo());
        // Without Undo, Ctrl+Shift+T has the closed tabs.
        app.run(Command::OpenWorkspace(0));
        app.say("Something else.");
        app.run(Command::ReopenClosedTab);
        assert!(paths(&app).contains(&"D:\\photos\\new".to_string()));
        // One that isn't there.
        app.run(Command::OpenWorkspace(9));
        app.run(Command::AddWorkspace(9));
        app.run(Command::RenameWorkspace(9));
        app.run(Command::RemoveWorkspace(9));
        assert_eq!(app.settings.workspaces.len(), 2);
    }

    /// The dot: tabs, their order, sorting, view and split view count; which tab is in use doesn't.
    #[test]
    fn a_workspace_changes_with_its_tabs_and_is_saved_by_hand() {
        let mut app = with_tabs(&["C:\\b"]);
        assert!(!app.workspace_changed(), "none is open");
        assert!(save_as(&mut app, "Work"));
        app.run(Command::SwitchTab(1));
        assert!(!app.workspace_changed());
        app.run(Command::OpenWorkspace(0));
        assert!(!app.note_offers_undo(), "already open: nothing to do");
        app.run(Command::MoveTab(0, 1));
        assert!(app.workspace_changed());
        app.run(Command::MoveTab(0, 1));
        assert!(!app.workspace_changed(), "as it was again");
        app.tabs[0].descending = true;
        assert!(app.workspace_changed());
        app.run(Command::SaveWorkspaceChanges);
        assert!(!app.workspace_changed() && app.settings.workspaces[0].tabs[0].sort_descending);
        app.run(Command::ToggleSplit);
        assert!(app.workspace_changed());
        app.run(Command::SaveWorkspaceChanges);
        app.run(Command::OtherPane);
        assert!(!app.workspace_changed(), "the other side of split view");
        // Opened again while changed: back as it was saved.
        app.run(Command::CloseTab(0));
        app.run(Command::OpenWorkspace(0));
        assert_eq!(app.tabs.len(), 2);
        assert!(app.split_index().is_some() && !app.workspace_changed());
    }

    #[test]
    fn split_view_comes_back_with_its_folder() {
        for (active, other) in [(0, 2), (2, 1), (1, 0)] {
            let mut app = with_tabs(&["C:\\b", "C:\\c"]);
            app.active = active;
            app.split = Some(app.tabs[other].id);
            let want = (app.tab().path.clone(), app.tabs[other].path.clone());
            assert!(save_as(&mut app, "Work"));
            app.split = None;
            app.run(Command::CloseOtherTabs(0));
            app.run(Command::OpenWorkspace(0));
            assert_eq!((app.tab().path.clone(), app.tabs[app.split_index().unwrap()].path.clone()), want);
            assert_eq!(app.tabs.len(), 3);
            app.run(Command::Undo);
            assert!(app.split.is_none() && app.tabs.len() == 1);
        }
        // Beside a pinned tab, whichever side is in use.
        for active in [0, 1] {
            let mut app = with_tabs(&["C:\\b"]);
            app.tabs[0].pinned = true;
            app.active = active;
            app.split = Some(app.tabs[1 - active].id);
            assert!(save_as(&mut app, "Work"));
            app.split = None;
            app.run(Command::OpenWorkspace(0));
            assert_eq!(paths(&app), ["C:\\", "C:\\b"]);
            assert!(app.split_index().is_some() && !app.workspace_changed());
        }
    }

    #[test]
    fn a_workspace_added_to_the_open_tabs_can_be_undone() {
        let mut app = with_tabs(&["C:\\b"]);
        assert!(save_as(&mut app, "Work"));
        app.run(Command::CloseOtherTabs(0));
        app.run(Command::AddWorkspace(0));
        assert_eq!(paths(&app), ["C:\\", "C:\\", "C:\\b"]);
        assert_eq!((app.active, app.settings.open_workspace.as_deref()), (1, None));
        app.run(Command::Undo);
        assert_eq!((paths(&app), app.active), (vec!["C:\\".to_string()], 0));
        assert_eq!(app.settings.open_workspace.as_deref(), Some("Work"));
    }

    #[test]
    fn a_removed_workspace_comes_back_with_undo() {
        let mut app = with_tabs(&["C:\\b"]);
        for name in ["One", "Two", "Three"] {
            assert!(save_as(&mut app, name));
        }
        app.settings.open_workspace = Some("Two".into());
        app.run(Command::RemoveWorkspace(1));
        assert_eq!((names(&app), app.settings.open_workspace.as_deref(), app.tabs.len()), (vec!["One", "Three"], None, 2));
        app.run(Command::Undo);
        assert_eq!((names(&app), app.settings.open_workspace.as_deref()), (vec!["One", "Two", "Three"], Some("Two")));
        // Something said since: its Undo is gone, and Ctrl+Z is about files again.
        app.run(Command::RemoveWorkspace(0));
        app.say("Path copied.");
        app.run(Command::Undo);
        assert_eq!(names(&app), ["Two", "Three"]);
    }

    /// Only pinned tabs open: there's nothing to save, and a workspace opens beside them.
    #[test]
    fn pinned_tabs_are_in_no_workspace() {
        let mut app = with_tabs(&["C:\\b"]);
        assert!(save_as(&mut app, "Work"));
        app.tabs[0].pinned = true;
        app.run(Command::CloseTab(1));
        assert!(!save_as(&mut app, "Pinned"));
        app.run(Command::SaveWorkspaceChanges);
        assert_eq!(app.settings.workspaces[0].tabs.len(), 2, "not emptied");
        app.run(Command::OpenWorkspace(0));
        assert_eq!(paths(&app), ["C:\\", "C:\\", "C:\\b"]);
        // Pinned since: the Undo that counted on the pinned tabs is gone.
        app.run(Command::TogglePinTab(2));
        assert!(!app.note_offers_undo());
    }

    /// Leaving a workspace brings back the tabs from before the first one, whatever was opened since.
    #[test]
    fn leaving_a_workspace_brings_your_own_tabs_back() {
        let mut app = with_tabs(&["C:\\b"]);
        app.settings.workspaces = ["Work", "Photos"].map(|n| settings::Workspace { name: n.into(), tabs: vec![SavedTab::from_path(&format!("C:\\{n}"))], ..Default::default() }).to_vec();
        assert!(!app.can_leave_workspace());
        app.run(Command::LeaveWorkspace);
        assert_eq!(paths(&app), ["C:\\", "C:\\b"], "nothing to leave");
        app.active = 1;
        app.tabs[1].sort = SortKey::Size;
        app.run(Command::ToggleSplit);
        app.run(Command::OpenWorkspace(0));
        app.run(Command::NewTabAt("C:\\more".into()));
        app.run(Command::OpenWorkspace(1));
        assert_eq!(paths(&app), ["C:\\Photos"]);
        // Glint starts again: they still wait.
        let saved: Settings = serde_json::from_str(&app.snapshot().to_json()).unwrap();
        assert_eq!(saved.tabs_before, app.settings.tabs_before);
        app.run(Command::LeaveWorkspace);
        assert_eq!((paths(&app), app.active, app.split_index()), (vec!["C:\\".to_string(), "C:\\b".into()], 1, Some(0)));
        assert!(app.tabs[1].sort == SortKey::Size && app.settings.open_workspace.is_none() && !app.can_leave_workspace());
        // Undo goes back in, and leaving works again.
        app.run(Command::Undo);
        assert_eq!((paths(&app), app.settings.open_workspace.as_deref()), (vec!["C:\\Photos".to_string()], Some("Photos")));
        app.run(Command::LeaveWorkspace);
        assert_eq!(paths(&app), ["C:\\", "C:\\b"]);
        // Undo of opening one: not in it, so there's nothing to leave.
        app.run(Command::OpenWorkspace(0));
        app.run(Command::Undo);
        assert!(paths(&app) == ["C:\\", "C:\\b"] && !app.can_leave_workspace());
        // Removed while it's open: the way back stays.
        app.run(Command::OpenWorkspace(0));
        app.run(Command::RemoveWorkspace(0));
        assert!(app.can_leave_workspace());
        app.run(Command::LeaveWorkspace);
        assert_eq!(paths(&app), ["C:\\", "C:\\b"]);
    }

    /// A workspace made from the open tabs: they are your own, so leaving it closes nothing. And with
    /// only pinned tabs from before, those stay.
    #[test]
    fn leaving_keeps_the_tabs_a_workspace_was_made_from() {
        let mut app = with_tabs(&["C:\\b"]);
        save_as(&mut app, "Work");
        app.run(Command::LeaveWorkspace);
        assert_eq!((paths(&app).len(), app.settings.open_workspace.as_deref(), app.can_leave_workspace()), (2, None, false));
        app.run(Command::Undo);
        assert_eq!(app.settings.open_workspace.as_deref(), Some("Work"));
        app.run(Command::LeaveWorkspace);
        for t in &mut app.tabs {
            t.pinned = true;
        }
        app.settings.workspaces[0].tabs = vec![SavedTab::from_path("C:\\work")];
        app.run(Command::OpenWorkspace(0));
        assert_eq!(app.tabs.len(), 3);
        app.run(Command::LeaveWorkspace);
        assert_eq!(paths(&app), ["C:\\", "C:\\b"]);
        // None of them pinned any more: one tab at Home, never a window without tabs.
        app.run(Command::OpenWorkspace(0));
        for t in &mut app.tabs {
            t.pinned = false;
        }
        app.run(Command::LeaveWorkspace);
        assert_eq!((app.tabs.len(), app.active), (1, 0));
    }

    /// Glint comes back from the background with fresh tabs: no workspace is open then, so "Save changes"
    /// can't put those in it.
    #[test]
    fn fresh_tabs_from_the_background_are_no_workspace() {
        for (startup, kept) in [(settings::Startup::Home, false), (settings::Startup::Restore, true)] {
            let mut app = with_tabs(&["C:\\b"]);
            app.settings.startup = startup;
            app.settings.workspaces = vec![settings::Workspace { name: "Work".into(), tabs: vec![SavedTab::from_path("C:\\work")], ..Default::default() }];
            app.run(Command::OpenWorkspace(0));
            app.back_from_background(None, true);
            assert_eq!((app.open_workspace_index().is_some(), app.can_leave_workspace()), (kept, kept));
        }
    }

    /// The way back to your own tabs outlives the workspace: another one opened after it was removed, or
    /// after another's tabs were added, still leads back to them.
    #[test]
    fn your_own_tabs_wait_until_you_leave() {
        for add in [false, true] {
            let mut app = with_tabs(&["C:\\b"]);
            app.settings.workspaces = ["Work", "Photos"].map(|n| settings::Workspace { name: n.into(), tabs: vec![SavedTab::from_path(&format!("C:\\{n}"))], ..Default::default() }).to_vec();
            app.run(Command::OpenWorkspace(0));
            app.run(if add { Command::AddWorkspace(1) } else { Command::RemoveWorkspace(0) });
            let photos = app.settings.workspaces.iter().position(|w| w.name == "Photos").unwrap();
            app.run(Command::OpenWorkspace(photos));
            assert_eq!(paths(&app), ["C:\\Photos"]);
            app.run(Command::LeaveWorkspace);
            assert_eq!(paths(&app), ["C:\\", "C:\\b"], "added: {add}");
        }
    }

    /// The tab in use before was a pinned one: it's the one in use again, with split view as it was.
    #[test]
    fn leaving_goes_back_to_the_pinned_tab_in_use() {
        for (pinned, active, split) in [(1, 0, None), (1, 0, Some(1)), (1, 0, Some(2)), (1, 1, Some(0)), (2, 0, Some(1)), (2, 1, Some(0)), (3, 1, None), (3, 1, Some(0)), (3, 0, Some(2))] {
            let mut app = with_tabs(&["C:\\b", "C:\\c"]);
            for t in &mut app.tabs[..pinned] {
                t.pinned = true;
            }
            app.settings.workspaces = vec![settings::Workspace { name: "Work".into(), tabs: vec![SavedTab::from_path("C:\\work")], ..Default::default() }];
            app.active = active;
            app.split = split.map(|i: usize| app.tabs[i].id);
            app.run(Command::OpenWorkspace(0));
            app.settings = serde_json::from_str(&app.settings.to_json()).unwrap();
            app.run(Command::LeaveWorkspace);
            assert_eq!((paths(&app).len(), app.active, app.split_index()), (3, active, split), "{pinned} pinned");
        }
    }

    /// Left here, then renamed in another window: Undo goes back into it under its new name.
    #[test]
    fn undo_of_leaving_finds_a_renamed_workspace() {
        for own in [true, false] {
            let mut app = with_tabs(&["C:\\b"]);
            save_as(&mut app, "Work");
            if own {
                app.run(Command::LeaveWorkspace);
                app.settings.workspaces[0].tabs.truncate(1);
                app.run(Command::OpenWorkspace(0));
            }
            let work = app.settings.workspaces.clone();
            let mut job = work.clone();
            job[0].name = "Job".into();
            app.run(Command::LeaveWorkspace);
            assert!(app.take_workspaces(&settings::found_for_tests(&work, &job)));
            assert_eq!(app.settings.open_workspace, None);
            app.run(Command::Undo);
            assert_eq!((app.settings.open_workspace.as_deref(), app.open_workspace_index()), (Some("Job"), Some(0)));
        }
    }

    /// Another window renamed, removed and brought back the workspace that's open here.
    #[test]
    fn the_open_workspace_follows_other_windows() {
        let mut app = with_tabs(&["C:\\b"]);
        save_as(&mut app, "Work");
        let work = app.settings.workspaces.clone();
        let mut job = work.clone();
        job[0].name = "Job".into();
        let found = settings::found_for_tests;
        assert!(app.take_workspaces(&found(&work, &job)));
        assert_eq!((names(&app), app.settings.open_workspace.as_deref(), app.workspace_changed()), (vec!["Job"], Some("Job"), false));
        assert!(!app.take_workspaces(&found(&work, &job)), "nothing new the second time");
        assert!(app.take_workspaces(&found(&job, &[])));
        assert!(app.open_workspace_index().is_none() && !app.workspace_changed());
        assert!(app.take_workspaces(&found(&[], &job)));
        assert_eq!(app.open_workspace_index(), Some(0));
        // Removed here; then the other window saves one with its name, and Undo keeps that one.
        app.run(Command::RemoveWorkspace(0));
        assert!(app.take_workspaces(&found(&[], &job)));
        app.run(Command::Undo);
        assert_eq!(names(&app), ["Job"]);
    }

    /// Tab sets from older versions kept pinned tabs too: one whose folder is pinned now isn't opened
    /// twice, another opens as an ordinary tab.
    #[test]
    fn an_older_versions_tab_sets_are_workspaces() {
        let text = r#"{"TabSets": [{"Name": "Mixed", "Tabs": [{"Path": "C:\\", "Pinned": true}, {"Path": "D:\\gone", "Pinned": true}, "C:\\first"]}]}"#;
        let old: Settings = serde_json::from_str(text).unwrap();
        let mut app = with_tabs(&["C:\\b"]);
        app.settings.workspaces = old.workspaces;
        app.tabs[0].pinned = true;
        app.run(Command::OpenWorkspace(0));
        assert_eq!(paths(&app), ["C:\\", "D:\\gone", "C:\\first"]);
        assert_eq!(app.tabs.iter().map(|t| t.pinned).collect::<Vec<_>>(), [true, false, false]);
        assert!(!app.workspace_changed());
        assert!(app.settings.to_json().contains("\"TabSets\""), "older versions still find them");
    }

    /// A name with "|" in it (an item inside a zip made elsewhere) is found again after going up,
    /// not taken for two names.
    #[test]
    fn a_name_with_a_bar_is_selected_after_loading() {
        let mut app = AppState::for_tests(Settings::default());
        let entry = |n: &str| folder::Entry { name: n.into(), lower: n.to_lowercase().into(), kind: folder::EntryKind::File, size: 1, modified: 0, created: 0, attributes: 0, about: folder::FileType::new(folder::extension(n), std::sync::Arc::from("File")), rare: None };
        let t = &mut app.tabs[0];
        t.select_after_load = Some("a|b.txt".into());
        apply_listing(t, Folder { path: "C:\\in.zip".into(), entries: vec![entry("a"), entry("a|b.txt"), entry("b.txt")], ..Default::default() });
        let picked: Vec<&str> = t.folder.entries.iter().enumerate().filter(|(i, _)| t.selected[*i]).map(|(_, e)| &*e.name).collect();
        assert_eq!(picked, ["a|b.txt"]);
    }

    #[test]
    fn a_huge_workspace_of_folders_that_are_gone_opens_without_reading_them_all() {
        let mut app = with_tabs(&[]);
        let tabs: Vec<_> = (0..300).map(|n| SavedTab { path: format!("Z:\\no such folder {n}\\\u{1F600} \u{e9}#."), sort_column: 0, sort_descending: false, view: None, pinned: false, back: Vec::new(), forward: Vec::new(), group: Default::default() }).collect();
        app.settings.workspaces.push(settings::Workspace { name: "Big".into(), tabs, ..Default::default() });
        app.run(Command::OpenWorkspace(0));
        assert_eq!((app.tabs.len(), app.active), (300, 0));
        // Only the tab shown is being read; the rest wait until they are shown.
        assert!(app.tabs[1..].iter().all(|t| t.loading.is_none()));
        // An empty one opens nothing and leaves the tabs alone.
        app.settings.workspaces.push(settings::Workspace { name: "Empty".into(), ..Default::default() });
        app.run(Command::OpenWorkspace(1));
        app.run(Command::AddWorkspace(1));
        assert_eq!((app.tabs.len(), app.active), (300, 0));
    }

    /// "Show in folder" for several files selects each of them once the folder is read.
    #[test]
    fn several_files_to_select_after_loading_are_all_selected() {
        let mut app = AppState::for_tests(Settings::default());
        let entry = |n: &str| folder::Entry { name: n.into(), lower: n.to_lowercase().into(), kind: folder::EntryKind::File, size: 1, modified: 0, created: 0, attributes: 0, about: folder::FileType::new(folder::extension(n), std::sync::Arc::from("File")), rare: None };
        let t = &mut app.tabs[0];
        t.select_after_load = Some(format!("two.txt{}three.txt", crate::life::SELECT_SEP));
        apply_listing(t, Folder { path: "C:\\multi".into(), entries: vec![entry("one.txt"), entry("three.txt"), entry("two.txt")], ..Default::default() });
        let picked: Vec<&str> = t.folder.entries.iter().enumerate().filter(|(i, _)| t.selected[*i]).map(|(_, e)| &*e.name).collect();
        let mut picked = picked;
        picked.sort();
        assert_eq!(picked, ["three.txt", "two.txt"]);
        assert_eq!(t.focus.map(|i| &*t.folder.entries[i].name), Some("two.txt"), "the first named is focused");
    }

    #[test]
    fn split_view_follows_when_either_sides_tab_is_closed() {
        let mut app = with_tabs(&["C:\\b", "C:\\c"]);
        app.run(Command::ToggleSplit);
        assert_eq!((app.active, app.split_index()), (0, Some(1)));
        // The other side's tab closed: its neighbour takes its place.
        app.run(Command::CloseTab(1));
        assert_eq!(paths(&app), ["C:\\", "C:\\c"]);
        assert_eq!(app.split_index(), Some(1));
        // The active tab closed: the other tab is the only one, so no split view.
        app.run(Command::CloseTab(0));
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(app.split_index(), None);
        assert!(app.split.is_none());
    }

    #[test]
    fn closing_all_but_one_tab_ends_split_view_and_it_can_start_again() {
        let mut app = with_tabs(&["C:\\b", "C:\\c"]);
        app.run(Command::ToggleSplit);
        app.run(Command::CloseOtherTabs(0));
        assert_eq!(app.split_index(), None);
        assert!(app.split.is_none());
        app.run(Command::ToggleSplit);
        assert_eq!(paths(&app), ["C:\\", "C:\\"], "a new tab of the same folder: both sides on one folder");
        assert!(app.split_index().is_some());
        app.run(Command::ToggleSplit);
        assert!(app.split_index().is_none());
        assert_eq!(app.tabs.len(), 2, "the second tab stays when split view goes");
    }

    #[test]
    fn split_view_sides_follow_the_tab_order_and_pinned_tabs() {
        let mut app = with_tabs(&["C:\\b"]);
        app.tabs[0].pinned = true;
        app.run(Command::ToggleSplit);
        assert_eq!(app.split_index(), Some(1));
        // Dragging the other side's tab to the front: it can't pass the pinned tab.
        app.run(Command::MoveTab(1, 0));
        assert_eq!(app.tabs[1].path, "C:\\b");
        assert_eq!(app.split_index(), Some(1));
        // F6 twice is back where it began.
        app.run(Command::OtherPane);
        app.run(Command::OtherPane);
        assert_eq!((app.active, app.split_index()), (0, Some(1)));
        // F6 with no split view does nothing.
        app.run(Command::ToggleSplit);
        app.run(Command::OtherPane);
        assert_eq!(app.active, 0);
    }

    #[test]
    fn reopening_split_view_with_both_sides_on_one_folder_adds_no_extra_tab() {
        // Both sides on one folder were saved as two tabs; at start the first is the active one.
        let mut app = with_tabs(&["C:\\"]);
        app.reopen_split("C:\\".into());
        assert_eq!(app.tabs.len(), 2, "the second tab is the other side, not a third one");
        assert_eq!(app.split_index(), Some(1));
        // The other side's folder is gone: the side opens (showing the error) and is saved again.
        let mut app = with_tabs(&[]);
        app.reopen_split("Z:\\deleted folder".into());
        assert_eq!(app.split_index().map(|i| app.tabs[i].path.clone()), Some("Z:\\deleted folder".to_string()));
        assert_eq!(app.snapshot().split_folder.as_deref(), Some("Z:\\deleted folder"));
    }

    #[test]
    fn sending_files_to_a_side_that_is_not_a_folder_starts_nothing() {
        let mut app = with_tabs(&[]);
        app.run(Command::ToggleSplit);
        let other = app.split_index().unwrap();
        app.tabs[other].path = String::new(); // This PC
        app.tabs[0] = tab_with(&["a.txt"]);
        app.tabs[0].select_only_row(0);
        app.run(Command::SendToOtherSide { moving: false });
        app.run(Command::SendToOtherSide { moving: true });
        assert!(!app.history.busy);
        // A file selected: "Open in other side" leaves the other side where it was.
        app.run(Command::OpenInOtherSide);
        assert_eq!(app.tabs[other].path, "");
        // With no split view, the commands do nothing at all.
        app.run(Command::ToggleSplit);
        app.run(Command::SendToOtherSide { moving: true });
        app.run(Command::OpenInOtherSide);
    }

    #[test]
    fn the_wheel_view_stops_at_the_smallest_and_biggest_and_the_folder_keeps_it() {
        let mut a = with_views("", false);
        open(&mut a, "C:\\pics");
        for v in [ViewMode::ExtraLarge, ViewMode::ExtraLarge, ViewMode::Details, ViewMode::Details] {
            a.run(Command::SetView(v));
            assert_eq!(a.tab().view_mode, v);
        }
        a.run(Command::SetView(ViewMode::ExtraLarge));
        // Gone and back (a restart too): that folder shows the biggest view, the others don't.
        open(&mut a, "C:\\other");
        assert_eq!(a.tab().view_mode, ViewMode::Details);
        let mut b = with_views("", false);
        *b.folder_views.lock().unwrap() = a.snapshot().folder_views;
        open(&mut b, "C:\\PICS");
        assert_eq!(b.tab().view_mode, ViewMode::ExtraLarge);
    }

    #[test]
    fn a_wheel_view_in_a_folder_with_a_view_rule_is_for_now_and_custom_views_off_forgets_the_rule() {
        let mut a = with_views("in C:\\pics (\n-large_icons\n)\n", false);
        open(&mut a, "C:\\pics");
        a.run(Command::SetView(ViewMode::ExtraLarge));
        assert!(a.snapshot().folder_views.is_empty(), "under a rule nothing is remembered");
        // Custom views off: the folder is an ordinary one and the view picked is remembered.
        a.run(Command::SetCustomViews(false));
        a.run(Command::SetView(ViewMode::List));
        assert_eq!(a.snapshot().folder_views.len(), 1);
        // On again: the rule wins in that folder.
        a.run(Command::SetCustomViews(true));
        open(&mut a, "C:\\pics");
        assert_eq!(a.tab().view_mode, ViewMode::Large);
        a.run(Command::SetCustomViews(true));
        assert_eq!(a.tab().view_mode, ViewMode::Large);
    }

    #[test]
    fn icon_sizes_between_the_steps_count_as_the_nearest_view_and_the_folder_keeps_them() {
        let mut a = with_views("", false);
        open(&mut a, "C:\\pics");
        a.run(Command::SetIconSize(64));
        assert_eq!((a.tab().view_mode, a.tab().icon_px), (ViewMode::Medium, Some(64.0)));
        a.run(Command::SetIconSize(131)); // on a step: 128
        assert_eq!((a.tab().view_mode, a.tab().icon_px), (ViewMode::Large, Some(128.0)));
        a.run(Command::SetIconSize(96)); // a view's own size: no size of its own
        assert_eq!((a.tab().view_mode, a.tab().icon_px), (ViewMode::Large, None));
        a.run(Command::SetIconSize(200));
        assert_eq!((a.tab().view_mode, a.tab().icon_px), (ViewMode::ExtraLarge, Some(200.0)));
        // Gone and back, and after a restart: the folder shows that size; others don't.
        open(&mut a, "C:\\other");
        assert_eq!((a.tab().view_mode, a.tab().icon_px), (ViewMode::Details, None));
        open(&mut a, "C:\\pics");
        assert_eq!(a.tab().icon_px, Some(200.0));
        let saved = a.snapshot();
        let mut b = with_views("", false);
        *b.folder_views.lock().unwrap() = saved.folder_views;
        *b.folder_sizes.lock().unwrap() = saved.folder_icon_sizes;
        open(&mut b, "C:\\PICS");
        assert_eq!((b.tab().view_mode, b.tab().icon_px), (ViewMode::ExtraLarge, Some(200.0)));
        // A view picked with VIEW: that view's own size again, and the size is forgotten.
        b.run(Command::SetView(ViewMode::ExtraLarge));
        assert_eq!((b.tab().view_mode, b.tab().icon_px), (ViewMode::ExtraLarge, None));
        assert!(b.snapshot().folder_icon_sizes.is_empty());
    }

    #[test]
    fn an_icon_size_in_a_folder_with_a_view_rule_is_for_now() {
        let mut a = with_views("in C:\\pics (\n-large_icons\n)\n", false);
        open(&mut a, "C:\\pics");
        a.run(Command::SetIconSize(120));
        assert_eq!(a.tab().icon_px, Some(120.0));
        assert!(a.snapshot().folder_icon_sizes.is_empty(), "under a rule nothing is remembered");
        open(&mut a, "C:\\other");
        open(&mut a, "C:\\pics");
        assert_eq!((a.tab().view_mode, a.tab().icon_px), (ViewMode::Large, None));
    }
}
