#[test]
fn ctrl_wheel_goes_through_details_list_then_icon_sizes_in_small_steps() {
    use super::zoom_step;
    use crate::settings::ViewMode as V;
    use crate::ui::{Command as C, Effect as E};
    let z = |m, px, up| match zoom_step(m, px, up, 48.0, 256.0, 8.0) {
        E::Command(C::SetView(v)) => format!("{v:?}"),
        E::Command(C::SetIconSize(px)) => px.to_string(),
        _ => "-".into(),
    };
    assert_eq!(z(V::Details, None, true), "List");
    assert_eq!(z(V::Tree, None, true), "List");
    assert_eq!(z(V::Details, None, false), "-");
    assert_eq!(z(V::List, None, true), "48");
    assert_eq!(z(V::List, None, false), "Details");
    assert_eq!(z(V::Medium, Some(48.0), true), "56");
    assert_eq!(z(V::Medium, Some(48.0), false), "List");
    assert_eq!(z(V::Large, Some(96.0), false), "88");
    assert_eq!(z(V::ExtraLarge, Some(252.0), true), "256");
    assert_eq!(z(V::ExtraLarge, Some(256.0), true), "-");
}

use super::*;
use std::sync::Arc;

fn file(name: &str) -> Entry {
    Entry {
        name: name.into(),
        lower: name.to_lowercase().into(),
        kind: EntryKind::File,
        size: 1,
        modified: 0,
        created: 0,
        attributes: 0,
        about: crate::folder::FileType::new(folder::extension(name), Arc::from("File")),
        rare: None,
    }
}

/// In an archive inside another one, F2 says why it can't rename and opens no name box; a
/// slow click does nothing. In the outer archive F2 renames.
#[test]
fn f2_inside_an_archive_glint_cant_change_says_why() {
    use std::io::Write;
    let dir = std::env::temp_dir().join(format!("glint-list-test-nested-rename-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let zip_of = |entries: &[(&str, &[u8])]| {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, data) in entries {
            w.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap().into_inner()
    };
    let zip = format!("{}\\Photos.zip", dir.display());
    std::fs::write(&zip, zip_of(&[("a.txt", b"a"), ("inner.zip", &zip_of(&[("c.txt", b"c")]))])).unwrap();
    let mut app = AppState::for_tests(crate::settings::Settings::default());
    let open = |app: &mut AppState, inner: &str| {
        let full = if inner.is_empty() { zip.clone() } else { format!("{zip}\\{inner}") };
        let listed = crate::archive::read(&zip, inner, &full);
        let t = &mut app.tabs[0];
        t.path = full;
        crate::app::apply_listing(t, listed);
        t.selected = vec![false; t.folder.entries.len()];
        t.selected[0] = true;
        t.focus = Some(0);
    };
    let ctx = Ctx { hwnd: HWND::default(), scale: 1.0, now: 0.0, maximized: false, active: true };
    let f2 = 0x71;
    let mut list = ListView::new();
    list.layout(Rect::new(0.0, 0.0, 600.0, 300.0), &ctx, &app);
    open(&mut app, "inner.zip");
    let _ = list.key_down(&ctx, f2, crate::ui::Mods::default(), &mut app);
    assert!(list.rename.is_none(), "no name box");
    assert_eq!(app.note(), Some(crate::archive::NESTED_NOTE));
    list.slow = Some(SlowClick { tab_id: app.tab().id, index: 0, armed: true });
    let _ = list.slow_click_due(&ctx, &mut app);
    assert!(list.rename.is_none(), "a slow click doesn't rename there either");
    // In the archive itself F2 goes on to the name box (which needs a window, so a test sees
    // only that nothing is said).
    open(&mut app, "");
    app.say("before");
    let _ = list.key_down(&ctx, f2, crate::ui::Mods::default(), &mut app);
    assert_eq!(app.note(), Some("before"), "renaming goes on in the outer archive");
    // Its Size column says "Unpacked size": it has room for those words, while an ordinary
    // folder's keeps its own width.
    list.layout(Rect::new(0.0, 0.0, 1000.0, 300.0), &ctx, &app);
    let size_w = |list: &ListView| list.cols.iter().find(|p| p.col == Col::Size).map(|p| p.w);
    assert_eq!(size_w(&list), Some(UNPACKED_W));
    app.tabs[0].path = dir.display().to_string();
    app.tabs[0].folder.path = dir.display().to_string();
    list.layout(Rect::new(0.0, 0.0, 1000.0, 300.0), &ctx, &app);
    assert_eq!(size_w(&list), Some(Col::Size.default_width()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn names_keep_their_extension_unless_asked() {
    let e = file("report.pdf");
    assert_eq!(shown_name(&e, false), "report.pdf");
    // A name that is only an extension, or has none, stays whole either way.
    assert_eq!(shown_name(&file(".gitignore"), true), ".gitignore");
    assert_eq!(shown_name(&file("README"), true), "README");
    let folder = Entry { kind: EntryKind::Folder, ..file("my.folder") };
    assert_eq!(shown_name(&folder, true), "my.folder");
}

#[test]
fn search_results_show_where_they_are() {
    let mut e = file("a.txt");
    e.set_target("C:\\Work\\2024\\Taxes\\a.txt".into());
    assert_eq!(relative_folder(&e, "C:\\Work"), "2024\\Taxes");
    assert_eq!(relative_folder(&e, "c:\\work\\"), "2024\\Taxes", "capitals and a trailing backslash don't matter");
    assert_eq!(relative_folder(&e, "C:\\Wor"), "C:\\Work\\2024\\Taxes", "a folder that only starts the same");
    e.set_target("C:\\Work\\a.txt".into());
    assert_eq!(relative_folder(&e, "C:\\Work"), "", "right in the folder searched");
    e.set_target("C:\\a.txt".into());
    assert_eq!(relative_folder(&e, "C:\\"), "");
    e.set_target("C:\\x\\a.txt".into());
    assert_eq!(relative_folder(&e, "C:\\"), "x");
}

/// A tab on a search of C:\\t (`dupes`: for duplicate files) that has found `found` so far.
/// A folder where everything is hidden reads as empty: hidden items and protected system files
/// are never offered there (they only show through Settings).
#[test]
fn hidden_items_are_never_offered() {
    // (Windows' hidden and system attributes.)
    let (hidden, protected) = (0x2, 0x2 | 0x4);
    let said = |items: &[(&str, u32)], show_hidden: bool| {
        let mut tab = Tab::new(1, "C:\\t".into());
        tab.folder.path = "C:\\t".into();
        tab.folder.entries = items.iter().map(|(n, a)| Entry { attributes: *a, ..file(n) }).collect();
        tab.selected = vec![false; items.len()];
        tab.show_hidden = show_hidden;
        tab.rebuild_view();
        ListView::message(&tab, false)
    };
    let ini = [("desktop.ini", protected)];
    assert_eq!(said(&ini, true).as_deref(), Some("This folder is empty."));
    assert_eq!(said(&ini, false).as_deref(), Some("This folder is empty."));
    let both = [("desktop.ini", protected), ("notes.txt", hidden)];
    assert_eq!(said(&both, false).as_deref(), Some("This folder is empty."));
    assert_eq!(said(&both, true), None, "the hidden one shows");
    assert_eq!(said(&[("notes.txt", hidden)], false).as_deref(), Some("This folder is empty."));
}

fn searching(dupes: bool, done: bool, found: &[&str]) -> Tab {
    let mut tab = Tab::new(1, "C:\\t".into());
    tab.folder.path = "C:\\t".into();
    let mut search = crate::search::test_search("C:\\t");
    search.query = "report".into();
    search.done = done;
    search.dupes = dupes.then(Default::default);
    tab.search = Some(search);
    tab.folder.entries = found.iter().map(|n| Entry { rare: crate::folder::Rare::at(format!("C:\\t\\{n}")), ..file(n) }).collect();
    tab.selected = vec![false; found.len()];
    tab.rebuild_view();
    tab
}

/// Find duplicates with nothing to show: "Checking for duplicate files…" while it runs, "No
/// duplicate files found." when it ended with none - not the name search's words.
#[test]
fn a_duplicate_search_with_nothing_to_show_says_so_in_its_own_words() {
    let said = |tab: &Tab| ListView::message(tab, false);
    assert_eq!(said(&searching(true, false, &[])).as_deref(), Some("Checking for duplicate files\u{2026}"));
    assert_eq!(said(&searching(true, true, &[])).as_deref(), Some("No duplicate files found."));
    // The words are the status bar's (dupes.rs keeps them for both).
    assert_eq!(said(&searching(true, false, &[])).as_deref(), Some(crate::search::dupes::CHECKING));
    assert_eq!(said(&searching(true, true, &[])).as_deref(), Some(crate::search::dupes::NONE_FOUND));
    // A search for names keeps its own.
    assert_eq!(said(&searching(false, false, &[])).as_deref(), Some("Searching\u{2026}"));
    assert_eq!(said(&searching(false, true, &[])).as_deref(), Some("Nothing called \u{201c}report\u{201d} here or in the folders inside."));
    // Sets on screen: nothing to say, running or done.
    let sets = ["a #1.txt", "b \u{130}\u{f1} \u{1F600}.txt"];
    assert_eq!(said(&searching(true, false, &sets)), None);
    assert_eq!(said(&searching(true, true, &sets)), None);
    // Found some, and the search bar hides them all: while it runs it is still checking; once
    // done it didn't end with none, so it reads as in any folder.
    for (done, expected) in [(false, "Checking for duplicate files\u{2026}"), (true, "No items match \u{201c}zzz\u{201d}.")] {
        let mut tab = searching(true, done, &sets);
        tab.filter = "zzz".into();
        tab.rebuild_view();
        assert_eq!(said(&tab).as_deref(), Some(expected));
        // The search bar emptied again: the sets are back.
        tab.filter.clear();
        tab.rebuild_view();
        assert_eq!(said(&tab), None);
    }
    // The folder itself couldn't be read: that is said, as for any search.
    let mut gone = searching(true, true, &[]);
    if let Some(s) = gone.search.as_mut() {
        s.listing = crate::folder::Folder { path: "C:\\t".into(), error: Some("This folder is gone.".into()), ..Default::default() };
    }
    assert_eq!(said(&gone).as_deref(), Some("This folder is gone."));
    // A slow folder on its way comes first, and a scan given up (Esc) leaves the folder's own words.
    assert_eq!(ListView::message(&searching(true, false, &[]), true).as_deref(), Some("Loading\u{2026}"));
    let mut back = searching(true, false, &[]);
    back.search = None;
    back.path = "C:\\t".into();
    assert_eq!(said(&back).as_deref(), Some("This folder is empty."));
}

/// Find duplicates for real, in a folder without any: the list says it is checking, then that
/// none were found. Asked twice in a row, or given up half way (Esc), it
/// never says so wrongly.
#[test]
fn find_duplicates_says_it_is_checking_then_that_it_found_none() {
    let dir = std::env::temp_dir().join(format!("glint-list-test-no-dupes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    for (name, content) in [("a.txt", "one"), ("b.txt", "three"), ("sub\\c.txt", "a longer one")] {
        std::fs::write(dir.join(name), content).unwrap();
    }
    let mut app = AppState::for_tests(crate::settings::Settings::default());
    // The folder on screen, read as it is when the menu is used.
    let path = dir.to_string_lossy().replace('/', "\\");
    app.tabs[0].path = path.clone();
    crate::app::apply_listing(&mut app.tabs[0], folder::read(&path));
    app.tabs[0].load_ms = Some(1.0);
    assert_eq!((app.tab().view.len(), ListView::message(app.tab(), false)), (3, None));
    // Takes in what the background threads send until `until` holds (or 20 seconds pass).
    let wait = |app: &mut AppState, until: &dyn Fn(&AppState) -> bool| {
        let start = std::time::Instant::now();
        while !until(app) && start.elapsed().as_secs() < 20 {
            app.receive();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        until(app)
    };
    let done = |app: &AppState| app.tab().search.as_ref().is_some_and(|s| s.done);
    // Asked twice in a row: the second search is the one that counts.
    for _ in 0..2 {
        app.run(Command::FindDuplicates);
        // (No passing note: it would still say "Checking…" after a quick scan had ended.)
        assert_eq!(app.note(), None);
        assert!(done(&app) || ListView::message(app.tab(), false).as_deref() == Some("Checking for duplicate files\u{2026}"));
    }
    assert!(wait(&mut app, &done), "the search ends");
    assert_eq!(ListView::message(app.tab(), false).as_deref(), Some("No duplicate files found."));
    // Esc: back to the folder and its items.
    app.run(Command::EndDuplicates);
    assert!(app.tab().search.is_none());
    assert_eq!((app.tab().view.len(), ListView::message(app.tab(), false)), (3, None));
    // Given up half way: nothing is said about duplicates, then or once its results would have come.
    app.run(Command::FindDuplicates);
    app.run(Command::EndDuplicates);
    assert_eq!((app.tab().view.len(), ListView::message(app.tab(), false)), (3, None));
    let settled = std::time::Instant::now();
    wait(&mut app, &|_| settled.elapsed().as_millis() > 300);
    assert!(app.tab().search.is_none());
    assert_eq!((app.tab().view.len(), ListView::message(app.tab(), false)), (3, None));
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Letters typed together jump to a name starting with them; when none does, the last letter
/// starts again on its own instead of doing nothing (File Explorer stops there).
#[test]
fn a_letter_that_matches_nothing_together_starts_again() {
    let entry = |name: &str| Entry {
        name: name.into(),
        lower: name.to_lowercase().into(),
        kind: EntryKind::File,
        size: 0,
        modified: 0,
        created: 0,
        attributes: 0,
        about: crate::folder::FileType::new(String::new(), Arc::from("File")),
        rare: None,
    };
    let mut tab = Tab::new(1, "C:\\x".into());
    let folder = crate::folder::Folder { path: "C:\\x".into(), entries: ["apple.txt", "banana.txt", "berry.txt", "cherry.txt"].map(entry).to_vec(), ..Default::default() };
    crate::app::apply_listing(&mut tab, folder);
    let mut list = ListView::new();
    let name = |t: &Tab| t.focus.map(|i| t.folder.entries[i].name.clone());
    assert!(list.jump_to_typed(&mut tab, 'b', 0.0));
    assert!(list.jump_to_typed(&mut tab, 'e', 0.2));
    assert_eq!(name(&tab).as_deref(), Some("berry.txt"), "\"be\" together");
    assert!(list.jump_to_typed(&mut tab, 'c', 0.4));
    assert_eq!(name(&tab).as_deref(), Some("cherry.txt"), "no \"bec\": c on its own");
    assert!(list.jump_to_typed(&mut tab, 'h', 0.6));
    assert_eq!(name(&tab).as_deref(), Some("cherry.txt"), "and on from there: \"ch\"");
}

/// A cut file fades only itself: search results and duplicates of the same name elsewhere don't.
#[test]
fn only_the_cut_file_fades_not_others_of_its_name() {
    let mut tab = Tab::new(1, "C:\\Work".into());
    tab.folder.path = "C:\\Work".into();
    let cut: std::collections::HashSet<String> = ["notes.txt".to_string(), "\u{1F600} é.txt".to_string()].into();
    let at = |name: &str, path: Option<&str>| Entry { rare: crate::folder::Rare::new(path.map(str::to_string), 0), ..file(name) };
    let is = |e: &Entry| ListView::is_cut(&tab, Some(&cut), e);
    assert!(is(&at("notes.txt", None)), "the folder's own item");
    assert!(is(&at("Notes.TXT", None)), "by its lower-case name");
    assert!(is(&at("notes.txt", Some("C:\\Work\\notes.txt"))), "the result that is the cut file");
    assert!(is(&at("notes.txt", Some("c:\\work\\notes.txt"))), "capitals don't matter");
    assert!(!is(&at("notes.txt", Some("C:\\Work\\a\\notes.txt"))), "same name, another folder");
    assert!(!is(&at("notes.txt", Some("C:\\Workshop\\notes.txt"))), "a folder that only starts the same");
    assert!(!is(&at("notes.txt", Some("D:\\notes.txt"))));
    assert!(is(&at("\u{1F600} é.txt", Some("C:\\Work\\\u{1F600} é.txt"))));
    assert!(!is(&at("\u{1F600} é.txt", Some("C:\\Work\\b\\\u{1F600} é.txt"))));
    assert!(!is(&at("other.txt", None)));
    assert!(!ListView::is_cut(&tab, None, &at("notes.txt", None)), "nothing cut");
}

/// Home's page scrolls with the wheel (its height is the page's, not the rows').
#[test]
fn home_scrolls() {
    let _turn = media::test_turn(); // (ticking forgets the media values another test reads)
    let mut app = AppState::for_tests(crate::settings::Settings::default());
    let names: Vec<String> = (0..65).map(|i| format!("f{i}.txt")).collect();
    let entries = names.iter().map(|n| Entry { rare: crate::folder::Rare::at(format!("C:\\x\\{n}")), ..file(n) }).collect();
    let parts = crate::home::recent::Parts { pinned: 6, recent: 6, favorites: 65 };
    let folder = crate::folder::Folder { path: crate::home::recent::LOCATION.into(), entries, home: Some(Box::new(parts)), ..Default::default() };
    crate::app::apply_listing(&mut app.tabs[0], folder);
    let mut list = ListView::new();
    let ctx = Ctx { hwnd: HWND::default(), scale: 1.0, now: 0.0, maximized: false, active: true };
    list.layout(Rect::new(0.0, 0.0, 600.0, 300.0), &ctx, &app);
    list.tick(0.0, &mut app);
    assert!(list.home_on, "Home's page shows");
    let tab = &app.tabs[0];
    list.home.layout = home::layout(592.0, parts, tab.folder.entries.len(), &list.home, |i| tab.row_of(i).is_some());
    assert!(list.home.layout.height > 600.0, "the page is taller than the list: {}", list.home.layout.height);
    let e = MouseEvent { pos: Point::new(100.0, 100.0), button: MouseButton::Middle, mods: crate::ui::Mods::default(), wheel: -3.0 };
    let _ = list.wheel(&Ctx { now: 1.0, ..ctx }, &e, &mut app);
    list.tick(2.0, &mut app);
    let scrolled = app.tabs[0].scroll;
    assert!(scrolled > 0.0, "scrolled down");
    // A list that was never given room (split view's hidden half) doesn't scroll it back.
    let mut hidden = ListView::new();
    hidden.tick(3.0, &mut app);
    list.tick(3.0, &mut app);
    assert_eq!(app.tabs[0].scroll, scrolled, "still scrolled");
}

/// A preview opens beside large icons: fewer fit in a line, and the list stays where it was, with the
/// selected picture in sight. Closed again, it's back at the same place.
#[test]
fn the_list_keeps_its_place_when_it_gets_narrower() {
    let _turn = media::test_turn();
    let mut app = AppState::for_tests(crate::settings::Settings::default());
    let folder = crate::folder::Folder { path: "C:\\x".into(), entries: (0..10_000).map(|i| file(&format!("{i:05}.png"))).collect(), ..Default::default() };
    crate::app::apply_listing(&mut app.tabs[0], folder);
    app.tabs[0].view_mode = crate::settings::ViewMode::Large;
    let mut list = ListView::new();
    let ctx = Ctx { hwnd: HWND::default(), scale: 1.0, now: 0.0, maximized: false, active: true };
    let frame = |list: &mut ListView, app: &mut AppState, w: f32, now: f64| {
        list.layout(Rect::new(0.0, 0.0, w, 700.0), &ctx, app);
        list.tick(now, app);
        (list.geo(app.tab()).per_line, list.geo(app.tab()).first_shown(app.tab().scroll), app.tab().scroll)
    };
    let (wide, ..) = frame(&mut list, &mut app, 1400.0, 0.0);
    assert_eq!(list.flow, Flow::Grid);
    app.tabs[0].focus = Some(9_000);
    app.tabs[0].reveal_focus = true;
    let (_, top, scroll) = frame(&mut list, &mut app, 1400.0, 1.0);
    let mut now = 1.0;
    for w in [1300.0, 1100.0, 900.0, 700.0] {
        now += 0.1;
        let (n, first, scroll) = frame(&mut list, &mut app, w, now);
        assert!(n < wide, "fewer beside each other");
        assert!(list.geo(app.tab()).shows(9_000, scroll), "the selected one is in sight, {w} wide");
        assert!(first.abs_diff(9_000) < 60, "{w} wide: at {first}");
    }
    let (n, back, scrolled) = frame(&mut list, &mut app, 1400.0, 2.0);
    assert_eq!(n, wide);
    assert!(back.abs_diff(top) <= wide && (scrolled - scroll).abs() < 300.0, "{top} {scroll}, now {back} {scrolled}");
    // At the very top it stays at the top.
    app.tabs[0].focus = None;
    app.tabs[0].scroll = 0.0;
    frame(&mut list, &mut app, 1400.0, 3.0);
    assert_eq!(frame(&mut list, &mut app, 700.0, 3.1).2, 0.0);
}

/// Moving the mouse over the list asks for a new frame only when what is lit up changes:
/// another row, a column title, the scroll bar, Home's tiles; drags and bands always do.
#[test]
fn hovering_redraws_only_when_the_highlight_changes() {
    let _turn = media::test_turn();
    let mut app = AppState::for_tests(crate::settings::Settings::default());
    let names: Vec<String> = (0..200).map(|i| format!("f{i} \u{1F600}.txt")).collect();
    let folder = crate::folder::Folder { path: "C:\\x".into(), entries: names.iter().map(|n| file(n)).collect(), ..Default::default() };
    crate::app::apply_listing(&mut app.tabs[0], folder);
    let mut list = ListView::new();
    let ctx = Ctx { hwnd: HWND::default(), scale: 1.0, now: 0.0, maximized: false, active: true };
    list.layout(Rect::new(0.0, 0.0, 600.0, 400.0), &ctx, &app);
    list.tick(0.0, &mut app);
    list.take_size(&app);
    list.place_columns(&app);
    assert_eq!(list.flow, Flow::Rows);
    let ev = |x: f32, y: f32| MouseEvent { pos: Point::new(x, y), button: MouseButton::Left, mods: crate::ui::Mods::default(), wheel: 0.0 };
    let paint = |list: &mut ListView, app: &AppState| list.painted_hover = list.hover_key(app.tab());
    let redraws = |list: &mut ListView, app: &mut AppState, x: f32, y: f32| matches!(list.mouse_move(&ctx, &ev(x, y), app), Effect::Redraw);
    let area = list.rows_area();
    let row_h = list.geo(app.tab()).cell(1, 0.0).y - list.geo(app.tab()).cell(0, 0.0).y;
    let y0 = list.geo(app.tab()).cell(0, 0.0).y + 2.0;
    // Onto the first row: lit up.
    assert!(redraws(&mut list, &mut app, 100.0, y0));
    paint(&mut list, &app);
    assert_eq!(list.painted_hover.item, Some(0));
    // Along the same row: nothing new to draw.
    for dx in 1..30 {
        assert!(!redraws(&mut list, &mut app, 100.0 + dx as f32, y0 + (dx % 3) as f32), "moved {dx} along row 0");
    }
    // To the next row: drawn again, once.
    assert!(redraws(&mut list, &mut app, 100.0, y0 + row_h));
    paint(&mut list, &app);
    assert!(!redraws(&mut list, &mut app, 120.0, y0 + row_h + 1.0));
    // Not painted yet since a change: still asks (the frame shows the old one).
    assert!(redraws(&mut list, &mut app, 100.0, y0 + 2.0 * row_h));
    assert!(redraws(&mut list, &mut app, 101.0, y0 + 2.0 * row_h));
    paint(&mut list, &app);
    // Up to the column titles, from one to another.
    let header = list.header();
    let cols: Vec<(f32, f32)> = list.cols.iter().map(|c| (c.x, c.w)).collect();
    assert!(redraws(&mut list, &mut app, cols[0].0 + 10.0, header.y + header.h / 2.0));
    paint(&mut list, &app);
    assert!(list.painted_hover.column.is_some());
    assert!(!redraws(&mut list, &mut app, cols[0].0 + 12.0, header.y + header.h / 2.0));
    if cols.len() > 1 {
        assert!(redraws(&mut list, &mut app, cols[1].0 + cols[1].1 / 2.0, header.y + header.h / 2.0));
        paint(&mut list, &app);
    }
    // Near the scroll bar: its thumb lights up.
    let near = area.right() - 2.0;
    if list.thumb(app.tab()).is_some() {
        assert!(redraws(&mut list, &mut app, near, area.y + 50.0));
        paint(&mut list, &app);
        assert!(list.painted_hover.track);
        assert!(!redraws(&mut list, &mut app, near, area.y + 51.0));
    }
    // Scrolled under a still pointer: the next frame paints the new row, and moving on that
    // row after it needs nothing more.
    assert!(redraws(&mut list, &mut app, 100.0, y0));
    paint(&mut list, &app);
    app.tabs[0].scroll = 3.0 * row_h;
    assert_ne!(list.hover_key(app.tab()), list.painted_hover, "another row under it now");
    paint(&mut list, &app);
    assert!(!redraws(&mut list, &mut app, 101.0, y0));
    // A press that becomes a band, and a column edge dragged: every move draws.
    list.band = Some(Band { tab_id: app.tabs[0].id, start: Point::new(500.0, y0), now: Point::new(500.0, y0), base: vec![false; 200], base_keys: Default::default(), base_of: 0, active: false, at: 0.0 });
    assert!(!matches!(list.mouse_move(&ctx, &ev(501.0, y0), &mut app), Effect::None));
    app.tabs[0].scroll = 0.0;
    list.band = Some(Band { tab_id: app.tabs[0].id, start: Point::new(500.0, y0), now: Point::new(500.0, y0), base: vec![false; 200], base_keys: Default::default(), base_of: 0, active: false, at: 0.0 });
    assert!(redraws(&mut list, &mut app, 501.0, y0), "a press not yet a band");
    assert!(matches!(list.mouse_move(&ctx, &ev(560.0, y0 + 60.0), &mut app), Effect::Animate), "a band");
    list.band = None;
    list.drag = Drag::Bar;
    assert!(redraws(&mut list, &mut app, 102.0, y0));
    list.drag = Drag::None;
    // Leaving: the highlight goes.
    assert!(matches!(list.mouse_leave(&ctx, &mut app), Effect::Redraw));
    assert_eq!(list.hover_key(app.tab()).item, None);
}

/// Home: tiles, lines and the chevrons light up one by one, not on every pixel.
#[test]
fn hovering_home_redraws_only_when_the_spot_changes() {
    let _turn = media::test_turn();
    let mut app = AppState::for_tests(crate::settings::Settings::default());
    let names: Vec<String> = (0..30).map(|i| format!("f{i}.txt")).collect();
    let entries = names.iter().map(|n| Entry { rare: crate::folder::Rare::at(format!("C:\\x\\{n}")), ..file(n) }).collect();
    let parts = crate::home::recent::Parts { pinned: 6, recent: 6, favorites: 30 };
    let folder = crate::folder::Folder { path: crate::home::recent::LOCATION.into(), entries, home: Some(Box::new(parts)), ..Default::default() };
    crate::app::apply_listing(&mut app.tabs[0], folder);
    let mut list = ListView::new();
    let ctx = Ctx { hwnd: HWND::default(), scale: 1.0, now: 0.0, maximized: false, active: true };
    list.layout(Rect::new(0.0, 0.0, 600.0, 300.0), &ctx, &app);
    list.tick(0.0, &mut app);
    assert!(list.home_on);
    let tab = &app.tabs[0];
    list.home.layout = home::layout(600.0 - SCROLL_GUTTER.min(12.0), parts, tab.folder.entries.len(), &list.home, |i| tab.row_of(i).is_some());
    let ev = |p: Point| MouseEvent { pos: p, button: MouseButton::Left, mods: crate::ui::Mods::default(), wheel: 0.0 };
    let spots: Vec<(home::Spot, Rect)> = list.home.layout.spots.clone();
    let mut lit = 0;
    for (spot, rc) in spots.iter().filter(|(_, rc)| rc.bottom() < 290.0 && rc.w > 6.0 && rc.h > 6.0).take(12) {
        let inside = Point::new(rc.x + rc.w / 2.0, rc.y + rc.h / 2.0);
        let moved = matches!(list.mouse_move(&ctx, &ev(inside), &mut app), Effect::Redraw);
        if moved {
            lit += 1;
        }
        list.painted_hover = list.hover_key(app.tab());
        assert_eq!(list.painted_hover.spot, Some(*spot));
        assert!(matches!(list.mouse_move(&ctx, &ev(Point::new(inside.x + 1.0, inside.y + 1.0)), &mut app), Effect::None), "{spot:?} again");
    }
    assert!(lit >= 2, "spots lit up: {lit}");
}

/// Home with the search bar matching nothing: a click on "Clear search" empties the search bar
/// and everything shows again; the link has a hand and lights up; nothing else there clears it.
#[test]
fn home_clear_search_empties_the_search_bar() {
    let _turn = media::test_turn();
    let mut app = AppState::for_tests(crate::settings::Settings::default());
    let names: Vec<String> = (0..12).map(|i| format!("f{i} \u{1F600}.txt")).collect();
    let entries = names.iter().map(|n| Entry { rare: crate::folder::Rare::at(format!("C:\\x\\{n}")), ..file(n) }).collect();
    let parts = crate::home::recent::Parts { pinned: 6, recent: 6, favorites: 10 };
    let folder = crate::folder::Folder { path: crate::home::recent::LOCATION.into(), entries, home: Some(Box::new(parts)), ..Default::default() };
    app.tabs[0].path = crate::home::recent::LOCATION.into();
    crate::app::apply_listing(&mut app.tabs[0], folder);
    let mut list = ListView::new();
    let ctx = Ctx { hwnd: HWND::default(), scale: 1.0, now: 0.0, maximized: false, active: true };
    list.layout(Rect::new(10.0, 40.0, 600.0, 300.0), &ctx, &app);
    list.tick(0.0, &mut app);
    assert!(list.home_on);
    // The page as the last frame drew it: the words, and the link after them when they show.
    let frame = |list: &mut ListView, app: &AppState| {
        let tab = app.tab();
        list.home.layout = home::layout(592.0, parts, tab.folder.entries.len(), &list.home, |i| tab.row_of(i).is_some());
        let said = home::note(tab, parts, list.home.favorites);
        if matches!(said, Some(home::Note::NoMatch(_))) {
            home::place_clear_search(&mut list.home.layout, 180.0, 70.0);
        }
        list.painted_hover = list.hover_key(tab);
        said
    };
    let link = |list: &ListView| list.home.layout.spots.iter().find(|(s, _)| *s == home::Spot::ClearSearch).map(|&(_, rc)| Point::new(10.0 + rc.x + rc.w / 2.0, 40.0 + rc.y + rc.h / 2.0));
    let ev = |pos: Point, button: MouseButton| MouseEvent { pos, button, mods: crate::ui::Mods::default(), wheel: 0.0 };
    assert_eq!((frame(&mut list, &app), link(&list)), (None, None), "nothing typed: no words, no link");
    // Twice over: typed, cleared by the link, typed again.
    for typed in ["test", "#\u{130}\u{f1} \u{1F600}\u{1F600}"] {
        assert!(app.run(Command::SetFilter(typed.into())));
        assert!(app.tab().view.is_empty() && app.tab().search.is_none(), "Home is searched as it is");
        assert_eq!(frame(&mut list, &app), Some(home::Note::NoMatch(format!("No items on Home match \u{201c}{typed}\u{201d}."))));
        let at = link(&list).expect("the link shows");
        // The words before it, and the empty page under it, are not the link.
        let words = Point::new(at.x - 100.0, at.y);
        assert_eq!((list.cursor(at, &app), list.cursor(words, &app)), (CursorKind::Hand, CursorKind::Arrow));
        assert!(!matches!(list.mouse_down(&ctx, &ev(words, MouseButton::Left), &mut app), Effect::Command(_)));
        let _ = list.mouse_up(&ctx, &ev(words, MouseButton::Left), &mut app);
        assert!(!matches!(list.mouse_down(&ctx, &ev(at, MouseButton::Right), &mut app), Effect::Command(Command::SetFilter(_))), "only the left button");
        let _ = list.mouse_up(&ctx, &ev(at, MouseButton::Right), &mut app);
        assert_eq!(app.tab().filter, typed);
        // Moving onto it lights it up (one new frame), moving along it doesn't ask again.
        list.painted_hover = HoverKey::default();
        assert!(matches!(list.mouse_move(&ctx, &ev(at, MouseButton::Left), &mut app), Effect::Redraw));
        list.painted_hover = list.hover_key(app.tab());
        assert_eq!(list.painted_hover.spot, Some(home::Spot::ClearSearch));
        assert!(matches!(list.mouse_move(&ctx, &ev(Point::new(at.x + 2.0, at.y), MouseButton::Left), &mut app), Effect::None));
        // The click: the search bar's own command, with nothing in it.
        let effect = list.mouse_down(&ctx, &ev(at, MouseButton::Left), &mut app);
        let Effect::Command(Command::SetFilter(text)) = effect else { panic!("the link clears the search bar") };
        assert_eq!(text, "");
        assert!(app.run(Command::SetFilter(text)));
        assert_eq!((app.tab().filter.as_str(), app.tab().view.len()), ("", 12));
        assert_eq!((frame(&mut list, &app), link(&list)), (None, None), "everything is back, the link is gone");
        // Where the link was is the page again: a tile, here.
        assert_eq!(list.cursor(at, &app), CursorKind::Arrow);
        let under = list.row_at(app.tab(), at).and_then(|row| app.tab().index_at(row)).expect("a tile is back where the link was");
        // The link clicked twice in a row (a double-click) opens nothing: only later clicks do.
        assert!(matches!(list.mouse_up(&ctx, &ev(at, MouseButton::Left), &mut app), Effect::None));
        assert!(matches!(list.double_click(&ctx, &ev(at, MouseButton::Left), &mut app), Effect::None), "the link's second click opens nothing");
        let later = Ctx { hwnd: HWND::default(), scale: 1.0, now: 60.0, maximized: false, active: true };
        assert!(matches!(list.double_click(&later, &ev(at, MouseButton::Left), &mut app), Effect::Command(Command::OpenEntry(i)) if i == under));
    }
    // Scrolled, the link is where it was drawn.
    assert!(app.run(Command::SetFilter("test".into())));
    frame(&mut list, &app);
    list.home.layout.height = 900.0;
    app.tabs[0].scroll = 30.0;
    let at = link(&list).expect("the link shows");
    assert_eq!(list.cursor(Point::new(at.x, at.y - 30.0), &app), CursorKind::Hand);
    assert!(matches!(list.mouse_down(&ctx, &ev(Point::new(at.x, at.y - 30.0), MouseButton::Left), &mut app), Effect::Command(Command::SetFilter(t)) if t.is_empty()));
}

/// The Apps key on Home opens the menu at the chosen tile or line, scrolled or not.
#[test]
fn home_keyboard_menu_opens_at_the_item() {
    let _turn = media::test_turn();
    let mut app = AppState::for_tests(crate::settings::Settings::default());
    let names: Vec<String> = (0..65).map(|i| format!("f{i} \u{1F600}.txt")).collect();
    let entries = names.iter().map(|n| Entry { rare: crate::folder::Rare::at(format!("C:\\x\\{n}")), ..file(n) }).collect();
    let parts = crate::home::recent::Parts { pinned: 6, recent: 6, favorites: 65 };
    let folder = crate::folder::Folder { path: crate::home::recent::LOCATION.into(), entries, home: Some(Box::new(parts)), ..Default::default() };
    crate::app::apply_listing(&mut app.tabs[0], folder);
    let mut list = ListView::new();
    let ctx = Ctx { hwnd: HWND::default(), scale: 1.0, now: 0.0, maximized: false, active: true };
    list.layout(Rect::new(10.0, 40.0, 600.0, 300.0), &ctx, &app);
    list.tick(0.0, &mut app);
    assert!(list.home_on);
    let tab = &app.tabs[0];
    list.home.layout = home::layout(592.0, parts, tab.folder.entries.len(), &list.home, |i| tab.row_of(i).is_some());
    for (index, scroll) in [(0usize, 0.0f32), (3, 0.0), (8, 0.0), (40, 0.0), (60, 0.0)] {
        let tab = &mut app.tabs[0];
        tab.scroll = scroll;
        let row = tab.row_of(index).expect("shown");
        list.reveal(tab, row);
        let at = list.item_menu_at(tab, row);
        let rc = list.home.layout.rect_of(index).expect("on the page");
        let s = tab.scroll;
        // Just above the menu's corner is the item itself, on screen.
        let probe = Point::new(at.x, at.y - 2.0);
        assert!(list.rect.contains(probe), "item {index}: {at:?} in {:?}", list.rect);
        assert_eq!(list.home.layout.spot_at(list.home_point(tab, probe)), Some(home::Spot::Item(index)), "item {index} at {rc:?}, scroll {s}: menu {at:?}");
    }
}

#[test]
fn a_name_typed_before_loses_the_hidden_extension() {
    assert_eq!(strip_extension("draft.PDF", ".pdf"), "draft");
    assert_eq!(strip_extension("draft", ".pdf"), "draft");
    assert_eq!(strip_extension("é.pdf", ".pdf"), "é");
    assert_eq!(strip_extension("x", ""), "x");
}

/// A theme with the wallpaper settings given (the rest standard).
fn wall_theme(fit: WallpaperFit, at: (f32, Option<f32>), zoom: f32, size: Option<f32>, offset: (f32, f32)) -> Theme {
    let mut t = Theme::dark();
    (t.wallpaper_fit, t.wallpaper_at, t.wallpaper_at_y, t.wallpaper_zoom, t.wallpaper_size, t.wallpaper_offset) = (fit, at.0, at.1, zoom, size, offset);
    t
}

fn once(d: Option<WallDraw>) -> (Rect, Rect) {
    match d {
        Some(WallDraw::Once { dest, src }) => (dest, src),
        other => panic!("not once: {other:?}"),
    }
}

#[test]
fn wallpapers_are_placed_as_the_skin_says() {
    let area = Rect::new(0.0, 0.0, 400.0, 400.0);
    let pic = (200.0, 100.0);
    let standard = (1.0, None);
    // Filling: as big as covers it (4 times), its right side and top in view.
    let (dest, src) = once(wallpaper_layout(area, pic, &wall_theme(WallpaperFit::Fill, standard, 1.0, None, (0.0, 0.0)), 1.0));
    assert_eq!((dest, src), (area, Rect::new(100.0, 0.0, 100.0, 100.0)));
    // Whole: all of it (twice as big), half way down.
    let (dest, src) = once(wallpaper_layout(area, pic, &wall_theme(WallpaperFit::Whole, standard, 1.0, None, (0.0, 0.0)), 1.0));
    assert_eq!((dest, src), (Rect::new(0.0, 100.0, 400.0, 200.0), Rect::new(0.0, 0.0, 200.0, 100.0)));
    // Stretch: all of it, to the area's shape; a size doesn't change that.
    let (dest, src) = once(wallpaper_layout(area, pic, &wall_theme(WallpaperFit::Stretch, standard, 1.0, Some(0.25), (0.0, 0.0)), 1.0));
    assert_eq!((dest, src), (area, Rect::new(0.0, 0.0, 200.0, 100.0)));
    // Actual: its own size in the screen's pixels (at 200%: half as many DIPs), right, half way down.
    let (dest, _) = once(wallpaper_layout(area, pic, &wall_theme(WallpaperFit::Actual, standard, 1.0, None, (0.0, 0.0)), 0.5));
    assert_eq!(dest, Rect::new(300.0, 175.0, 100.0, 50.0));
    // A size: half the area's width, its shape kept; the zoom on top; then the offset.
    let (dest, _) = once(wallpaper_layout(area, pic, &wall_theme(WallpaperFit::Actual, (0.0, Some(0.0)), 1.0, Some(0.5), (0.0, 0.0)), 1.0));
    assert_eq!(dest, Rect::new(0.0, 0.0, 200.0, 100.0));
    let (dest, _) = once(wallpaper_layout(area, pic, &wall_theme(WallpaperFit::Actual, (0.0, Some(0.0)), 1.5, Some(0.5), (20.0, -10.0)), 1.0));
    assert_eq!(dest, Rect::new(20.0, 0.0, 300.0, 140.0), "moved 20 across and 10 up, its top cut off");
    // Percentages: 25% across, 75% down.
    let (dest, _) = once(wallpaper_layout(area, pic, &wall_theme(WallpaperFit::Actual, (0.25, Some(0.75)), 1.0, None, (0.0, 0.0)), 1.0));
    assert_eq!(dest, Rect::new(50.0, 225.0, 200.0, 100.0));
    // Moved all the way off: nothing to draw.
    assert_eq!(wallpaper_layout(area, pic, &wall_theme(WallpaperFit::Actual, standard, 1.0, None, (2000.0, 0.0)), 1.0), None);
    assert_eq!(wallpaper_layout(area, pic, &wall_theme(WallpaperFit::Fill, standard, 1.0, None, (0.0, -2000.0)), 1.0), None);
}

#[test]
fn awkward_wallpapers_still_place_sensibly() {
    let standard = (1.0, None);
    let plain = |fit| wall_theme(fit, standard, 1.0, None, (0.0, 0.0));
    // A 1 x 1 picture filling a huge area.
    let huge = Rect::new(0.0, 0.0, 100_000.0, 60_000.0);
    let (dest, src) = once(wallpaper_layout(huge, (1.0, 1.0), &plain(WallpaperFit::Fill), 1.0));
    assert_eq!(dest, huge);
    assert!(src.w > 0.0 && src.w <= 1.0 && src.h > 0.0 && src.h <= 1.0, "{src:?}");
    // An area smaller than the picture, at its own size: its right side, half way down, shows.
    let small = Rect::new(50.0, 50.0, 10.0, 10.0);
    let (dest, src) = once(wallpaper_layout(small, (4000.0, 3000.0), &plain(WallpaperFit::Actual), 1.0));
    assert_eq!((dest, src), (small, Rect::new(3990.0, 1495.0, 10.0, 10.0)));
    // Tiles: from where the picture would sit, as big as zoomed (a sixth, at -500).
    let area = Rect::new(10.0, 20.0, 300.0, 200.0);
    match wallpaper_layout(area, (1.0, 1.0), &wall_theme(WallpaperFit::Tile, (0.0, Some(0.0)), 1.0 / 6.0, None, (0.0, 0.0)), 1.0) {
        Some(WallDraw::Tiled { fill, origin, tile }) => {
            assert_eq!((fill, origin), (area, Point::new(10.0, 20.0)));
            assert!((tile.0 - 1.0 / 6.0).abs() < 1e-6 && (tile.1 - 1.0 / 6.0).abs() < 1e-6, "{tile:?}");
        }
        other => panic!("{other:?}"),
    }
    // Tiles moved by the offset, and placed from the right side, half way down.
    match wallpaper_layout(area, (64.0, 32.0), &wall_theme(WallpaperFit::Tile, standard, 1.0, None, (5.0, -5.0)), 1.0) {
        Some(WallDraw::Tiled { origin, tile, .. }) => assert_eq!((origin, tile), (Point::new(10.0 + 300.0 - 64.0 + 5.0, 20.0 + (200.0 - 32.0) / 2.0 - 5.0), (64.0, 32.0))),
        other => panic!("{other:?}"),
    }
    // Nothing to place: no picture, or no room.
    assert_eq!(wallpaper_layout(area, (0.0, 10.0), &plain(WallpaperFit::Fill), 1.0), None);
    assert_eq!(wallpaper_layout(Rect::new(0.0, 0.0, 0.0, 100.0), (10.0, 10.0), &plain(WallpaperFit::Fill), 1.0), None);
    assert_eq!(wallpaper_layout(area, (10.0, 10.0), &plain(WallpaperFit::Tile), 0.0), None, "no size at all");
    // Split view: both halves are given the same area, so they place it the same.
    let both = Rect::new(0.0, 0.0, 800.0, 400.0);
    let theme = plain(WallpaperFit::Whole);
    assert_eq!(wallpaper_layout(both, (300.0, 200.0), &theme, 1.0), wallpaper_layout(both, (300.0, 200.0), &theme, 1.0));
}

#[test]
fn a_wallpapers_fade_runs_in_from_each_edge() {
    use crate::render::fade_stops;
    assert_eq!(fade_stops(0.1), [(0.0, 0.0), (0.1, 1.0), (0.9, 1.0), (1.0, 0.0)]);
    assert_eq!(fade_stops(0.5), [(0.0, 0.0), (0.5, 1.0), (0.5, 1.0), (1.0, 0.0)], "the most: fades from the middle");
    assert_eq!(fade_stops(0.9), fade_stops(0.5));
    assert_eq!(fade_stops(-1.0), fade_stops(0.0));
    assert!(fade_stops(0.3).windows(2).all(|p| p[0].0 <= p[1].0), "stops in order");
}

/// A folder of files (odd names among them, each created at another time) with every column
/// switched on, Image dimensions and Duration too; `size` is the "Size" setting.
fn every_column(size: ListSize) -> AppState {
    let mut settings = crate::settings::Settings::default();
    settings.columns = OPTIONAL.iter().map(|c| c.key().to_string()).collect();
    settings.size = size;
    let mut app = AppState::for_tests(settings);
    let long = format!("{}.txt", "n".repeat(300));
    let names = ["a #1.txt", "\u{130}\u{f1} \u{1F600}.jpg", long.as_str(), "b.mp4"];
    let entries = names.iter().enumerate().map(|(i, n)| Entry { created: (10 - i) as u64, ..file(n) }).collect();
    crate::app::apply_listing(&mut app.tabs[0], crate::folder::Folder { path: "C:\\t".into(), entries, ..Default::default() });
    app.tabs[0].media_here.dims = true;
    app.tabs[0].media_here.length = true;
    app
}

/// The columns `list` shows once laid out `w` wide (Name first).
fn shown_at(list: &mut ListView, app: &AppState, w: f32) -> Vec<Col> {
    let ctx = Ctx { hwnd: HWND::default(), scale: 1.0, now: 0.0, maximized: false, active: true };
    list.layout(Rect::new(0.0, 0.0, w, 400.0), &ctx, app);
    list.cols.iter().map(|p| p.col).collect()
}

const EVERY: [Col; 7] = [Col::Name, Col::Modified, Col::Created, Col::Type, Col::Size, Col::Dimensions, Col::Length];

/// A list too narrow for every column leaves them out one by one - Date created, Image dimensions,
/// Duration, Type, Size and Date modified last - so Name stays readable, never Name itself; made
/// wide again it has them all back, at every width the same ones as on the way down.
#[test]
fn a_narrow_list_leaves_the_least_useful_columns_out_and_brings_them_back() {
    let app = every_column(ListSize::Medium);
    let mut list = ListView::new();
    assert_eq!(shown_at(&mut list, &app, 1200.0), EVERY.to_vec(), "wide: all of them");
    assert_eq!(list.text_growth(), 1.0);
    // Widths: 150 each for the dates and Type, 90 Size, 135 Image dimensions, 80 Duration; Name
    // keeps 250 and the scroll bar 14. Where each one first goes, narrowing a pixel at a time:
    let mut down = Vec::new();
    let mut went = Vec::new();
    for w in (0..=1200).rev() {
        let cols = shown_at(&mut list, &app, w as f32);
        assert_eq!(cols[0], Col::Name, "at {w}");
        let hidden: Vec<Col> = EVERY.iter().copied().filter(|c| !cols.contains(c)).collect();
        // Always the first few of the order, and the shown ones in their usual order.
        assert!(DROP_ORDER.iter().filter(|c| EVERY.contains(c)).take(hidden.len()).all(|c| hidden.contains(c)), "at {w}: {hidden:?}");
        assert_eq!(cols, EVERY.iter().copied().filter(|c| cols.contains(c)).collect::<Vec<_>>());
        if hidden.len() > went.len() {
            assert_eq!(hidden.len(), went.len() + 1, "one at a time");
            went.push(w);
        }
        if cols.len() > 1 {
            assert!(list.cols[0].w >= READABLE_NAME, "at {w}: Name is {}", list.cols[0].w);
        }
        down.push(cols);
    }
    assert_eq!(went, vec![1018, 868, 733, 653, 503, 413]);
    // Wider again: the same columns at each width, all of them back at the end.
    for w in 0..=1200 {
        assert_eq!(shown_at(&mut list, &app, w as f32), down[1200 - w], "at {w}");
    }
    assert_eq!(shown_at(&mut list, &app, 1019.0), EVERY.to_vec());
    // Odd widths: nothing breaks, and Name is always there.
    for w in [0.0, 0.5, 13.0, 1e6, 1e9] {
        let cols = shown_at(&mut list, &app, w);
        assert_eq!(cols[0], Col::Name, "at {w}");
        assert!(list.cols.iter().all(|p| p.w.is_finite() && p.w >= 0.0), "at {w}");
    }
    assert_eq!(shown_at(&mut list, &app, 0.0), vec![Col::Name]);
    assert_eq!(shown_at(&mut list, &app, 1e9), EVERY.to_vec());
}

/// Each half of split view decides by its own width, and the Columns setting and the widths
/// saved in settings.json stay as they were.
#[test]
fn each_half_of_split_view_leaves_columns_out_by_its_own_width() {
    let app = every_column(ListSize::Medium);
    let before = app.settings.clone();
    let (mut wide, mut narrow) = (ListView::new(), ListView::new());
    let widths = wide.column_widths();
    // Both halves laid out, again and again, as the window is drawn.
    for _ in 0..2 {
        assert_eq!(shown_at(&mut wide, &app, 1100.0), EVERY.to_vec());
        assert_eq!(shown_at(&mut narrow, &app, 600.0), vec![Col::Name, Col::Modified, Col::Size]);
    }
    assert_eq!(app.settings, before, "nothing written to the settings");
    assert_eq!(app.settings.columns.len(), 6);
    assert_eq!((wide.column_widths(), narrow.column_widths()), (widths.clone(), widths));
}

/// Large rows have bigger text and wider columns: Name keeps a readable width at that size too.
#[test]
fn large_rows_leave_columns_out_sooner() {
    let app = every_column(ListSize::Large);
    let mut list = ListView::new();
    let _ = shown_at(&mut list, &app, 1200.0);
    let grow = list.text_growth();
    assert!(grow > 1.0, "bigger text: {grow}");
    assert!(shown_at(&mut list, &app, 1019.0).len() < EVERY.len(), "too narrow at this size");
    // All of them need 1005 (Name 250 and the rest 755) that much wider, and the scroll bar.
    let all = (SCROLL_GUTTER + 1005.0 * grow).ceil() + 1.0;
    assert_eq!(shown_at(&mut list, &app, all), EVERY.to_vec());
    for w in (0..=all as i32).rev().step_by(7) {
        let cols = shown_at(&mut list, &app, w as f32);
        if cols.len() > 1 {
            assert!(list.cols[0].w >= READABLE_NAME * grow - 0.01, "at {w}: Name is {}", list.cols[0].w);
        }
    }
}

/// Dragging a column's edge: the columns stay the ones they were while the mouse is down (the
/// edge stays under it, even if the window changes size), and making a column wider stops
/// where it would push another out.
#[test]
fn widening_a_column_never_pushes_another_out() {
    let mut app = every_column(ListSize::Medium);
    let ctx = Ctx { hwnd: HWND::default(), scale: 1.0, now: 0.0, maximized: false, active: true };
    let mut list = ListView::new();
    let at_900 = shown_at(&mut list, &app, 900.0);
    assert_eq!(at_900, vec![Col::Name, Col::Modified, Col::Type, Col::Size, Col::Dimensions, Col::Length]);
    let ty = list.cols.iter().find(|p| p.col == Col::Type).copied().unwrap();
    list.drag = Drag::Column { col: Col::Type, start_x: ty.x, start_w: ty.w };
    let ev = MouseEvent { pos: Point::new(ty.x - 500.0, 10.0), button: MouseButton::Left, mods: crate::ui::Mods::default(), wheel: 0.0 };
    let _ = list.mouse_move(&ctx, &ev, &mut app);
    let ty_now = list.cols.iter().find(|p| p.col == Col::Type).unwrap().w;
    assert_eq!(ty_now, 900.0 - SCROLL_GUTTER - READABLE_NAME - (150.0 + 90.0 + DIMENSIONS_W + 80.0), "as wide as there is room for");
    assert_eq!(list.cols.iter().map(|p| p.col).collect::<Vec<_>>(), at_900);
    // The window narrowed while the mouse is still down: no column goes yet.
    assert_eq!(shown_at(&mut list, &app, 700.0), at_900);
    // Let go, at the same width: still all there; narrower, they go as before.
    list.drag = Drag::None;
    assert_eq!(shown_at(&mut list, &app, 900.0), at_900);
    assert!(list.cols[0].w >= READABLE_NAME);
    assert!(shown_at(&mut list, &app, 700.0).len() < at_900.len());
}

/// The same with large rows, whose columns are shown wider than they're remembered: a column
/// dragged as wide as it goes and let go leaves the list showing the columns it showed, at
/// every width (the widths are multiplied back up, which must not come out a hair too wide).
#[test]
fn widening_a_column_of_large_rows_never_pushes_another_out() {
    let ctx = Ctx { hwnd: HWND::default(), scale: 1.0, now: 0.0, maximized: false, active: true };
    for size in [ListSize::Large, ListSize::Medium, ListSize::Small] {
        let mut app = every_column(size);
        for step in 0..1200 {
            let w = 520.0 + step as f32 * 0.61;
            let before = shown_at(&mut ListView::new(), &app, w);
            for col in before.iter().copied().filter(|c| *c != Col::Name) {
                let mut list = ListView::new();
                let _ = shown_at(&mut list, &app, w);
                let at = list.cols.iter().find(|p| p.col == col).copied().unwrap();
                list.drag = Drag::Column { col, start_x: at.x, start_w: at.w };
                let ev = MouseEvent { pos: Point::new(at.x - 2000.0, 10.0), button: MouseButton::Left, mods: crate::ui::Mods::default(), wheel: 0.0 };
                let _ = list.mouse_move(&ctx, &ev, &mut app);
                list.drag = Drag::None;
                assert_eq!(shown_at(&mut list, &app, w), before, "{size:?} rows, {w} wide, {col:?} dragged");
            }
        }
    }
}

/// Sorted by a column the list has left out: the sort stays (and so does the order), and the
/// column is back once there is room.
#[test]
fn a_sorted_column_left_out_keeps_its_sort() {
    let mut app = every_column(ListSize::Medium);
    app.tabs[0].sort = SortKey::Created;
    app.tabs[0].rebuild_view();
    let order = app.tab().view.clone();
    let mut list = ListView::new();
    assert!(!shown_at(&mut list, &app, 600.0).contains(&Col::Created));
    assert_eq!((app.tab().sort, &app.tab().view), (SortKey::Created, &order));
    assert!(shown_at(&mut list, &app, 1200.0).contains(&Col::Created));
    assert_eq!((app.tab().sort, &app.tab().view), (SortKey::Created, &order));
}

#[test]
fn enter_in_the_rename_box_with_nothing_typed_keeps_the_name() {
    // Hidden extension, nothing edited: the real name stays exactly as it was.
    for name in ["draft .txt", "v2..txt", " intro.txt", "plain.txt"] {
        let shown = &name[..name.len() - 4];
        assert_eq!(super::name_from_box(shown, name, ".txt"), name, "{name:?}");
    }
    // Edited: the typed part is trimmed and the extension goes back on.
    assert_eq!(super::name_from_box(" report ", "draft .txt", ".txt"), "report.txt");
    assert_eq!(super::name_from_box("report..", "draft .txt", ".txt"), "report.txt");
    assert_eq!(super::name_from_box("  ", "draft .txt", ".txt"), "");
    // No hidden extension: what was typed is used as it is.
    assert_eq!(super::name_from_box("new.txt", "old.txt", ""), "new.txt");
}

/// A Ctrl+drag rectangle keeps what was selected before by item: when the folder is read again
/// under it (a.txt renamed to z.txt elsewhere), b.txt and c.txt stay selected, not what moved
/// into their places.
#[test]
fn a_ctrl_drag_keeps_the_items_selected_before_when_the_folder_is_read_again() {
    let _turn = media::test_turn();
    let mut app = AppState::for_tests(crate::settings::Settings::default());
    let names: Vec<String> = (b'a'..=b't').map(|c| format!("{}.txt", c as char)).collect();
    let folder = crate::folder::Folder { path: "C:\\band".into(), entries: names.iter().map(|n| file(n)).collect(), ..Default::default() };
    crate::app::apply_listing(&mut app.tabs[0], folder);
    let mut list = ListView::new();
    let ctx = Ctx { hwnd: HWND::default(), scale: 1.0, now: 0.0, maximized: false, active: true };
    list.layout(Rect::new(0.0, 0.0, 600.0, 2000.0), &ctx, &app);
    list.tick(0.0, &mut app);
    let tab = app.tab_mut();
    tab.selected = vec![false; 20];
    tab.selected[1] = true;
    tab.selected[2] = true;
    let base = tab.selected.clone();
    let base_keys = band_keys(tab, &base);
    // A rectangle over empty space far below the rows: it touches nothing.
    list.band = Some(Band { tab_id: tab.id, start: Point::new(500.0, 1900.0), now: Point::new(520.0, 1950.0), base, base_keys, base_of: tab.folder.entries.as_ptr() as usize, active: true, at: 0.0 });
    let mut renamed: Vec<String> = names[1..].to_vec();
    renamed.push("z.txt".into());
    let folder = crate::folder::Folder { path: "C:\\band".into(), entries: renamed.iter().map(|n| file(n)).collect(), ..Default::default() };
    crate::app::apply_listing(&mut app.tabs[0], folder);
    list.band_select(&mut app);
    let tab = app.tab();
    let picked: Vec<&str> = tab.folder.entries.iter().enumerate().filter(|(i, _)| tab.selected.get(*i) == Some(&true)).map(|(_, e)| &*e.name).collect();
    assert_eq!(picked, ["b.txt", "c.txt"]);
}

/// Network, a computer and a tag's page say what they are when there's nothing on them, with no
/// "New folder" button, and show only the columns that mean something there.
#[test]
fn the_extra_places_say_so_when_empty_and_have_their_own_columns() {
    let mut app = AppState::for_tests(crate::settings::Settings::default());
    for (path, said) in [
        (extraplaces::NETWORK, "No computers found on the network."),
        ("\\\\nas", "No shared folders here."),
        ("glint:tag:red", "Nothing is tagged Red."),
    ] {
        let t = &mut app.tabs[0];
        t.path = path.into();
        t.folder = crate::folder::Folder { path: path.into(), ..Default::default() };
        t.rebuild_view();
        assert_eq!(ListView::message(t, false).as_deref(), Some(said));
        assert!(ListView::page(t, false).is_some_and(|p| p.button.is_none() && format!("{}.", p.title) == said));
    }
    assert_eq!(ListView::wanted_columns(&app).last(), Some(&Col::Folder), "a tag's page says where each item is");
    app.tabs[0].folder.path = extraplaces::NETWORK.into();
    assert_eq!(ListView::wanted_columns(&app), [Col::Name, Col::Type]);
}

/// "Git status" shows by itself in a Git folder, once Git has answered, and nowhere else: not
/// with the column or Git status off (then letters, or nothing), not in other folders.
#[test]
fn the_git_status_column_comes_and_goes_with_the_git_folder() {
    use crate::app::git::TabGit;
    use crate::folder::gitstatus::{Repo, State, Status};
    let mut app = AppState::for_tests(crate::settings::Settings::default());
    let status = Arc::new(Status::parse(std::path::Path::new("C:\\repo"), b"1 .M N... 1 1 1 a b new.txt\0? sub/loose\0"));
    let t = app.tab_mut();
    (t.path, t.folder.path) = ("C:\\repo".into(), "C:\\repo".into());
    t.folder.entries = vec![file("new.txt"), file("clean.txt")];
    let shown = |app: &AppState| ListView::wanted_columns(app).contains(&Col::Git);
    assert!(!shown(&app), "not a Git folder (yet)");
    let repo = Repo { root: "C:\\repo".into(), git_dir: "C:\\repo\\.git".into() };
    app.tab_mut().git = Some(TabGit { repo, status: None });
    assert!(!shown(&app), "Git hasn't answered: the list shows without it");
    app.tab_mut().git.as_mut().unwrap().status = Some(status);
    assert!(shown(&app));
    assert_eq!(ListView::wanted_columns(&app).last(), Some(&Col::Git), "after Duration, though not one of \"Columns\"");
    let rows = app.tab().git_rows().unwrap();
    assert_eq!(rows.of(&app.tab().folder.entries[0]), Some(State::Modified));
    assert_eq!(rows.of(&app.tab().folder.entries[1]), None);
    // a search result, or an open folder's item in the tree view, is looked up in its own folder
    let mut found = file("loose");
    found.set_target("C:\\repo\\sub\\loose".into());
    assert_eq!(rows.of(&found), Some(State::Untracked));
    // a narrow list leaves it out, like the others, and comes back to it
    let mut list = ListView::new();
    let ctx = Ctx { hwnd: HWND::default(), scale: 1.0, now: 0.0, maximized: false, active: true };
    list.layout(Rect::new(0.0, 0.0, 900.0, 300.0), &ctx, &app);
    assert!(list.cols.iter().any(|p| p.col == Col::Git));
    list.layout(Rect::new(0.0, 0.0, 300.0, 300.0), &ctx, &app);
    assert!(!list.cols.iter().any(|p| p.col == Col::Git));
    // a dragged width is kept by name
    list.set_column_widths(&[("git".to_string(), 140.0)].into());
    assert_eq!(list.column_widths().get("git"), Some(&140.0));
    app.settings.git_column = false;
    assert!(!shown(&app) && app.tab().git_rows().is_some(), "letters instead");
    app.settings.git_column = true;
    app.settings.git_status = false;
    assert!(!shown(&app));
    app.settings.git_status = true;
    // Home, the Recycle Bin, another folder, This PC: nothing there
    for path in [crate::home::recent::LOCATION, recycle::LOCATION, "D:\\else", ""] {
        let t = app.tab_mut();
        (t.path, t.folder.path) = (path.into(), path.into());
        assert!(!shown(&app), "{path}");
    }
}
