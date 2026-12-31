//! The menus about workspaces (app/workspaces.rs), shared by the sidebar's row and a tab's
//! right-click menu: the list, and what a right-click on one of them offers.

use crate::app::AppState;
use crate::menuicons::MenuIcon;
use crate::settings::Workspace;
use crate::ui::{Command, Effect, Menu, MenuItem, Point};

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
mod tests {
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
