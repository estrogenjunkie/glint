//! Workspaces: the open tabs, saved under a name ("TabSets" in settings.json, their name in older
//! versions). The sidebar's first row shows the one that's open and lists them all; so do a tab's
//! right-click menu and the Command box (crate::app::workspaces has the menus).
//!
//! Opening one puts its tabs in place of the ones open now; Undo in the status bar brings those back.
//! Pinned tabs always stay, so they aren't saved in a workspace. (Older versions saved them too: such
//! a tab opens as an ordinary one, unless a pinned tab already shows its folder.)
//!
//! The tabs from before the first one are kept ("TabsBefore" in settings.json), also while going from one
//! to another and after a restart that brings the tabs back: "Leave workspace" puts them back.
//!
//! The open workspace isn't saved by itself: when its tabs, their sorting or view, or split view
//! aren't as saved, the row shows a dot and the list has "Save changes to ...".

use crate::menu::menuicons::MenuIcon;
use crate::settings::{self, Workspace, sort_key, SavedTab, MAX_WORKSPACES};
use crate::ui::{Command, Effect, Menu, MenuItem, Point};
use super::{AppState, ClosedTab, Tab, CLOSED_TABS_KEPT};

/// How it was before a workspace was opened, added or removed, for the note's Undo.
pub(super) enum Before {
    /// Other tabs were open (the pinned ones are still there).
    Tabs { tabs: Vec<ClosedTab>, closed: Vec<ClosedTab>, active: usize, split: Option<usize>, open: Option<String>, own: Option<Workspace> },
    /// This one was left, and its tabs stayed.
    Left { open: Option<String> },
    /// The tabs with these ids weren't open; tab `active` was in use.
    Added { ids: Vec<u64>, active: u64, open: Option<String> },
    /// This workspace was at `at`.
    Removed { at: usize, workspace: Workspace, open: bool },
}

impl AppState {
    /// The open workspace's place in the list.
    pub fn open_workspace_index(&self) -> Option<usize> {
        let name = self.settings.open_workspace.as_ref()?;
        self.settings.workspaces.iter().position(|w| w.name == *name)
    }

    /// Whether the open workspace isn't as it was saved.
    pub fn workspace_changed(&self) -> bool {
        let Some(w) = self.open_workspace_index().map(|i| &self.settings.workspaces[i]) else { return false };
        let saved = self.tabs_to_open(w);
        let now: Vec<&Tab> = self.tabs.iter().filter(|t| !t.pinned).collect();
        now.len() != saved.len() || now.iter().zip(&saved).any(|(t, (_, s))| !is_as_saved(t, s)) || self.split_index().is_some() != w.split.is_some()
    }

    /// The tabs opening `w` opens, each with its place in it: all but the pinned ones an older version
    /// saved whose folder a pinned tab shows already.
    pub fn tabs_to_open<'a>(&self, w: &'a Workspace) -> Vec<(usize, &'a SavedTab)> {
        w.tabs.iter().enumerate().filter(|(_, s)| !(s.pinned && self.tabs.iter().any(|t| t.pinned && same_folder(&t.path, &s.path)))).collect()
    }

    /// The open tabs as a workspace called `name`; None when every tab is pinned.
    fn as_workspace(&self, name: &str) -> Option<Workspace> {
        let mine: Vec<usize> = (0..self.tabs.len()).filter(|&i| !self.tabs[i].pinned).collect();
        let place = |i: usize| mine.iter().position(|&m| m == i);
        let (mut active, mut split) = (self.active, self.split_index());
        // Working in a pinned tab beside one that's saved: the saved one is the tab to come back to.
        if let (true, Some(other)) = (self.tabs[active].pinned, split.filter(|&i| !self.tabs[i].pinned)) {
            (active, split) = (other, Some(active));
        }
        let mut all = self.snapshot().tabs;
        let tabs: Vec<SavedTab> = mine.iter().map(|&i| std::mem::replace(&mut all[i], SavedTab::from_path(""))).collect();
        (!tabs.is_empty()).then(|| Workspace { name: name.to_string(), tabs, active: place(active).unwrap_or(0), split: split.map(|i| self.tabs[i].path.clone()), pinned_in_use: None })
    }

    /// The open tabs as the ones to go back to from a workspace, also when they're all pinned.
    fn own_tabs(&self) -> Workspace {
        let pinned = Some(self.tab()).filter(|t| t.pinned).map(|t| t.path.clone());
        let split = self.split_index().map(|i| self.tabs[i].path.clone());
        Workspace { pinned_in_use: pinned, ..self.as_workspace("").unwrap_or(Workspace { split, ..Default::default() }) }
    }

    /// The name offered for a new workspace: "Workspace 1", "Workspace 2"…
    pub(super) fn workspace_suggestion(&self) -> String {
        (1..).map(|n| format!("Workspace {n}")).find(|n| !self.workspace_name_taken(n, None)).unwrap_or_default()
    }

    /// Whether a workspace (other than the one called `but`) has this name.
    pub(super) fn workspace_name_taken(&self, name: &str, but: Option<&str>) -> bool {
        self.settings.workspaces.iter().any(|w| Some(w.name.as_str()) != but && w.name.to_lowercase() == name.to_lowercase())
    }

    /// Why the open tabs can't become a new workspace, if they can't.
    pub(super) fn cant_save_workspace(&self) -> Option<String> {
        if self.tabs.iter().all(|t| t.pinned) {
            Some(ALL_PINNED.into())
        } else if self.settings.workspaces.len() >= MAX_WORKSPACES {
            Some(format!("There can be {MAX_WORKSPACES} workspaces. Remove one first."))
        } else {
            None
        }
    }

    /// The form's yes: the open tabs are a workspace called `name`, and it's the open one.
    pub(super) fn save_workspace(&mut self, name: &str) {
        let Some(w) = self.as_workspace(name) else { return };
        self.settings.workspaces.push(w);
        self.settings.open_workspace = Some(name.to_string());
        self.say(format!("Saved the tabs as \u{201c}{name}\u{201d}."));
    }

    /// "Save changes to ...".
    pub(super) fn save_workspace_changes(&mut self) {
        let Some(i) = self.open_workspace_index() else { return };
        let name = self.settings.workspaces[i].name.clone();
        let Some(w) = self.as_workspace(&name) else { return self.say(ALL_PINNED) };
        self.settings.workspaces[i] = w;
        self.say(format!("Saved \u{201c}{name}\u{201d}."));
    }

    pub(super) fn rename_workspace(&mut self, from: &str, to: &str) {
        let Some(w) = self.settings.workspaces.iter_mut().find(|w| w.name == from) else { return };
        w.name = to.to_string();
        if self.settings.open_workspace.as_deref() == Some(from) {
            self.settings.open_workspace = Some(to.to_string());
        }
        if from != to {
            self.say(format!("Renamed \u{201c}{from}\u{201d} to \u{201c}{to}\u{201d}."));
        }
    }

    /// Takes over what other Glint windows did to the workspaces. False: nothing new.
    pub fn take_workspaces(&mut self, found: &settings::FoundWorkspaces) -> bool {
        let Some(new) = settings::with_found(&self.settings.workspaces, found) else { return false };
        let old = std::mem::replace(&mut self.settings.workspaces, new);
        // The one open here got another name there: it's still the open one. The same for the one Undo
        // goes back to.
        let new = &self.settings.workspaces;
        let renamed = |name: &str| {
            let was = old.iter().find(|w| w.name == name).filter(|_| !new.iter().any(|w| w.name == name))?;
            let known = |name: &str| old.iter().any(|w| w.name == name);
            new.iter().find(|w| !known(&w.name) && (&w.tabs, w.active, &w.split) == (&was.tabs, was.active, &was.split)).map(|w| w.name.clone())
        };
        let undone = match &mut self.workspace_undo {
            Some(Before::Tabs { open, .. } | Before::Left { open } | Before::Added { open, .. }) => Some(open),
            _ => None,
        };
        for open in [Some(&mut self.settings.open_workspace), undone].into_iter().flatten() {
            if let Some(name) = open.as_deref().and_then(renamed) {
                *open = Some(name);
            }
        }
        true
    }

    /// Opens workspace `i` in place of the tabs open now (pinned tabs stay).
    pub(super) fn open_workspace(&mut self, i: usize) {
        let Some(w) = self.settings.workspaces.get(i).cloned() else { return };
        if self.open_workspace_index() == Some(i) && !self.workspace_changed() {
            return self.say(format!("\u{201c}{}\u{201d} is already open.", w.name));
        }
        if self.tabs_to_open(&w).is_empty() && !self.tabs.iter().any(|t| t.pinned) {
            return;
        }
        // From one workspace to another, the tabs from before the first stay the ones to go back to.
        // (Also when that one was removed since, or another's tabs were added: they still wait.)
        let own = self.settings.tabs_before.clone().or_else(|| Some(self.own_tabs()));
        let any_closed = self.tabs.iter().any(|t| !t.pinned);
        let before = self.swap_tabs(&w);
        self.settings.open_workspace = Some(w.name.clone());
        self.settings.tabs_before = own;
        self.say_workspace(format!("Opened \u{201c}{}\u{201d}.{}", w.name, if any_closed { " Your other tabs were closed." } else { "" }), before);
    }

    /// Whether there's a workspace to leave: one is open, or tabs from before one still wait (it was
    /// removed, or its tabs were mixed with another's).
    pub fn can_leave_workspace(&self) -> bool {
        self.open_workspace_index().is_some() || self.settings.tabs_before.is_some()
    }

    /// "Leave workspace": the tabs from before it are back. One made from the tabs that were open anyway
    /// only stops being the open one.
    pub(super) fn leave_workspace(&mut self) {
        if !self.can_leave_workspace() {
            return;
        }
        let name = self.open_workspace_index().map(|i| self.settings.workspaces[i].name.clone());
        let left = name.map_or_else(String::new, |n| format!("Left \u{201c}{n}\u{201d}. "));
        match self.settings.tabs_before.clone() {
            Some(own) => {
                let before = self.swap_tabs(&own);
                self.settings.tabs_before = None;
                if let Some(folder) = &own.pinned_in_use {
                    self.use_pinned(folder);
                }
                self.say_workspace(format!("{left}Your own tabs are back."), before);
            }
            None => {
                let open = self.settings.open_workspace.take();
                self.say_workspace(format!("{left}Your tabs stay open."), Before::Left { open });
            }
        }
    }

    /// Back in the pinned tab at `folder`, if there still is one; split view keeps its two sides.
    fn use_pinned(&mut self, folder: &str) {
        let Some(i) = self.tabs.iter().position(|t| t.pinned && same_folder(&t.path, folder)) else { return };
        if self.split_index() == Some(i) {
            self.split = Some(self.tab().id);
        }
        self.active = i;
        if self.split.is_some() {
            self.split_last = self.tab().id;
        }
        self.read_shown();
    }

    /// Puts the tabs of `w` in place of the ones open now (pinned tabs stay), with no workspace open;
    /// returns how it was.
    fn swap_tabs(&mut self, w: &Workspace) -> Before {
        let new: Vec<(usize, SavedTab)> = self.tabs_to_open(w).into_iter().map(|(n, s)| (n, s.clone())).collect();
        let tabs: Vec<ClosedTab> = self.tabs.iter().enumerate().filter(|(_, t)| !t.pinned).map(|(n, t)| ClosedTab::of(n, t)).collect();
        let before = Before::Tabs { tabs: tabs.clone(), closed: self.closed.clone(), active: self.active, split: self.split_index(), open: self.settings.open_workspace.take(), own: self.settings.tabs_before.clone() };
        // Closed from the right, as "Close other tabs" does, so Ctrl+Shift+T brings them back in place.
        self.closed.extend(tabs.into_iter().rev());
        self.closed.drain(..self.closed.len().saturating_sub(CLOSED_TABS_KEPT));
        self.tabs.retain(|t| t.pinned);
        self.split = None;
        let ids = self.add_saved(&new);
        if self.tabs.is_empty() {
            // (Only pinned tabs were open before, and none is pinned any more.)
            let tab = self.make_tab(self.settings.home_place());
            self.tabs.push(tab);
        }
        let first = new.iter().position(|(n, _)| *n == w.active).unwrap_or(0);
        self.active = ids.get(first).and_then(|id| self.tabs.iter().position(|t| t.id == *id)).unwrap_or(0);
        if let Some(folder) = &w.split {
            self.show_in_split(folder);
        }
        self.read_shown();
        before
    }

    /// Opens the tabs of workspace `i` after the ones open now, and shows the one it was saved in.
    pub(super) fn add_workspace(&mut self, i: usize) {
        let Some(w) = self.settings.workspaces.get(i).cloned() else { return };
        let new: Vec<(usize, SavedTab)> = self.tabs_to_open(&w).into_iter().map(|(n, s)| (n, s.clone())).collect();
        if new.is_empty() {
            return self.say(format!("The tabs of \u{201c}{}\u{201d} are already open.", w.name));
        }
        let active = self.tab().id;
        let ids = self.add_saved(&new);
        let first = new.iter().position(|(n, _)| *n == w.active).unwrap_or(0);
        self.active = self.tabs.iter().position(|t| t.id == ids[first]).unwrap_or(self.active);
        self.read_shown();
        // (These tabs are two workspaces' now, so neither is the open one.)
        let before = Before::Added { ids, active, open: self.settings.open_workspace.take() };
        self.say_workspace(format!("Added \u{201c}{}\u{201d} to your tabs.", w.name), before);
    }

    pub(super) fn remove_workspace(&mut self, i: usize) {
        if i >= self.settings.workspaces.len() {
            return;
        }
        let open = self.open_workspace_index() == Some(i);
        let workspace = self.settings.workspaces.remove(i);
        if open {
            self.settings.open_workspace = None;
        }
        self.say_workspace(format!("Removed \u{201c}{}\u{201d}. Its folders are safe.", workspace.name), Before::Removed { at: i, workspace, open });
    }

    /// The Undo after a workspace's note.
    pub(super) fn undo_workspace(&mut self) {
        let Some(before) = self.workspace_undo.take() else { return };
        match before {
            Before::Tabs { tabs, closed, active, split, open, own } => {
                self.tabs.retain(|t| t.pinned);
                for t in tabs {
                    self.put_back(t);
                }
                if self.tabs.is_empty() {
                    let tab = self.make_tab(self.settings.home_place());
                    self.tabs.push(tab);
                }
                self.closed = closed;
                self.active = active.min(self.tabs.len() - 1);
                self.split = split.filter(|&i| i != self.active).and_then(|i| self.tabs.get(i)).map(|t| t.id);
                self.split_last = self.tab().id;
                self.settings.open_workspace = open;
                self.settings.tabs_before = own;
                self.read_shown();
                self.say("Your tabs are back.");
            }
            Before::Left { open } => {
                self.settings.open_workspace = open;
                self.say(match self.open_workspace_index() {
                    Some(i) => format!("\u{201c}{}\u{201d} is open again.", self.settings.workspaces[i].name),
                    None => "That workspace is gone.".to_string(),
                });
            }
            Before::Added { ids, active, open } => {
                let mine = |t: &Tab| ids.contains(&t.id);
                if self.tabs.iter().all(mine) {
                    return self.say("Those are the only tabs left.");
                }
                self.tabs.retain(|t| !mine(t));
                self.active = self.tabs.iter().position(|t| t.id == active).unwrap_or(self.tabs.len() - 1);
                self.settings.open_workspace = open;
                self.say("Your tabs are back.");
            }
            Before::Removed { at, workspace, open } => {
                let name = workspace.name.clone();
                if self.workspace_name_taken(&name, None) {
                    // (Another Glint window has saved one with its name since.)
                    return self.say("That name is already used.");
                }
                let at = at.min(self.settings.workspaces.len());
                self.settings.workspaces.insert(at, workspace);
                if open {
                    self.settings.open_workspace = Some(name.clone());
                }
                self.say(format!("\u{201c}{name}\u{201d} is back."));
            }
        }
    }

    /// New tabs for these saved ones, last in the row and not read yet; returns their ids.
    fn add_saved(&mut self, saved: &[(usize, SavedTab)]) -> Vec<u64> {
        saved
            .iter()
            .map(|(_, s)| {
                let mut tab = self.make_tab(s.path.clone());
                tab.sort = sort_key(s.sort_column);
                tab.descending = s.sort_descending;
                if let Some(v) = s.view {
                    tab.set_own_view(v);
                }
                let id = tab.id;
                self.tabs.push(tab);
                id
            })
            .collect()
    }

    /// Split view, its other side showing the tab at `folder` (or a neighbour when there's none).
    fn show_in_split(&mut self, folder: &str) {
        let mut others: Vec<usize> = (0..self.tabs.len()).filter(|&i| i != self.active).collect();
        others.sort_by_key(|&i| self.tabs[i].pinned);
        match others.iter().copied().find(|&i| same_folder(&self.tabs[i].path, folder)).or(others.first().copied()) {
            Some(i) => {
                self.split = Some(self.tabs[i].id);
                self.split_last = self.tab().id;
            }
            None => self.reopen_split(folder.to_string()),
        }
    }

    /// Reads the tabs on screen that weren't read yet. (Here, before the note is shown: reading a
    /// folder takes the last note away.)
    fn read_shown(&mut self) {
        self.ensure_loaded(self.active);
        if let Some(i) = self.split_index() {
            self.ensure_loaded(i);
        }
    }

    fn say_workspace(&mut self, text: String, before: Before) {
        self.say_undoable(text);
        self.workspace_undo = Some(before);
    }
}

const ALL_PINNED: &str = "Pinned tabs always stay, so there's nothing to save. Open another tab first.";

/// Whether a tab is still as `s` saved it.
fn is_as_saved(t: &Tab, s: &SavedTab) -> bool {
    same_folder(&t.path, &s.path) && t.sort == sort_key(s.sort_column) && t.descending == s.sort_descending && s.view.is_none_or(|v| v == t.own_view)
}

fn same_folder(a: &str, b: &str) -> bool {
    let key = |p: &str| p.trim_end_matches('\\').to_lowercase();
    a == b || key(a) == key(b)
}

// ---------------------------------------------------------------- the menus

// The menus about workspaces (app/workspaces.rs), shared by the sidebar's row and a tab's
// right-click menu: the list, and what a right-click on one of them offers.

/// The menus' ids, clear of the ids of the menus they're part of. Each is for workspace n: + n.
const OPEN: u32 = 10_000;
/// A right-click on one in the list: its own menu.
const MORE: u32 = 10_100;
const ADD: u32 = 10_200;
const RENAME: u32 = 10_300;
const REMOVE: u32 = 10_400;
const SAVE_CHANGES: u32 = 10_500;
const SAVE_AS: u32 = 10_501;
const LEAVE: u32 = 10_502;
const END: u32 = 10_503;

/// The longest name a menu shows whole, in letters.
const NAME_MAX: usize = 48;

/// Every workspace with how many tabs it has, a tick at the open one; a right-click on one opens
/// its own menu.
pub fn list(app: &AppState) -> Vec<MenuItem> {
    let open = app.open_workspace_index();
    let item = |(n, w): (usize, &Workspace)| {
        let tabs = match app.tabs_to_open(w).len() {
            1 => "1 tab".to_string(),
            n => format!("{n} tabs"),
        };
        MenuItem::new(OPEN + n as u32, &format!("{}\t{tabs}", label(&w.name))).checked(open == Some(n)).right_click(MORE + n as u32)
    };
    app.settings.workspaces.iter().enumerate().map(item).collect()
}

/// "Save changes to ..." (when there are any), "Save tabs as a workspace…" and "Leave workspace" (in one).
pub fn saving(app: &AppState) -> Vec<MenuItem> {
    let changed = app.open_workspace_index().filter(|_| app.workspace_changed()).map(|i| MenuItem::new(SAVE_CHANGES, &format!("Save changes to {}", label(&app.settings.workspaces[i].name))));
    let leave = app.can_leave_workspace().then(|| MenuItem::new(LEAVE, "Leave workspace"));
    changed.into_iter().chain([MenuItem::new(SAVE_AS, "Save tabs as a workspace\u{2026}")]).chain(leave).collect()
}

/// What can be done with workspace `n`.
pub fn about(n: usize) -> Vec<MenuItem> {
    let n = n as u32;
    vec![
        MenuItem::new(OPEN + n, "Open").icon(MenuIcon::Open),
        MenuItem::new(ADD + n, "Add to open tabs").icon(MenuIcon::NewTab),
        MenuItem::separator(),
        MenuItem::new(RENAME + n, "Rename").icon(MenuIcon::Rename),
        MenuItem::new(REMOVE + n, "Remove").icon(MenuIcon::Delete),
    ]
}

/// What a pick in one of these menus does (None: it isn't one of theirs). `tag`: the menu's, for the
/// menu a right-click opens at `mouse`.
pub fn pick(id: u32, tag: u32, mouse: Point) -> Option<Effect> {
    let n = |from: u32| (id - from) as usize;
    Some(match id {
        OPEN..MORE => Effect::Command(Command::OpenWorkspace(n(OPEN))),
        MORE..ADD => Effect::Menu(Menu { tag, at: mouse, items: about(n(MORE)), right_aligned: false }),
        ADD..RENAME => Effect::Command(Command::AddWorkspace(n(ADD))),
        RENAME..REMOVE => Effect::Command(Command::RenameWorkspace(n(RENAME))),
        REMOVE..SAVE_CHANGES => Effect::Command(Command::RemoveWorkspace(n(REMOVE))),
        SAVE_CHANGES => Effect::Command(Command::SaveWorkspaceChanges),
        SAVE_AS => Effect::Command(Command::SaveWorkspace),
        LEAVE..END => Effect::Command(Command::LeaveWorkspace),
        _ => return None,
    })
}

/// A name as a menu shows it: not too long, and its "&" as itself.
fn label(name: &str) -> String {
    let short = if name.chars().count() > NAME_MAX { format!("{}\u{2026}", name.chars().take(NAME_MAX - 1).collect::<String>().trim_end()) } else { name.to_string() };
    short.replace('\t', " ").replace('&', "&&")
}

#[cfg(test)]
mod menu_tests {
    use super::*;
    use crate::settings::{SavedTab, Settings};

    fn app(names: &[&str]) -> AppState {
        let workspaces = names.iter().map(|n| Workspace { name: n.to_string(), tabs: vec![SavedTab::from_path("C:\\")], ..Default::default() }).collect();
        AppState::for_tests(Settings { workspaces, ..Default::default() })
    }

    #[test]
    fn the_list_ticks_the_open_one_and_counts_tabs() {
        let mut a = app(&["Work", "R&D"]);
        a.settings.workspaces[0].tabs.push(SavedTab::from_path("C:\\b"));
        a.settings.open_workspace = Some("R&D".into());
        let items = list(&a);
        assert_eq!(items.iter().map(|i| (i.label.as_str(), i.checked)).collect::<Vec<_>>(), [("Work\t2 tabs", false), ("R&&D\t1 tab", true)]);
        assert_eq!(saving(&a).iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), ["Save tabs as a workspace\u{2026}", "Leave workspace"], "nothing changed");
        a.tabs[0].path = "C:\\elsewhere".into();
        assert_eq!(saving(&a)[0].label, "Save changes to R&&D");
    }

    /// The count is what opening it opens: not a tab that's pinned here already.
    #[test]
    fn a_tab_that_is_pinned_already_is_not_counted() {
        let mut a = app(&["Old"]);
        a.settings.workspaces[0].tabs.push(SavedTab { pinned: true, ..SavedTab::from_path("D:\\pinned") });
        assert_eq!(list(&a)[0].label, "Old\t2 tabs");
        a.tabs[0].path = "D:\\pinned".into();
        a.tabs[0].pinned = true;
        assert_eq!(list(&a)[0].label, "Old\t1 tab");
    }

    #[test]
    fn a_long_name_is_cut_in_a_menu() {
        let long = "\u{e6}\u{1F600}".repeat(200);
        let a = app(&[&long]);
        assert!(list(&a)[0].label.split('\t').next().unwrap().chars().count() <= NAME_MAX);
    }

    #[test]
    fn each_pick_is_for_its_own_workspace() {
        let at = Point::new(5.0, 6.0);
        let command = |id| match pick(id, 1, at) {
            Some(Effect::Command(c)) => c,
            _ => panic!("no command for {id}"),
        };
        let last = crate::settings::MAX_WORKSPACES - 1;
        let Some(Effect::Menu(m)) = pick(MORE + last as u32, 7, at) else { panic!("a right-click opens a menu") };
        assert_eq!((m.tag, m.at), (7, at));
        let does: Vec<Command> = m.items.iter().filter(|i| i.id != 0).map(|i| command(i.id)).collect();
        assert_eq!(does, [Command::OpenWorkspace(last), Command::AddWorkspace(last), Command::RenameWorkspace(last), Command::RemoveWorkspace(last)]);
        assert_eq!(command(SAVE_CHANGES), Command::SaveWorkspaceChanges);
        assert_eq!(command(SAVE_AS), Command::SaveWorkspace);
        assert_eq!(command(LEAVE), Command::LeaveWorkspace);
        assert!(pick(5, 1, at).is_none() && pick(END, 1, at).is_none());
    }
}
