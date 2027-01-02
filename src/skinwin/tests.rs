use windows::Win32::Foundation::HWND;

use super::change::{author_of, choices, partner_name, partners};
use super::jobs::{pull_onto, take_left_imports_from, Bg};
use super::pictures::{cover_src, nearby_pictures, read_small, same_path, written_picture};
use super::rows::{Kind, PARTS};
use super::values::*;
use super::*;
use crate::app::AppState;
use crate::settings::{OptionStyle, Settings};
use crate::skin::{self, parts};
use crate::theme::{Paint, Theme};

/// The skin editor's class asks Windows for double-clicks (a double-click in the text picks a
/// word): without CS_DBLCLKS the second click is just another click. Registering twice is fine.
#[test]
fn the_skin_window_hears_double_clicks() {
    register_class();
    register_class();
    let mut info = WNDCLASSEXW { cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32, ..Default::default() };
    // SAFETY: a class lookup by name into a struct we own.
    let found = unsafe {
        let instance = GetModuleHandleW(None).unwrap();
        windows::Win32::UI::WindowsAndMessaging::GetClassInfoExW(Some(instance.into()), w!("GlintSkinWindow"), &mut info).is_ok()
    };
    assert!(found);
    assert!(info.style.contains(CS_DBLCLKS), "{:?}", info.style);
}

#[test]
fn partners_are_the_other_kind_and_named_so_they_are_found() {
    let mut lib = skin::Library::new();
    lib.add_for_tests("file:Night", "name: Night\ndark: true\n");
    lib.add_for_tests("file:Day", "name: Day\ndark: false\n");
    lib.add_for_tests("file:a", "name: Same\ndark: false\n");
    lib.add_for_tests("file:b", "name: same\ndark: false\n");
    assert_eq!(partner_name(&lib, "file:Night"), "None");
    assert_eq!(partner_name(&lib, skin::DEFAULT), "Lilac (Light)");
    let offered = partners(&lib, "file:Night");
    assert!(offered.iter().all(|p| !lib.find(&p.id).unwrap().dark) && offered.len() >= 4);
    for p in &offered {
        let mut lib2 = skin::Library::new();
        for e in lib.entries().iter().filter(|e| !e.built_in() && e.id != "file:Night") {
            lib2.add_for_tests(&e.id, &e.text);
        }
        lib2.add_for_tests("file:Night", &skin::with_value("name: Night\ndark: true\n", "twin", &p.written));
        assert_eq!(lib2.twin("file:Night", false), p.id, "{p:?}");
        assert_eq!(partner_name(&lib2, "file:Night"), p.name);
    }
    assert!(partners(&lib, "file:gone").is_empty());
}

#[test]
fn who_made_a_skin_is_read_and_written() {
    assert_eq!(author_of("name: x\n"), "");
    for who in ["Tamara", "Zo\u{eb} // a \"b\"", "#1 \u{1F98A}", "a: b"] {
        let text = skin::with_value("name: x\n", "author", who);
        assert_eq!(author_of(&text), who, "{text}");
        assert!(skin::parse(&text, "x").notes.is_empty(), "{text}");
    }
}

#[test]
fn small_pictures_are_cut_to_shape_not_squashed() {
    // Wide into square: its middle.
    assert_eq!(cover_src((200.0, 100.0), (50.0, 50.0)), Rect::new(50.0, 0.0, 100.0, 100.0));
    // Tall into wide: its middle band.
    assert_eq!(cover_src((100.0, 400.0), (100.0, 50.0)), Rect::new(0.0, 175.0, 100.0, 50.0));
    // Same shape: all of it.
    assert_eq!(cover_src((300.0, 200.0), (150.0, 100.0)), Rect::new(0.0, 0.0, 300.0, 200.0));
    // Nothing to draw into, or nothing to draw: still a sensible part.
    for (pic, dest) in [((0.0, 0.0), (10.0, 10.0)), ((100.0, 100.0), (0.0, 0.0))] {
        let r = cover_src(pic, dest);
        assert!(r.w.is_finite() && r.h.is_finite() && r.w >= 0.0 && r.h >= 0.0, "{r:?}");
    }
}

#[test]
fn the_pad_shows_the_wallpaper_as_the_list_does_only_smaller() {
    let list = Rect::new(0.0, 0.0, 900.0, 560.0);
    let k = 160.0 / 900.0;
    let pad = Rect::new(0.0, 0.0, 160.0, 560.0 * k);
    let (orig, thumb) = ((1200.0, 800.0), (480.0, 320.0));
    for fit in ["fill", "whole", "stretch", "tile", "actual"] {
        for zoom in ["0", "100", "-50"] {
            let t = skin::parse(&format!("wallpaper-fit: {fit}\nwallpaper-zoom: {zoom}\nwallpaper-position: 30% 70%\n"), "x").theme;
            let big = crate::list::wallpaper_drawn_size(list, orig, &t, 1.0);
            let small = crate::list::wallpaper_drawn_size(pad, thumb, &t, orig.0 / thumb.0 * k);
            assert!((small.0 - big.0 * k).abs() < 0.01 && (small.1 - big.1 * k).abs() < 0.01, "{fit} {zoom}: {big:?} {small:?}");
        }
    }
}

/// An import that finishes after its skin editor closed is still taken in (by the window open now
/// or the main window), never dropped; the open window's own results stay for it.
#[test]
fn an_import_finished_after_its_window_closed_is_still_taken() {
    let mut results = vec![
        (3, Bg::Imported(Err("closed window's import".into()))),
        (3, Bg::Open(PathBuf::from("X:\\old"))),
        (4, Bg::Imported(Err("open window's import".into()))),
    ];
    let left = take_left_imports_from(&mut results, 4);
    assert_eq!(left.len(), 1);
    assert!(matches!(&left[0], Err(w) if w == "closed window's import"));
    assert_eq!(results.len(), 2, "the open window's own results stay for it");
    // No window open: every import is taken.
    let left = take_left_imports_from(&mut results, 0);
    assert_eq!(left.len(), 1);
    assert!(matches!(results.as_slice(), [(3, Bg::Open(_))]));
}

/// A skin editor saved mostly off screen comes back fully on the nearest screen.
#[test]
fn the_window_comes_back_fully_on_screen() {
    let work = RECT { left: 0, top: 0, right: 1920, bottom: 1040 };
    let r = pull_onto(RECT { left: 1900, top: -500, right: 2700, bottom: 100 }, work);
    assert_eq!((r.left, r.top, r.right, r.bottom), (1120, 0, 1920, 600));
    let inside = RECT { left: 100, top: 100, right: 900, bottom: 700 };
    let r = pull_onto(inside, work);
    assert_eq!((r.left, r.top, r.right, r.bottom), (100, 100, 900, 700), "already on screen: where it was");
    let r = pull_onto(RECT { left: -3000, top: 0, right: 0, bottom: 2000 }, work);
    assert_eq!((r.left, r.top, r.right, r.bottom), (0, 0, 1920, 1040), "too big: made to fit");
}

fn theme(text: &str) -> Theme {
    skin::parse(text, "x").theme
}

/// The skin's text after number `key` is moved to `v`, as the editor does it.
fn slid(text: &str, key: &'static str, v: f32) -> String {
    number_changes(key, v, &theme(text)).iter().fold(text.to_string(), |t, (k, val)| skin::with_value(&t, k, val))
}

fn shown(text: &str, key: &str) -> f32 {
    number_of(key, &theme(text))
}

/// Every slider: its name in the skin, its ends and its steps.
fn sliders() -> Vec<(&'static str, f32, f32, f32)> {
    rows::all()
        .filter_map(|at| match rows::get(at).kind {
            Kind::Slider(min, max, step) => Some((rows::get(at).key, min, max, step)),
            _ => None,
        })
        .collect()
}

#[test]
fn every_colour_and_setting_of_a_skin_has_its_row_once() {
    let colours: Vec<&str> = rows::all().flat_map(|at| colours_in(rows::get(at))).map(|c| c.0).collect();
    for (key, _) in skin::COLOURS {
        assert_eq!(colours.iter().filter(|k| *k == key).count(), 1, "{key}");
    }
    assert_eq!(colours.len(), skin::COLOURS.len());
    let written: Vec<&str> = rows::all().map(|at| written_key(rows::get(at).key)).collect();
    for s in parts::SPECS.iter().filter(|s| s.key != "filter-width") {
        assert_eq!(written.iter().filter(|k| **k == s.key).count(), 1, "{}", s.key);
    }
    // (path-slant goes with the slant; the skin's name and who made it are on its card; the zoom does
    // what wallpaper-size did, which skins that have it keep.)
    for (key, _) in skin::OTHERS.iter().filter(|(k, _)| !["path-slant", "wallpaper-size", "name", "author", "description"].contains(k)) {
        assert!(written.contains(key) || PARTS.iter().any(|p| p.rows.iter().any(|r| r.key == *key)), "{key} has no row");
    }
    assert_eq!(rows::simple().len(), rows::SIMPLE.len());
}

/// No two rows of a part have one name, no colour of a row either, and nothing says "in a box".
#[test]
fn names_are_told_apart() {
    for p in &PARTS {
        for (i, r) in p.rows.iter().enumerate() {
            assert!(p.rows[..i].iter().all(|o| o.name != r.name || o.when.is_some() || r.when.is_some()), "{}: {}", p.name, r.name);
            let list = colours_in(r);
            assert!(list.len() == 1 || list.iter().enumerate().all(|(n, c)| !c.1.is_empty() && list[..n].iter().all(|o| o.1 != c.1)), "{}", r.name);
            assert!(!r.name.is_empty() && !choices(r).iter().any(|c| c.1.is_empty() || c.1.eq_ignore_ascii_case("in a box")), "{}", r.name);
        }
    }
}

/// The search finds a row by its name, its old name, its name in the skin and what's in it.
#[test]
fn the_search_finds_every_row() {
    for at in rows::all() {
        let r = rows::get(at);
        for t in [r.name, r.was, r.key, PARTS[at.0].name] {
            assert!(t.starts_with(|_| true) == !t.is_empty());
            if !["across", "down", "move-across", "move-down", "where", "side-panel"].contains(&t) {
                assert!(rows::found(at, &t.to_uppercase()), "{t}");
            }
        }
        for c in colours_in(r).iter().chain(choices(r)) {
            assert!([c.0, c.1, c.2].iter().all(|t| rows::found(at, t)), "{c:?}");
        }
    }
    let names = |typed: &str| -> Vec<&str> { rows::all().filter(|a| rows::found(*a, typed)).map(|a| rows::get(a).name).collect() };
    assert!(names("in a box").contains(&"Logo"));
    assert!(names("marbles").contains(&"Round button colour"));
    assert!(names("wallpaper-position").contains(&"Left or right"));
    assert!(names("can't be clicked").contains(&"Text colour"), "a plain apostrophe finds the curly one");
    assert!(names("zzz").is_empty());
}

/// Every choice, list and switch writes what the skin reads back.
#[test]
fn every_choice_writes_what_the_skin_reads() {
    for at in rows::all() {
        let r = rows::get(at);
        let words: Vec<&str> = match r.kind {
            Kind::Switch => vec!["true", "false"],
            _ => choices(r).iter().map(|c| c.0).collect(),
        };
        for w in words {
            let t = word_changes(r.key, w, &theme("")).iter().fold("name: x\n".to_string(), |t, (k, v)| skin::with_value(&t, k, v));
            let p = skin::parse(&t, "x");
            assert!(p.notes.is_empty(), "{t}: {:?}", p.notes);
            assert_eq!(word_of(r.key, &p.theme), w, "{t}");
        }
    }
}

/// What a choice would leave invisible it makes visible; what shared a line stays as it was.
#[test]
fn a_choice_shows_what_it_says() {
    let set = |text: &str, key: &'static str, word: &str| theme(&word_changes(key, word, &theme(text)).iter().fold(text.to_string(), |t, (k, v)| skin::with_value(&t, k, v)));
    assert!(set("slant: 0\n", "shape", "slanted").slant >= 1.0);
    assert!(set("radius: 0\n", "shape", "rounded").radius >= 4.0);
    assert!(set("selection-edge-width: 0\n", "selection-lines", "true").select_edge_w >= 1.0);
    let t = set("", "scrollbar-show", "never");
    assert_eq!((word_of("scrollbar-show", &t).as_str(), word_of("sidebar-scrollbar-show", &t).as_str()), ("never", "always"));
}

#[test]
fn rows_show_and_work_only_when_they_do_something() {
    let row = |name: &str| rows::all().map(rows::get).find(|r| r.name == name).unwrap();
    assert!(shows(row("Corner roundness"), &theme("shape: rounded")) && !shows(row("Corner roundness"), &theme("shape: slanted")));
    assert!(!shows(row("Wave colour"), &theme("")) && shows(row("Wave colour"), &theme("waves: still")));
    let pictured = theme("wallpaper: C:\\a.png\n");
    // How see-through each part is can be set with a wallpaper behind the window, and with waves alone.
    for name in ["See-through window", "See-through title bar and tabs", "See-through file list", "See-through status bar"] {
        for (text, there) in [("", false), ("waves: still\n", true), ("waves: moving\nwallpaper: C:\\a.png\n", true), ("wallpaper: C:\\a.png\n", false), ("wallpaper: C:\\a.png\nwallpaper-area: window\n", true)] {
            assert_eq!(shows(row(name), &theme(text)) && works(row(name), &theme(text)), there, "{name}: {text}");
        }
    }
    assert!(!works(row("Blur"), &theme("")) && works(row("Blur"), &pictured) && works(row("Picture"), &theme("")));
    assert!(!works(row("Drive space bar thickness"), &theme("drive-bars: never")));
}

#[test]
fn every_slider_value_is_written_and_read_back_the_same() {
    for (key, min, max, step) in sliders() {
        let mut v = min;
        while v <= max {
            let text = slid("dark: true\n", key, v);
            let p = skin::parse(&text, "x");
            assert!(p.notes.is_empty(), "{key} {v}: {:?}\n{text}", p.notes);
            assert!((shown(&text, key) - v).abs() < 0.01, "{key} at {v}:\n{text}");
            // What its box shows, typed back, is the same number.
            assert_eq!(typed_number(key, &label(key, v), step), Some(v), "{key} {v}");
            v += step;
        }
        let (low, high) = ends(key);
        assert!(low <= min && high >= max, "{key}: the skin takes {low} to {high}");
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(number_changes(key, bad, &theme("")).is_empty(), "{key} {bad}");
        }
    }
}

#[test]
fn numbers_typed_in_the_box_are_understood_or_waited_for() {
    let n = |key, t| typed_number(key, t, 1.0);
    assert_eq!((n("wallpaper-zoom", "50%"), n("wallpaper-zoom", "+120"), n("wallpaper-zoom", " 300 ")), (Some(50.0), Some(120.0), Some(300.0)));
    assert_eq!((n("wallpaper-zoom", "1"), n("wallpaper-zoom", "0"), n("wallpaper-zoom", "900%")), (Some(1.0), Some(1.0), Some(600.0)));
    assert_eq!([50.0, 100.0, 200.0].map(|v| label("wallpaper-zoom", v)), ["50%", "100%", "200%"]);
    assert_eq!((n("across", "30%"), n("across", "30 %"), n("wallpaper-opacity", "7,4")), (Some(30.0), Some(30.0), Some(7.0)));
    assert_eq!((n("list-text-size", "Same"), n("list-text-size", "+1")), (Some(0.0), Some(1.0)));
    assert_eq!((n("wallpaper-opacity", "-5"), n("wallpaper-blur", "51"), n("radius", "1e9")), (Some(0.0), Some(50.0), Some(ends("radius").1)));
    assert_eq!(typed_number("font-size", "9.5", 0.5), Some(9.5));
    for half in ["", " ", "-", "+", "%", "abc", "1-", "--5", "NaN", "inf", "-inf", "5 5"] {
        assert_eq!(n("wallpaper-zoom", half), None, "{half:?}");
    }
}

#[test]
fn a_reset_slider_shows_its_standard_and_keeps_the_rest() {
    for (key, _, max, _) in sliders() {
        let text = slid("dark: true\n", key, max);
        let back = reset(&text, key, &theme(&text));
        assert_eq!(shown(&back, key), shown("dark: true\n", key), "{key}: {back}");
        assert_eq!(standard(&text, key, &theme(&text)), shown("dark: true\n", key), "{key}");
    }
    let again = |text: &str, key: &str| reset(text, key, &theme(text));
    assert_eq!(again("name: Mine\r\nwallpaper-opacity: 70 // strong\r\nwallpaper-zoom: -200\r\n", "wallpaper-opacity"), "name: Mine\r\nwallpaper-zoom: -200\r\n");
    // Across and down share a line: putting one back keeps the other.
    let both = "wallpaper-position: 30% 70%\r\n";
    let t = again(both, "across");
    assert_eq!((shown(&t, "across"), shown(&t, "down")), (50.0, 70.0), "{t}");
    let t = again(both, "down");
    assert_eq!((shown(&t, "across"), shown(&t, "down")), (30.0, 50.0), "{t}");
    assert!(!again(&again(both, "across"), "down").contains("wallpaper-position"));
    let moved = slid(&slid("", "move-across", -20.0), "move-down", 35.0);
    assert_eq!(moved.trim(), "wallpaper-offset: -20 35");
    assert_eq!(again(&moved, "move-across").trim(), "wallpaper-offset: 0 35");
    assert_eq!(again(&again(&moved, "move-across"), "move-down").trim(), "");
    assert_eq!(again("name: a\r\n", "wallpaper-blur"), "name: a\r\n");
    // "Auto" is on until the skin says a number.
    assert_eq!((auto("row-radius", &theme("")), auto("row-radius", &theme("row-radius: 4")), auto("radius", &theme(""))), (Some(true), Some(false), None));
}

#[test]
fn position_uses_words_when_it_can_and_keeps_the_other_half() {
    assert_eq!(slid("", "across", 0.0).trim(), "wallpaper-position: left");
    assert_eq!(slid("wallpaper-position: left\n", "down", 0.0).trim(), "wallpaper-position: left top");
    assert_eq!(slid("wallpaper-position: middle\n", "down", 100.0).trim(), "wallpaper-position: middle bottom");
    assert_eq!(slid("wallpaper-position: left bottom\n", "across", 30.0).trim(), "wallpaper-position: 30% 100%");
    assert_eq!(slid("wallpaper-position: 30% 70%\n", "down", 20.0).trim(), "wallpaper-position: 30% 20%");
    for x in (0..=100).step_by(5) {
        for y in (0..=100).step_by(5) {
            let t = slid(&slid("", "across", x as f32), "down", y as f32);
            assert_eq!((shown(&t, "across"), shown(&t, "down")), (x as f32, y as f32), "{t}");
        }
    }
    let words = ["left top", "middle top", "right top", "left middle", "middle middle", "right middle", "left bottom", "middle bottom", "right bottom"];
    for (i, w) in words.iter().enumerate() {
        let (x, y) = grid_place(i);
        assert_eq!(position_text(x / 100.0, Some(y / 100.0)), *w);
        let text = format!("wallpaper-position: {w}\n");
        assert_eq!((shown(&text, "across"), shown(&text, "down")), (x, y), "{w}");
    }
}

#[test]
fn what_else_is_in_the_skins_text_is_kept() {
    let mut text = "name: Mine\r\nwallpaper-opacity: 10 // my note\r\naccent: #ff0000\r\n".to_string();
    for v in [20.0, 35.0, 90.0] {
        text = slid(&text, "wallpaper-opacity", v);
        assert!(text.contains(&format!("wallpaper-opacity: {} // my note", number(v))), "{text}");
    }
    assert!(text.contains("accent: #ff0000") && text.matches("wallpaper-opacity").count() == 1);
    // Something the text has wrong: the slider shows the standard, and moving it puts it right.
    assert_eq!(shown("wallpaper-zoom: lots\r\n", "wallpaper-zoom"), 100.0);
    let fixed = slid("wallpaper-zoom: lots\r\n", "wallpaper-zoom", 50.0);
    assert!(skin::parse(&fixed, "x").notes.is_empty(), "{fixed}");
    // The same setting twice: the last line counts, and is the one moved.
    let twice = slid("wallpaper-blur: 3\r\nwallpaper-blur: 4\r\n", "wallpaper-blur", 9.0);
    assert_eq!(shown(&twice, "wallpaper-blur"), 9.0, "{twice}");
}

#[test]
fn a_slider_maps_the_mouse_to_values_and_pulls_to_its_standard() {
    for (key, min, max, step) in sliders() {
        let mid = (min + max) / 2.0;
        for (x, v) in [(-1e6, min), (1e6, max), (107.0, min), (307.0, max)] {
            assert_eq!(slide_at(107.0, 200.0, x, (min, max, step), mid), v, "{key}");
        }
    }
    let zoom = (-500.0, 500.0, 1.0);
    assert_eq!(slide_at(107.0, 200.0, 208.5, zoom, 0.0), 0.0, "very near: exactly it");
    assert_eq!(slide_at(107.0, 200.0, 212.0, zoom, 0.0), 25.0, "5 away doesn't pull");
    assert!(slide_at(0.0, 0.0, 5.0, zoom, 0.0).is_finite(), "squashed to nothing");
}

/// The zoom: its usual size in the middle of the slider, 1% at the left end and 600% at the right;
/// skins from before read as they were, a picture width of their own included.
#[test]
fn the_zoom_goes_from_1_to_600_percent() {
    let ends = (1.0, 600.0);
    for (x, v) in [(-50.0, 1.0), (0.0, 1.0), (99.0, 100.0), (100.0, 100.0), (101.0, 100.0), (200.0, 600.0), (900.0, 600.0)] {
        assert_eq!(zoom_at(0.0, 200.0, x, ends), v, "{x}");
    }
    for v in 1..=600 {
        let v = v as f32;
        let back = zoom_at(0.0, 2000.0, 2000.0 * share_of("wallpaper-zoom", v, ends), ends);
        assert!((back - v).abs() <= if v < 97.0 { 0.5 } else { 11.0 }, "{v} came back as {back}");
    }
    for (written, percent) in [("-500", 17.0), ("-100", 50.0), ("0", 100.0), ("100", 200.0), ("500", 600.0)] {
        assert_eq!(shown(&format!("wallpaper-zoom: {written}\n"), "wallpaper-zoom"), percent);
    }
    for (percent, written) in [(1.0, "-9900"), (50.0, "-100"), (99.0, "-1.01"), (100.0, "0"), (150.0, "50"), (600.0, "500")] {
        assert_eq!(slid("", "wallpaper-zoom", percent).trim(), format!("wallpaper-zoom: {written}"));
    }
    let wide = slid("wallpaper-size: 50\n", "wallpaper-zoom", 200.0);
    assert_eq!((theme(&wide).wallpaper_size, theme(&wide).wallpaper_zoom), (Some(0.5), 2.0), "{wide}");
}

/// The picture of Glint and the pad show the wallpaper as the window does: for every shape of window,
/// size and place of the picture, the same parts of it are cut off and the same room is left free.
#[test]
fn the_pictures_show_the_wallpaper_as_the_window_does() {
    let (mut w, mut app) = editor("name: Mine\ndark: true\n");
    app.settings.skins_all = true;
    w.part = rows::part_at("wallpaper");
    let wall = (700.0, 1000.0);
    // What shows of the wallpaper and where, as parts of the area it lies in and of itself.
    let seen = |area: Rect, t: &Theme| match crate::list::wallpaper_layout(area, wall, t, 1.0) {
        Some(crate::render::WallDraw::Once { dest: d, src: s }) => {
            [(d.x - area.x) / area.w, (d.y - area.y) / area.h, d.w / area.w, d.h / area.h, s.x / wall.0, s.y / wall.1, s.w / wall.0, s.h / wall.1]
        }
        _ => panic!("nothing shows"),
    };
    for lies in ["middle", "middle-shrinks", "window-sized", "window"] {
        for room in [(1120.0, 675.0), (1690.0, 900.0), (730.0, 920.0), (500.0, 1250.0), (2300.0, 800.0), (400.0, 300.0)] {
            for (zoom, at) in [("-100", "left bottom"), ("-100", "left top"), ("0", "30% 70%"), ("60", "right bottom"), ("-900", "middle middle")] {
                for size in [(1120.0, 660.0), (MIN_W, MIN_H), (1900.0, 1000.0)] {
                    let text = format!("name: Mine\ndark: true\nwallpaper: C:\\a.png\nwallpaper-area: {lies}\nwallpaper-zoom: {zoom}\nwallpaper-position: {at}\n");
                    app.theme = theme(&text);
                    (w.size, w.room) = (size, room);
                    w.layout(&app);
                    let (real, said) = (seen(Rect::new(0.0, 0.0, room.0, room.1), &app.theme), format!("{lies} {room:?} {zoom} {at} {size:?}"));
                    let pad = w.page.spots.iter().find(|s| matches!(s.hot, Hot::Pad(_))).expect("the pad").rect;
                    let small = mini::lies_over(&app.theme, w.page.picture);
                    for (which, area) in [("pad", pad), ("picture", small)] {
                        for (a, b) in seen(Rect::new(0.0, 0.0, area.w, area.h), &app.theme).into_iter().zip(real) {
                            assert!((a - b).abs() < 0.01, "{which} {said}: {area:?}");
                        }
                    }
                }
            }
        }
    }
    // Without a wallpaper the picture has all the room there is.
    app.theme = theme("name: Mine\ndark: true\n");
    w.layout(&app);
    let all = w.page.picture;
    app.theme = theme("name: Mine\ndark: true\nwallpaper: C:\\a.png\n");
    w.layout(&app);
    let b = w.page.picture;
    assert!(b.x >= all.x - 0.5 && b.y >= all.y - 0.5 && b.right() <= all.right() + 0.5 && b.bottom() <= all.bottom() + 0.5, "{b:?} in {all:?}");
}

#[test]
fn the_picture_on_the_pad_moves_with_the_mouse() {
    // Smaller than the pad (room to move): dragged right, it goes right.
    assert_eq!(pan_place((0.0, 0.0), (30.0, 0.0), (60.0, 40.0)), (50.0, 0.0));
    assert_eq!(pan_place((50.0, 50.0), (-15.0, 10.0), (60.0, 40.0)), (25.0, 75.0));
    // Bigger than the pad: dragged right, its left side comes into view.
    assert_eq!(pan_place((100.0, 0.0), (30.0, 0.0), (-60.0, -40.0)), (50.0, 0.0));
    assert_eq!(pan_place((10.0, 90.0), (-1000.0, 1000.0), (60.0, 40.0)), (0.0, 100.0));
    // No room, or nonsense: it stays.
    assert_eq!(pan_place((30.0, 70.0), (25.0, 25.0), (0.4, -0.2)), (30.0, 70.0));
    assert_eq!(pan_place((30.0, 70.0), (f32::NAN, f32::INFINITY), (60.0, 40.0)), (30.0, 70.0));
}

#[test]
fn colours_are_shown_and_typed_as_a_skin_writes_them() {
    let lib = skin::Library::new();
    let chrome = skin::built_in_theme("chrome");
    let all = colours(&lib.find("chrome").unwrap().text);
    let bar = "#fdfdfd, #c3cddb 45%, #8d9db8 55%, #dfe6f0";
    assert_eq!(all[colour_at("title-bar")].text, bar);
    assert_eq!(all[colour_at("title-bar")].paint, chrome.titlebar_paint);
    assert_eq!(all[colour_at("tab-line")].follows.as_deref().map(follows_words).as_deref(), Some("Same as Accent colour"));
    assert_eq!(follows_words("accent 20%"), "Accent colour at 20%");
    assert_eq!(typed_value("title-bar", bar).as_deref(), Some(bar));
    assert_eq!(typed_value("toolbar", " #ABCDEF; ").as_deref(), Some("#abcdef"));
    assert_eq!(typed_value("toolbar", "ABCDEF").as_deref(), Some("#abcdef"), "pasted without its #");
    assert_eq!(typed_value("tab-line", "Accent 50%").as_deref(), Some("accent 50%"));
    assert_eq!(typed_value("tab", "none").as_deref(), Some("none"));
    for bad in ["#fdfdfd, #c3", "#fdfdfd,", "red, blue", "#fdfdfd, #c3cddb 4x%", "", "#12", "acc", "tab-line", "#fff // x"] {
        assert_eq!(typed_value("tab-line", bad), None, "{bad:?}");
    }
    // One of a gradient's colours changes alone.
    let red = Color::hex(0xff0000);
    assert_eq!(paint_text(&with_stop(&chrome.titlebar_paint, 1, red)), "#fdfdfd, #ff0000 45%, #8d9db8 55%, #dfe6f0");
    assert_eq!(with_stop(&Color::hex(0x010203).into(), 0, red), Paint::from(red));
}

/// A menu's colours count only with a background of its own: changing one gives it that, and nothing
/// else about the menu changes.
#[test]
fn a_menu_colour_shows_at_once() {
    let set = |text: &str, key: &'static str, v: &str| colour_changes(key, v.into(), &theme(text)).iter().fold(text.to_string(), |t, (k, v)| skin::with_value(&t, k, v));
    let start = "dark: true\npanel: #202020\n";
    let t = theme(&set(start, "menu-text", "#ff0000"));
    let look = crate::kit::droplist::DropLook::menu(&t);
    assert_eq!((skin::hex_of(look.text), skin::hex_of(look.back)), ("#ff0000".into(), "#202020".into()));
    assert_eq!((word_of("menu-pick", &t), word_of("menu-pick", &theme(start))), ("tint".into(), "tint".into()));
    assert_eq!(word_of("menu-pick", &theme("dark: true\nmenu: #303030\n")), "accent", "skins from before stay as they were");
    assert!(!set("dark: true\nmenu: #303030\n", "menu-text", "#ff0000").contains("menu-pick"));
}

/// "Soft with a line" has its line in menus whether or not selected files have one beside them.
#[test]
fn a_menus_line_is_its_own() {
    for lines in ["true", "false"] {
        for menu in ["", "menu: #303030\n"] {
            let t = theme(&format!("dark: true\nselection-lines: {lines}\n{menu}menu-pick: tint-line\n"));
            assert_eq!(crate::kit::droplist::DropLook::menu(&t).pick_look, skin::parts::MenuPick::TintLine, "{lines} {menu}");
        }
    }
    assert!(!choices(rows::get(row("menu-pick"))).is_empty() && rows::get(row("menu-pick")).note.is_empty());
}

/// "Light" makes a dark skin light, its accent kept, and "Dark" puts it back as it was.
#[test]
fn a_skin_turns_light_and_back() {
    let lib = skin::Library::new();
    for id in [skin::DEFAULT, skin::DEFAULT_LIGHT, "chrome"] {
        let start = skin::with_value(&lib.find(id).unwrap().text, "name", "Mine");
        let was = theme(&start).dark;
        let turn = |text: &str, dark: bool| {
            let text = skin::with_value(text, "dark", if dark { "true" } else { "false" });
            turned(&text, &colours(&text), dark).iter().fold(text.clone(), |t, (k, v)| skin::with_value(&t, k, v))
        };
        let other = turn(&start, !was);
        let (a, b) = (theme(&start), theme(&other));
        assert!(skin::parse(&other, "x").notes.is_empty(), "{id}: {:?}", skin::parse(&other, "x").notes);
        assert_eq!(a.accent, b.accent, "{id}");
        assert!((a.window.r < 0.5) != (b.window.r < 0.5) && (a.text.r < 0.5) != (b.text.r < 0.5), "{id}");
        assert!(a.window.r < 0.5 || b.window.r < 0.25, "{id}");
        assert!(!hard_to_read("text", &colours(&other)) && !hard_to_read("sidebar-text", &colours(&other)), "{id}");
        assert!(turned(&other, &colours(&other), !was).is_empty(), "{id}: once is enough");
        let back = theme(&turn(&other, was));
        for (x, y) in [(a.window, back.window), (a.text, back.text), (a.panel, back.panel)] {
            assert!((x.r - y.r).abs() < 0.04 && (x.g - y.g).abs() < 0.04 && (x.b - y.b).abs() < 0.04, "{id}");
        }
    }
}

#[test]
fn words_that_are_hard_to_read_are_said_and_made_readable() {
    let bad = colours("dark: true\nbackground: #101010\npanel: #101010\ntext: #181818\naccent: #ffffff\naccent-text: #ffffff\n");
    assert!(hard_to_read("text", &bad) && hard_to_read("accent-text", &bad));
    for key in ["text", "accent-text"] {
        let better = readable(key, &bad).unwrap();
        let mut fixed = bad.clone();
        fixed[colour_at(key)].paint = better.into();
        assert!(!hard_to_read(key, &fixed), "{key}");
    }
    assert!(!hard_to_read("accent", &bad), "only words are looked at");
    for (text, on) in TEXT_ON {
        assert!(skin::COLOURS.iter().any(|c| c.0 == text) && skin::COLOURS.iter().any(|c| c.0 == on), "{text} on {on}");
    }
    // Glint's own skins read well.
    let lib = skin::Library::new();
    for id in [skin::DEFAULT, skin::DEFAULT_LIGHT] {
        let all = colours(&lib.find(id).unwrap().text);
        for (key, _) in TEXT_ON {
            assert!(!hard_to_read(key, &all), "{id}: {key}");
        }
    }
}

#[test]
fn the_picker_keeps_its_hue_and_goes_through_every_shade() {
    for c in [0xff0000, 0x00ff00, 0x3366cc, 0x808080, 0xffffff, 0x000000, 0x123456] {
        let c = Color::hex(c);
        assert_eq!(skin::hex_of(picker::Hsv::of(c).color(1.0)), skin::hex_of(c));
    }
    let now = |text: &str| colours(text)[colour_at("accent")].clone();
    let blue = now("accent: #0000ff\n");
    let mut p = Picker::new((0, 2), "accent", &blue);
    let b = Rect::new(0.0, 0.0, 100.0, 100.0);
    let black = p.drag(Pick::Shade, b, Point::new(100.0, 500.0), &blue);
    assert_eq!(skin::hex_of(black), "#000000");
    let shown = now("accent: #000000\n");
    p.follow(&shown);
    let back = p.drag(Pick::Shade, b, Point::new(100.0, 0.0), &shown);
    assert_eq!(skin::hex_of(back), "#0000ff", "black didn't lose the blue");
    assert!(p.drag(Pick::SeeThrough, b, Point::new(50.0, 0.0), &blue).a < 0.6);
    assert!(picker::follows("accent").all(|i| picker::FOLLOW[i].0 != "accent"));
}

#[test]
fn esc_puts_back_the_text_from_before_the_drag() {
    let mut d = Dragging::new(Grab::Slide((0, 0), 0.0));
    assert_eq!(d.put_back("mine"), None, "nothing changed yet");
    d.changing("mine", "before");
    d.changing("mine", "during");
    assert_eq!(d.put_back("MINE"), Some(("mine", "before")));
    assert_eq!(d.put_back("other"), None, "another skin in use now");
}

#[test]
fn the_wallpaper_is_named_as_glint_finds_it() {
    use std::path::Path;
    let picture_of = |t: &str| skin::value_in(t, "wallpaper").unwrap_or_default();
    let skins = Path::new(r"C:\Users\x\AppData\Roaming\Glint\skins");
    let pack = Path::new(r"C:\Users\x\AppData\Roaming\Glint\skins\beach");
    assert_eq!(written_picture(Path::new(r"C:\Users\x\AppData\Roaming\Glint\skins\beach\sea.jpg"), Some(pack), skins), "sea.jpg");
    // In the skins folder, for a skin in a folder of its own: its full path (a bg.png next to
    // the skin would be found first by its name).
    assert_eq!(written_picture(Path::new(r"C:\Users\x\AppData\Roaming\Glint\skins\sun.png"), Some(pack), skins), r"C:\Users\x\AppData\Roaming\Glint\skins\sun.png");
    assert_eq!(written_picture(Path::new(r"c:\users\X\appdata\roaming\glint\SKINS\sun.png"), Some(skins), skins), "sun.png");
    assert_eq!(written_picture(Path::new(r"c:\users\X\appdata\roaming\glint\SKINS\sun.png"), None, skins), "sun.png");
    assert_eq!(written_picture(Path::new(r"D:\Pictures\cat.jpg"), Some(pack), skins), r"D:\Pictures\cat.jpg");
    // Names that start with a quote or a space, or a network path, come back as written.
    for name in ["'90s.png", " sea.png", "sea.png ", "\"x\".png", "//server/share/a.png", r"\\server\share\a.png", "a;", r"D:\My Pictures\a b.jpg"] {
        let t = skin::with_value("name: a\r\n", "wallpaper", name);
        assert_eq!(picture_of(&t), name, "{t}");
    }
}

#[test]
fn nearby_pictures_are_the_skin_folders_pictures_newest_first() {
    let dir = std::env::temp_dir().join(format!("glint-nearby-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("inner")).unwrap();
    let now = std::time::SystemTime::now();
    for (name, age) in [("old.jpg", 300), ("new.PNG", 10), ("mid.webp", 100), ("notes.txt", 0), ("skin.glint", 0)] {
        let f = std::fs::File::create(dir.join(name)).unwrap();
        f.set_modified(now - std::time::Duration::from_secs(age)).unwrap();
    }
    std::fs::File::create(dir.join("inner").join("deep.jpg")).unwrap();
    let names = |v: Vec<PathBuf>| v.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>();
    assert_eq!(names(nearby_pictures(&dir, 8)), ["new.PNG", "mid.webp", "old.jpg"]);
    assert_eq!(names(nearby_pictures(&dir, 2)), ["new.PNG", "mid.webp"]);
    assert!(nearby_pictures(&dir.join("not there"), 8).is_empty());
    // Not a real picture: none, and not "too big".
    let (pic, too_big) = read_small(&dir.join("old.jpg").to_string_lossy(), 320);
    assert!(pic.is_none() && !too_big);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(same_path(std::path::Path::new(r"C:\Skins\Sea.JPG"), "c:/skins/sea.jpg"));
    assert!(!same_path(std::path::Path::new(r"C:\Skins\sea.jpg"), "") && !same_path(std::path::Path::new(r"C:\Skins\sea.jpg"), r"C:\Skins\sea.jpeg"));
}

/// An editor (not shown: only its state is used) with a skin of one's own in use.
fn editor(text: &str) -> (SkinWindow, AppState) {
    let mut app = AppState::for_tests(Settings::default());
    app.skins.add_for_tests("file:Mine", text);
    app.settings.skin = "file:Mine".into();
    app.theme = theme(text);
    let mut w = create(HWND::default(), &app.theme, None).expect("a window");
    w.size = (1120.0, 660.0);
    w.edit = true;
    w.layout(&app);
    (w, app)
}

fn text_of(app: &AppState) -> String {
    app.skins.find("file:Mine").unwrap().text.clone()
}

fn row(key: &str) -> At {
    rows::all().find(|a| rows::get(*a).key == key).unwrap()
}

#[test]
fn changes_are_undone_redone_and_shown_as_before() {
    let start = "name: Mine\ndark: true\n";
    let (mut w, mut app) = editor(start);
    w.change_text(&mut app, |t| skin::with_value(t, "radius", "9"));
    w.change_text(&mut app, |t| skin::with_value(t, "shape", "straight"));
    let end = text_of(&app);
    assert!(end.contains("radius: 9") && end.contains("shape: straight"));
    w.undo_step(&mut app, false);
    assert!(text_of(&app).contains("radius: 9") && !text_of(&app).contains("straight"));
    w.undo_step(&mut app, false);
    assert_eq!(text_of(&app), start);
    w.undo_step(&mut app, true);
    w.undo_step(&mut app, true);
    assert_eq!(text_of(&app), end);
    // "Before" shows the first text, and letting go brings the changes back.
    w.show_before(&mut app);
    w.end_before(&mut app);
    assert_eq!(text_of(&app), end);
    assert!(w.before.is_none());
}

#[test]
fn a_drag_is_one_step_and_esc_puts_it_back() {
    let (mut w, mut app) = editor("name: Mine\ndark: true\nshape: rounded\nradius: 3\n");
    app.settings.skins_all = true;
    w.layout(&app);
    let at = row("radius");
    let before = text_of(&app);
    w.start_dragging(Grab::Slide(at, 0.0));
    for v in [5.0, 8.0, 12.0] {
        w.slide_to(at, v, &mut app);
    }
    w.end_dragging();
    assert!(text_of(&app).contains("radius: 12"));
    w.undo_step(&mut app, false);
    assert_eq!(text_of(&app), before, "one undo for the whole drag");
    w.start_dragging(Grab::Slide(at, 0.0));
    w.slide_to(at, 7.0, &mut app);
    w.cancel_dragging(&mut app);
    assert_eq!(text_of(&app), before);
}

/// Light and straight back to dark is the skin from before, to the last shade.
#[test]
fn turned_light_and_back_is_exactly_the_same() {
    let start = "name: Mine\ndark: true\nbackground: #141317\ntext: #e3e0ea\nsidebar: #1b1920\n";
    let (mut w, mut app) = editor(start);
    let at = row("dark");
    let n = |word: &str| choices(rows::get(at)).iter().position(|c| c.0 == word).unwrap();
    for _ in 0..2 {
        w.choose(at, n("false"), &mut app);
        assert!(text_of(&app).contains("dark: false") && !text_of(&app).contains("#141317"));
        w.layout(&app);
        w.choose(at, n("true"), &mut app);
        assert_eq!(text_of(&app), start);
        w.layout(&app);
    }
    // With a change in between, that change stays.
    w.choose(at, n("false"), &mut app);
    w.change_text(&mut app, |t| skin::with_value(t, "radius", "9"));
    w.layout(&app);
    w.choose(at, n("true"), &mut app);
    assert!(text_of(&app).contains("radius: 9") && text_of(&app).contains("dark: true"));
}

/// Words lost on a wallpaper get the panels' colour under them, and no more of it than they need.
#[test]
fn a_wallpaper_the_words_are_lost_on_gets_a_veil() {
    let c = Color::hex;
    let t = theme("name: Mine\ndark: true\nbackground: #141317\npanel: #141317\ntext: #e3e0ea\nwallpaper: sea.jpg\nwallpaper-opacity: 100%\n");
    assert!(crate::list::veil_over(c(0x101020), &t).is_none());
    let veil = crate::list::veil_over(c(0xf0f0f0), &t).unwrap();
    assert!(veil.a < 1.0);
    assert!(crate::tags::contrast(t.text, c(0xf0f0f0).mix(veil.with_alpha(1.0), veil.a)) >= 4.5);
}

/// Tab goes through everything and comes round; choices side by side are one stop.
#[test]
fn tab_reaches_every_setting() {
    let (mut w, mut app) = editor("name: Mine\ndark: true\n");
    app.settings.skins_all = true;
    for part in 0..PARTS.len() {
        w.part = part;
        w.focus = None;
        w.layout(&app);
        let mut been: Vec<Hot> = Vec::new();
        for _ in 0..300 {
            w.move_focus(1, &app);
            let f = w.focus.unwrap();
            if been.contains(&f) {
                break;
            }
            been.push(f);
        }
        for s in w.page.spots.iter().filter(|s| s.scrolls && w.enabled(s.hot, &app)) {
            let same = |f: &Hot| match (*f, s.hot) {
                (Hot::Choice(a, _), Hot::Choice(b, _)) | (Hot::Grid(a, _), Hot::Grid(b, _)) => a == b,
                (Hot::Thumb(a, _) | Hot::Browse(a), Hot::Thumb(b, _) | Hot::Browse(b)) => a == b,
                (a, b) => a == b,
            };
            assert!(been.iter().any(same), "{}: {:?}", PARTS[part].name, s.hot);
        }
    }
}

/// Everything fits at every size the window can have, in a thin, a plain and a wide font, with
/// buttons and with drop-downs: nothing overlaps, nothing is outside, no word is cut.
#[test]
fn nothing_is_cut_on_any_page() {
    let mut said = Vec::new();
    for font in ["Segoe UI Light, Segoe UI", "Segoe UI Variable Text, Segoe UI", "Verdana, Tahoma, Segoe UI"] {
        for era in ["none", "98", "xp", "7"] {
            let text = format!("name: Mine\ndark: true\nera: {era}\nwallpaper: C:\\a.png\nwaves: still\nlogo-style: box\ncaption-buttons: marbles\nsidebar-style: panels\nselection-lines: true\nscrollbar-grip: true\nbevels: true\ntext: #101010\n");
            let (mut w, mut app) = editor(&text);
            app.theme.font = font.into();
            w.apply_theme(&app.theme);
            for style in [OptionStyle::Buttons, OptionStyle::DropDowns] {
                app.settings.option_style = style;
                for all in [false, true] {
                    app.settings.skins_all = all;
                    for width in [MIN_W, 1000.0, 1120.0, 1500.0, 2200.0] {
                        for part in 0..if all { PARTS.len() } else { 1 } {
                            (w.size, w.part, w.edit) = ((width, MIN_H), part, true);
                            w.layout(&app);
                            said.extend(wrong(&mut w, &app).into_iter().map(|s| format!("{font} {era} {style:?} {all} {width}: {s}")));
                        }
                    }
                }
            }
            w.edit = false;
            for width in [MIN_W, 1300.0] {
                w.size = (width, MIN_H);
                w.layout(&app);
                assert!(w.page.spots.iter().all(|s| s.rect.x >= 0.0 && s.rect.right() <= width), "{font} {era} {width}");
            }
        }
    }
    said.sort();
    assert!(said.is_empty(), "{} wrong:\n{}", said.len(), said[..said.len().min(40)].join("\n"));
}

/// What is wrong with the page as it's laid out.
fn wrong(w: &mut SkinWindow, app: &AppState) -> Vec<String> {
    let mut out = Vec::new();
    let page = w.page.clone();
    for (i, a) in page.spots.iter().enumerate() {
        let room = if a.scrolls { page.view.w } else { w.size.0 };
        let left = if a.scrolls { page.view.x } else { 0.0 };
        if a.rect.x < left || a.rect.right() > left + room + 0.5 || a.rect.w < 1.0 {
            out.push(format!("{:?} is outside: {:?}", a.hot, a.rect));
        }
        for b in &page.spots[..i] {
            let (x, y) = (a.rect.right().min(b.rect.right()) - a.rect.x.max(b.rect.x), a.rect.bottom().min(b.rect.bottom()) - a.rect.y.max(b.rect.y));
            let inside = matches!((a.hot, b.hot), (Hot::SearchClear, Hot::Search));
            if a.scrolls == b.scrolls && x > 1.0 && y > 1.0 && !inside {
                out.push(format!("{:?} lies on {:?}", a.hot, b.hot));
            }
        }
    }
    if page.picture.w < 300.0 || page.picture.h < 150.0 {
        out.push(format!("the picture is {:?}", page.picture));
    }
    let style = crate::render::TextStyle::new(Color::hex(0));
    for l in &page.lines {
        for (text, b) in &l.name {
            if w.renderer.measure(text, &style) > b.w + 0.5 {
                out.push(format!("the name {text} is cut"));
            }
        }
        let small = style.clone().size(kit::size::NOTE_FONT);
        for (text, b) in &l.note {
            if w.renderer.measure(text, &small) > b.w + 0.5 {
                out.push(format!("the note {text} is cut"));
            }
        }
        for s in page.spots.iter().filter(|s| s.scrolls) {
            for (text, b) in &l.name {
                let wide = w.renderer.measure(text, &style);
                if s.rect.y < b.bottom() - 1.0 && s.rect.bottom() > b.y + 1.0 && s.rect.x < b.x + wide {
                    out.push(format!("{:?} lies on the name {text}", s.hot));
                }
            }
        }
    }
    let _ = app;
    out
}

/// "Simple" is what a new person sees; a settings file from before is read as ever.
#[test]
fn the_editor_opens_simple() {
    assert!(!Settings::default().skins_all);
    let old: Settings = serde_json::from_str(r#"{"SkinsPopped":true,"SkinsWindow":"wide"}"#).unwrap();
    assert!(!old.skins_all);
}

/// A new wallpaper is read once, not again and again, while the main window doesn't draw.
#[test]
fn a_new_wallpaper_settles_without_the_main_window() {
    let dir = std::env::temp_dir().join(format!("glint-wall-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("wall.bmp");
    let (pw, ph) = (1600_u32, 900_u32);
    let mut bmp = b"BM".to_vec();
    for v in [54 + pw * ph * 4, 0, 54, 40, pw, ph, 1 | (32 << 16), 0, pw * ph * 4, 0, 0, 0, 0] {
        bmp.extend_from_slice(&v.to_le_bytes());
    }
    bmp.extend(std::iter::repeat_n([0x60_u8, 0x90, 0xd0, 0xff], (pw * ph) as usize).flatten());
    std::fs::write(&file, bmp).unwrap();
    crate::render::set_wallpaper_twice(true);
    let (mut w, mut app) = editor(&format!("name: Mine\ndark: true\nwallpaper: {}\nwallpaper-area: window\n", file.display()));
    let mut drawn = Vec::new();
    let mut idle = 0;
    for _ in 0..200 {
        w.paint(&mut app);
        let id = w.renderer.wallpaper_drawn();
        idle = if id != 0 && drawn.last() == Some(&id) { idle + 1 } else { 0 };
        if id != 0 && !drawn.contains(&id) {
            drawn.push(id);
        }
        if idle > 20 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(drawn.len() == 1 && idle > 20, "read again and again: {drawn:?}");
}

/// The wallpaper drawn big and then small by one window is still there for the next window.
#[test]
fn a_wallpaper_is_there_for_the_next_window_after_a_small_one() {
    use crate::preview::thumbs::Picture;
    use crate::render::WallDraw;
    crate::render::set_wallpaper_twice(false);
    let picture = |side: u32| Picture::new(side, side, vec![0x80; (side * side * 4) as usize], false).unwrap();
    let (big, small) = (picture(64), picture(16));
    let text = "name: Mine\ndark: true\n";
    let ((mut a, _a), (mut b, _b)) = (editor(text), editor(text));
    let area = Rect::new(0.0, 0.0, 64.0, 64.0);
    let once = |p: &Picture| WallDraw::Once { dest: area, src: Rect::new(0.0, 0.0, p.width() as f32, p.height() as f32) };
    assert!(a.renderer.begin());
    assert!(a.renderer.wallpaper(&big, once(&big), area, 1.0, 0.0));
    assert!(a.renderer.wallpaper(&small, once(&small), area, 1.0, 0.0));
    a.renderer.end();
    assert!(b.renderer.begin());
    let drawn = b.renderer.wallpaper(&big, once(&big), area, 1.0, 0.0);
    b.renderer.end();
    // (Wine can't read a copy back.)
    assert!(crate::frame::is_wine() || drawn && !big.is_lost(), "the big one was lost");
}

/// Text too dark to read in the skin is still readable in the editor; a skin's good colours stay.
#[test]
fn the_editors_own_words_can_always_be_read() {
    let t = theme("name: Mine\ndark: true\nbackground: #1a191f\npanel: #1a191f\ntext: #47434f\nmuted: #3a3742\n");
    let own = options::readable(&t, ground(&t));
    for ink in [own.text, own.muted] {
        let seen = ground(&t).mix(ink.with_alpha(1.0), ink.a);
        assert!(crate::tags::contrast(seen, ground(&t)) >= 4.5);
    }
    let lib = skin::Library::new();
    let lilac = theme(&lib.find(skin::DEFAULT).unwrap().text);
    let same = options::readable(&lilac, ground(&lilac));
    assert!(same.text == lilac.text && same.muted == lilac.muted && same.text_strong == lilac.text_strong);
}

/// The Recycle Bin's and Settings' icons go with the accent until the skin gives one its own colour.
#[test]
fn the_bin_and_settings_icons_can_have_their_own_colour() {
    let names = |key: &str| picker::follows(key).map(|i| picker::FOLLOW[i].1).collect::<Vec<_>>();
    assert_eq!(names("bin-icon"), ["Accent", "Window", "Text", "Quiet"]);
    assert_eq!(names("settings-icon"), names("bin-icon"));
    assert!(!names("text").contains(&"Quiet"));
    let t = theme("dark: true\naccent: #3f158e\n");
    assert_eq!((t.bin_icon, t.settings_icon), (t.accent, t.accent));
    let t = theme("dark: true\naccent: #3f158e\nbin-icon: #ff8800\nsettings-icon: muted\n");
    assert_eq!((t.bin_icon, t.settings_icon), (Color::hex(0xff8800), t.muted));
}
