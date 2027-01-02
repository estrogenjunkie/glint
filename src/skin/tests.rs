use super::*;

#[test]
fn the_built_in_skins_read_cleanly_with_their_colours() {
    for (id, text) in BUILT_IN.into_iter().chain(MORE).chain([("base-dark", BASE_DARK), ("base-light", BASE_LIGHT)]) {
        let p = parse(text, id);
        assert!(p.notes.is_empty(), "{id}: {:?}", p.notes);
    }
    // Lilac is the default, dark and light, rounded, with no logo.
    let (lilac, lilac_light) = (built_in_theme(DEFAULT), built_in_theme(DEFAULT_LIGHT));
    assert!(lilac.dark && !lilac_light.dark);
    assert_eq!((lilac.accent, lilac_light.accent), (Color::hex(0xa78bfa), Color::hex(0x7c4ddb)));
    assert_eq!((lilac.shape, lilac_light.shape), (Shape::Rounded, Shape::Rounded));
    for id in ["lilac", "lilac-light", "chrome"] {
        assert_eq!(built_in_theme(id).logo_style, crate::settings::LogoStyle::None, "{id}");
    }
    // A skin id that isn't built in looks like Lilac.
    assert_eq!(built_in_theme("amd-radeon"), lilac);
    // The base (AMD Radeon's values): layered charcoal, one red accent, slanted; and its light version.
    let dark = base_theme(true);
    assert!(dark.dark && dark.menus_dark);
    assert_eq!(dark.window, Color::hex(0x0e0e10));
    assert_eq!(dark.titlebar, dark.window);
    assert_eq!(dark.input, dark.window);
    assert_eq!(dark.accent, Color::hex(0xe3262d));
    assert!((dark.accent_tint.a - 0.16).abs() < 1e-6 && dark.accent_tint.r == dark.accent.r);
    assert_eq!(dark.chip_hover, Color::hex(0x2c2c31));
    assert_eq!(dark.bar_track, Color::hex(0x2a2a2f));
    assert_eq!((dark.shape, dark.slant, dark.path_slant, dark.row_h), (Shape::Slanted, 8.0, 6.0, 28.0));
    assert_eq!((dark.tab_line_w, dark.toolbar_line_w, dark.font_size), (3.0, 2.0, 12.0));
    assert_eq!(dark.font, "Segoe UI Variable Text, Segoe UI");
    let light = base_theme(false);
    assert!(!light.dark && !light.menus_dark);
    assert_eq!(light.input, Color::hex(0xffffff));
    assert!((light.accent_tint.a - 0.12).abs() < 1e-6);
    assert!((light.caption_pressed.a - 0.7).abs() < 1e-6);
    // NVIDIA: near-black, green, square.
    let nv = more_theme("NVIDIA");
    assert_eq!((nv.accent, nv.window, nv.shape), (Color::hex(0x76b900), Color::hex(0x0f0f0f), Shape::Straight));
    assert_eq!(nv.lean(8.0), 0.0);
    assert_eq!(nv.path_lean(), 0.0);
    assert_eq!(nv.tab_line, nv.accent);
}

/// Each skin says what its title bars show at the left (`logo-style`); one that doesn't
/// leaves it to the "Logo" setting. A word Glint doesn't know is a note.
#[test]
fn a_skin_has_its_own_logo() {
    use crate::settings::LogoStyle;
    for (text, own) in [("logo-style: box
", LogoStyle::Box), ("logo-style: chrome
", LogoStyle::Chrome), ("logo style = Caps
", LogoStyle::Caps), ("logo-style: none
", LogoStyle::None), ("logo-style: In a box
", LogoStyle::Box)] {
        let p = parse(text, "x");
        assert!(p.notes.is_empty(), "{text:?}: {:?}", p.notes);
        assert_eq!((p.theme.logo_own, p.theme.logo_style), (Some(own), own), "{text:?}");
    }
    assert_eq!(parse("name: Moss
", "x").theme.logo_own, None);
    let p = parse("logo-style: sparkly
", "x");
    assert_eq!(p.theme.logo_own, None);
    assert_eq!(p.notes.len(), 1, "{:?}", p.notes);
    // (`logo` is still the box's colour.)
    let p = parse("logo: #3a7d44
logo-style: box
", "x");
    assert!(p.notes.is_empty(), "{:?}", p.notes);
    assert_eq!(p.theme.logo_paint.base(), Color::hex(0x3a7d44));
}

/// The built-in skins show no logo; a skin of the person's without a `logo-style` line
/// doesn't take that from AMD Radeon, it follows the "Logo" setting.
#[test]
fn built_in_skins_hide_the_logo() {
    use crate::settings::LogoStyle;
    for (id, _) in BUILT_IN {
        let t = built_in_theme(id);
        assert_eq!((t.logo_own, t.logo_style), (Some(LogoStyle::None), LogoStyle::None), "{id}");
    }
    for text in ["name: Moss\n", "name: Moss (Light)\ndark: false\n"] {
        assert_eq!(parse(text, "x").theme.logo_own, None, "{text:?}");
    }
}

#[test]
fn the_logo_is_the_glint_box_unless_a_skin_names_another_word() {
    // The built-in skins have no word of their own: GLINT, if their box is shown.
    for (id, text) in BUILT_IN {
        assert_eq!(value_in(text, "logo-text"), None, "{id}");
        let t = built_in_theme(id);
        assert!(!t.chrome_logo() && t.logo_text == DEFAULT_LOGO_TEXT, "{id}");
    }
    // No word, or just spaces: GLINT.
    for text in ["name: Moss\n", "logo-text:   \n", "logo text = GLINT\n", "logo-text: \"\"  // none\n"] {
        let p = parse(text, "x");
        assert!(p.notes.is_empty(), "{text:?}: {:?}", p.notes);
        assert_eq!(p.theme.logo_text, DEFAULT_LOGO_TEXT, "{text:?}");
    }
    // Nothing after the colon: GLINT too (the chrome logo is the "Logo" setting, not a skin's).
    assert_eq!(parse("logo-text:\n", "x").theme.logo_text, DEFAULT_LOGO_TEXT);
    // Any other word: a box in the skin's colours with that word.
    let p = parse("logo-text: MOSS\nlogo: #3a7d44\nlogo-letters: #000000\n", "x");
    assert!(p.notes.is_empty(), "{:?}", p.notes);
    assert!(!p.theme.chrome_logo());
    assert_eq!(p.theme.logo_text, "MOSS");
    assert_eq!((p.theme.logo, p.theme.logo_ink), (Color::hex(0x3a7d44), Color::hex(0x000000)));
    assert_eq!(parse("logo-text: Glint Dark", "x").theme.logo_text, "Glint Dark");
    // What the skin editor writes for a word typed in its Logo box.
    assert_eq!(logo_word("   "), DEFAULT_LOGO_TEXT);
    assert_eq!(logo_word(""), DEFAULT_LOGO_TEXT);
    assert_eq!(logo_word(" Moss "), "Moss");
    assert_eq!(logo_word("ABCDEFGHIJKLMNOP"), "ABCDEFGHIJKL");
    // Changing a skin's word in place, and clearing it.
    let old = "name: Mine\nlogo-text: GLINT\n";
    assert_eq!(parse(old, "x").theme.logo_text, DEFAULT_LOGO_TEXT);
    let worded = with_value(old, "logo-text", "MINE");
    assert_eq!(parse(&worded, "x").theme.logo_text, "MINE");
    let cleared = with_value(&worded, "logo-text", "");
    assert_eq!(parse(&cleared, "x").theme.logo_text, DEFAULT_LOGO_TEXT);
    assert!(parse(&cleared, "x").notes.is_empty());
}

#[test]
fn a_skin_of_a_few_lines_takes_the_rest_from_amd_radeon() {
    let p = parse("name: Moss\naccent: #3a7d44\nbackground: #101410\n", "moss");
    assert!(p.notes.is_empty(), "{:?}", p.notes);
    assert_eq!(p.name, "Moss");
    let t = p.theme;
    assert!(t.dark, "guessed from the dark background");
    assert_eq!(t.accent, Color::hex(0x3a7d44));
    // What names other colours follows them.
    assert_eq!((t.titlebar, t.sidebar, t.statusbar, t.input), (t.window, t.window, t.window, t.window));
    assert_eq!((t.logo, t.tab_line, t.toolbar_line, t.select_edge), (t.accent, t.accent, t.accent, t.accent));
    assert_eq!(t.accent_tint, t.accent.with_alpha(0.16));
    assert_eq!(t.panel, Color::hex(0x1b1b1e));
    // A light background means a light skin, with AMD Radeon (Light) underneath.
    let light = parse("background: #f0f0f0", "x").theme;
    assert!(!light.dark && !light.menus_dark);
    assert_eq!(light.panel, Color::hex(0xffffff));
}

#[test]
fn mistakes_are_noted_and_skipped() {
    let text = "// notes are fine\n\
                    # so is this\n\
                    accent: reddish\n\
                    wobble: 3\n\
                    just some words\n\
                    slant: 99\n\
                    row height: nine\n\
                    shape: hexagon\n\
                    background: line\n\
                    line: background\n\
                    font-size: 30pt\n\
                    logo text: SUPERCALIFRAGILISTIC\n";
    let p = parse(text, "oops");
    let lines: Vec<usize> = p.notes.iter().map(|n| n.line).collect();
    for want in [3, 4, 5, 6, 7, 8, 11, 12] {
        assert!(lines.contains(&want), "line {want} should have a note: {:?}", p.notes);
    }
    assert!(!lines.contains(&1) && !lines.contains(&2));
    let t = p.theme;
    assert_eq!(t.accent, Color::hex(0xe3262d), "a broken colour is the standard one");
    assert_eq!(t.slant, 20.0, "kept in range");
    assert_eq!(t.row_h, 28.0);
    assert_eq!(t.shape, Shape::Slanted);
    assert_eq!(t.font_size, 14.0 * PT);
    assert_eq!(t.logo_text.chars().count(), MAX_LOGO_TEXT);
    // A circle (background -> line -> background) falls back instead of hanging.
    assert!(t.window.a > 0.0);
}

#[test]
fn the_selection_edges_have_their_own_width_and_the_sidebar_its_own_colour() {
    // Left out: 3 wide, and the sidebar's follows the rows' edge.
    let t = parse("selection-edge: #112233\nselection-lines: true\n", "x").theme;
    assert_eq!((t.select_edge_w, t.sidebar_select_edge_w), (3.0, 3.0));
    assert_eq!(t.sidebar_select_edge, t.select_edge);
    assert_eq!(t.thin_select_edge(), 2.0, "tiles and pop-ups keep their 2");
    // Set: each on its own, and 0 takes the line away.
    let p = parse("selection-edge-width: 0\nsidebar-selection-edge-width: 6\nsidebar-selection-edge: #00ff00\nselection-edge-width: 9\n", "x");
    assert_eq!(p.notes.len(), 2, "line 4 is the same setting again, and 9 is past 6: {:?}", p.notes);
    assert_eq!((p.theme.select_edge_w, p.theme.sidebar_select_edge_w), (6.0, 6.0));
    assert_eq!(p.theme.sidebar_select_edge, Color::hex(0x00ff00));
    let t = parse("selection-edge-width: 0\n", "x").theme;
    assert_eq!((t.select_edge_w, t.thin_select_edge()), (0.0, 0.0));
}

#[test]
fn a_see_through_text_box_is_typed_in_on_the_colour_it_shows() {
    // Solid: as the skin says.
    let t = parse("input: #203040\ntext: #e0e0e0\n", "x").theme;
    assert_eq!((t.input_solid().to_colorref(), t.text_on_input().to_colorref()), (Color::hex(0x203040).to_colorref(), Color::hex(0xe0e0e0).to_colorref()));
    // See-through white over a dark toolbar: dark grey, never white.
    let t = parse("toolbar: #0a0c12\ninput: #ffffff14\ntext: #ffffffd1\n", "x").theme;
    let box_colour = t.input_solid();
    assert!(box_colour.a == 1.0 && box_colour.lightness() < 0.15, "{box_colour:?}");
    assert!(t.text_on_input().lightness() > 0.7);
}

#[test]
fn a_see_through_line_gives_the_window_border_its_look_not_white() {
    let t = parse("line: #2e2b37\n", "x").theme;
    assert_eq!(t.line_solid().to_colorref(), Color::hex(0x2e2b37).to_colorref());
    let t = parse("background: #0a0c12\nline: #ffffff1f\n", "x").theme;
    assert!(t.line_solid().lightness() < 0.2, "{:?}", t.line_solid());
}

#[test]
fn waves_are_none_still_or_moving_in_the_skins_colours() {
    use crate::theme::WaveMode;
    assert_eq!(parse("name: x\n", "x").theme.waves.mode, WaveMode::None);
    for (word, mode) in [("none", WaveMode::None), ("still", WaveMode::Still), ("Moving", WaveMode::Moving)] {
        assert_eq!(parse(&format!("waves: {word}\n"), "x").theme.waves.mode, mode, "{word}");
    }
    let p = parse("waves: moving\nwave: #bed2f0 13%\nwave-glow: #7896c8 10%\n", "x");
    assert!(p.notes.is_empty(), "{:?}", p.notes);
    assert!((p.theme.waves.line.a - 0.13).abs() < 0.01 && (p.theme.waves.glow.a - 0.10).abs() < 0.01);
    let p = parse("waves: everywhere\n", "x");
    assert_eq!((p.notes.len(), p.theme.waves.mode), (1, WaveMode::None), "{:?}", p.notes);
}

#[test]
fn the_wallpaper_lies_where_the_skin_says_and_the_bars_show_it_only_behind_everything() {
    use crate::theme::WallpaperArea;
    // Left out: the list's room (the preview covers it), and half see-through.
    let t = parse("wallpaper: x.png\n", "x").theme;
    assert_eq!((t.wallpaper_area, t.wallpaper_panels), (WallpaperArea::Middle, 0.5));
    for (word, area) in [("middle", WallpaperArea::Middle), ("middle-shrinks", WallpaperArea::Shrinks), ("Window-Sized", WallpaperArea::WindowSized), ("window", WallpaperArea::Window)] {
        assert_eq!(parse(&format!("wallpaper-area: {word}\n"), "x").theme.wallpaper_area, area, "{word}");
    }
    let p = parse("wallpaper-area: everywhere\nwallpaper-panels: 120\n", "x");
    assert_eq!(p.notes.len(), 2, "{:?}", p.notes);
    assert_eq!((p.theme.wallpaper_area, p.theme.wallpaper_panels), (WallpaperArea::Middle, 1.0));
    // The bars and panels are see-through only with the picture behind the whole window, and
    // there is one.
    let solid = Paint::Flat(Color::hex(0x336699));
    let mut t = parse("wallpaper: x.png\nwallpaper-area: window\nwallpaper-panels: 30\n", "x").theme;
    assert!(t.wallpaper_behind());
    assert!((t.through(&solid).base().a - 0.7).abs() < 0.001);
    assert_eq!(t.bar_fade(), 1.0);
    // Older Windows: behind the whole window too; their bars fade as a whole instead.
    t.era = crate::theme::Era::Xp;
    assert!(t.wallpaper_behind());
    assert_eq!(t.through(&solid), solid);
    assert!((t.bar_fade() - 0.7).abs() < 0.001);
    for text in ["wallpaper-area: window\n", "wallpaper: x.png\nwallpaper-area: window-sized\n", "wallpaper: x.png\nwallpaper-area: window\nwallpaper-opacity: 0\n"] {
        let t = parse(text, "x").theme;
        assert!(!t.wallpaper_behind(), "{text}");
        assert_eq!(t.through(&solid), solid, "{text}");
    }
}

#[test]
fn waves_show_through_the_bars_and_panels_without_a_wallpaper() {
    use crate::theme::Place;
    let solid = Paint::Flat(Color::hex(0x336699));
    let strength = |t: &crate::theme::Theme| t.through(&solid).base().a;
    // On: see-through at once, as much as the skin says, each part by its own amount.
    let t = parse("waves: still\n", "x").theme;
    assert!(t.sees_behind() && !t.wallpaper_behind() && (strength(&t) - 0.5).abs() < 0.001);
    let mut t = parse("waves: moving\nwallpaper-panels: 30\nsee-through-file-list: 100\nsee-through-sidebar: 0\n", "x").theme;
    assert!((strength(&t) - 0.7).abs() < 0.001);
    t.set_place(Place::List);
    assert!(strength(&t) < 0.001 && t.under().is_some());
    t.set_place(Place::Sidebar);
    assert!(strength(&t) > 0.999 && t.under().is_none());
    // Older Windows: their bars fade as a whole.
    t.set_place(Place::Title);
    t.era = crate::theme::Era::Xp;
    assert!(t.through(&solid) == solid && (t.bar_fade() - 0.7).abs() < 0.001);
    // With a picture only behind the files, too. Without waves, as before: solid.
    assert!(parse("waves: still\nwallpaper: x.png\n", "x").theme.sees_behind());
    for text in ["wallpaper-panels: 80\n", "waves: none\nsee-through-sidebar: 80\nwallpaper: x.png\n"] {
        let t = parse(text, "x").theme;
        assert!(!t.sees_behind() && t.through(&solid) == solid && t.bar_fade() == 1.0, "{text}");
    }
}

#[test]
fn colours_take_every_form() {
    let p = parse("accent: #abc\nbackground: #11223380\ntoolbar: rgb(10, 20, 30)\npanel: none\nhover: accent 50%\nline: 'Accent'\n", "x");
    assert!(p.notes.is_empty(), "{:?}", p.notes);
    let t = p.theme;
    assert_eq!(t.accent, Color::hex(0xaabbcc));
    assert_eq!(hex_of(t.window), "#11223380");
    assert_eq!(t.toolbar, Color::rgba(10, 20, 30, 1.0));
    assert_eq!(t.panel.a, 0.0);
    assert_eq!(t.hover, Color::hex(0xaabbcc).with_alpha(0.5));
    assert_eq!(t.line, t.accent);
    assert_eq!(hex_of(Color::hex(0x76b900)), "#76b900");
    assert_eq!(parse_hex("#76B900"), Some(Color::hex(0x76b900)));
    assert_eq!(parse_hex("76b900"), None);
    assert_eq!(parse_hex("#76b90"), None);
}

#[test]
fn names_are_forgiving() {
    assert_eq!(normalize_key("  Title Bar "), "title-bar");
    assert_eq!(normalize_key("title_bar"), "title-bar");
    assert_eq!(normalize_key("WINDOW"), "background");
    assert_eq!(normalize_key("accent-tint"), "selection");
    let p = parse("Accent = #00ff00;\nFont-Family: \"Cascadia Code\", 'Consolas'\nfont size: 12px\nshape: Rounded\nradius: 4px\n", "x");
    assert!(p.notes.is_empty(), "{:?}", p.notes);
    assert_eq!(p.theme.accent, Color::hex(0x00ff00));
    assert_eq!(p.theme.font, "Cascadia Code, Consolas");
    assert_eq!(p.theme.font_size, 12.0);
    assert_eq!((p.theme.shape, p.theme.radius), (Shape::Rounded, 4.0));
    assert_eq!(p.theme.lean(8.0), 0.0);
    assert_eq!(p.theme.corner(30.0), 4.0);
    // Only "slant": the path's box follows in proportion.
    let s = parse("slant: 12", "x").theme;
    assert_eq!((s.slant, s.path_slant, s.lean(8.0), s.lean(6.0)), (12.0, 9.0, 12.0, 9.0));
}

#[test]
fn changing_a_value_keeps_the_rest_of_the_text() {
    let text = "// my notes\r\nname: Mine\r\naccent: #e3262d   // red\r\n\r\ntext: #ffffff\r\n";
    let changed = with_value(text, "Accent", "#76b900");
    assert_eq!(changed, "// my notes\r\nname: Mine\r\naccent: #76b900   // red\r\n\r\ntext: #ffffff\r\n");
    assert_eq!(value_in(&changed, "accent").as_deref(), Some("#76b900"));
    let added = with_value(text, "shape", "straight");
    assert!(added.ends_with("text: #ffffff\r\nshape: straight\r\n"));
    assert_eq!(value_in(&added, "SHAPE").as_deref(), Some("straight"));
    // Two lines for the same thing: the one that counts (the last) changes.
    let twice = with_value("accent: #111111\naccent: #222222\n", "accent", "#333333");
    assert_eq!(twice, "accent: #111111\r\naccent: #333333\r\n");
    // A copy gets its own name and a new note at the top.
    let copy = copy_text(BUILT_IN[1].1, "My skin", "Lilac (Light)");
    let p = parse(&copy, "x");
    assert_eq!(p.name, "My skin");
    assert!(p.notes.is_empty(), "{:?}", p.notes);
    assert_eq!(p.theme, built_in_theme("lilac-light"));
    assert!(copy.starts_with(HEADER));
}

#[test]
fn the_built_in_skins_are_written_the_same_way() {
    // The same first line, the same lines about the skin, the same headings: only values differ.
    // The ones to download too.
    for (id, text) in BUILT_IN.into_iter().chain(MORE) {
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[..2], [HEADER, ""], "{id}");
        let keys: Vec<&str> = lines[2..6].iter().map(|l| l.split(':').next().unwrap_or("")).collect();
        assert_eq!(keys, ["name", "description", "dark", "twin"], "{id}");
        let notes: Vec<&str> = lines[1..].iter().copied().filter(|l| l.starts_with("//") || l.contains(" //")).collect();
        assert!(notes.iter().all(|n| ["// Colours", "// Shapes and text", "// Styles"].contains(n)), "{id}: {notes:?}");
    }
}

#[test]
fn light_and_dark_versions_pair_up() {
    let mut lib = Library::new();
    assert_eq!(lib.twin(DEFAULT, false), DEFAULT_LIGHT);
    assert_eq!(lib.twin(DEFAULT_LIGHT, true), DEFAULT);
    assert_eq!(lib.twin(DEFAULT_LIGHT, false), DEFAULT_LIGHT);
    assert_eq!(lib.twin("file:gone", true), "file:gone");
    // The person's own: by name, only among their own.
    let own = vec![
        Entry::new("file:Moss".into(), "name: Moss\ndark: true\n".into(), Some(PathBuf::from("C:\\s\\Moss.glint")), "Moss"),
        Entry::new("file:moss light".into(), "name: Moss (Light)\ndark: false\n".into(), Some(PathBuf::from("C:\\s\\moss light.glint")), "x"),
        Entry::new("file:Alone".into(), "name: Alone\n".into(), Some(PathBuf::from("C:\\s\\Alone.glint")), "Alone"),
        Entry::new("file:fake".into(), "name: Lilac (Light)\ndark: false\n".into(), Some(PathBuf::from("C:\\s\\fake.glint")), "x"),
        // Downloaded AMD Radeon files pair up as they did when built in.
        Entry::new("file:AMD Radeon".into(), MORE[0].1.into(), Some(PathBuf::from("C:\\s\\AMD Radeon.glint")), "AMD Radeon"),
        Entry::new("file:AMD Radeon (Light)".into(), MORE[1].1.into(), Some(PathBuf::from("C:\\s\\AMD Radeon (Light).glint")), "AMD Radeon (Light)"),
    ];
    lib.take_own(own);
    assert_eq!(lib.twin("file:Moss", false), "file:moss light");
    assert_eq!(lib.twin("file:moss light", true), "file:Moss");
    assert_eq!(lib.twin("file:Alone", false), "file:Alone");
    assert_eq!(lib.twin(DEFAULT, false), DEFAULT_LIGHT, "a built-in pairs with a built-in");
    assert_eq!(lib.twin("file:AMD Radeon", false), "file:AMD Radeon (Light)");
    assert_eq!(lib.twin("file:AMD Radeon (Light)", true), "file:AMD Radeon");
    // Built-ins first, then the person's by name.
    let names: Vec<String> = lib.names().into_iter().map(|(_, n)| n).collect();
    assert_eq!(names, ["Lilac", "Lilac (Light)", "Chrome", "Alone", "AMD Radeon", "AMD Radeon (Light)", "Lilac (Light)", "Moss", "Moss (Light)"]);
    assert_eq!(lib.free_name("Moss"), "Moss 2");
    assert_eq!(lib.free_name("New"), "New");
}

#[test]
fn ids_and_file_names() {
    assert_eq!(id_or_default(""), DEFAULT);
    assert_eq!(id_or_default(" "), DEFAULT);
    assert_eq!(id_or_default("chrome"), "chrome");
    assert_eq!((id_or_default("nvidia"), id_or_default("amd-radeon-light")), (DEFAULT.to_string(), DEFAULT_LIGHT.to_string()), "no longer built in");
    assert_eq!(id_or_default("file:Mine"), "file:Mine");
    assert_eq!(file_stem("My: skin?"), "My skin");
    assert_eq!(file_stem(" ..con "), "con skin");
    assert_eq!(file_stem("COM1"), "COM1 skin");
    // A device's name with a dot after it is the device too.
    assert_eq!(file_stem("NUL.dark"), "NUL skin.dark");
    assert_eq!(file_stem("Con.Light"), "Con skin.Light");
    assert_eq!(file_stem("COM1.x"), "COM1 skin.x");
    assert_eq!(file_stem("lpt\u{b9}"), "lpt\u{b9} skin");
    assert_eq!(file_stem("Console"), "Console");
    assert_eq!(file_stem("COM10"), "COM10");
    assert_eq!(file_stem("///"), "My skin");
    assert_eq!(id_for("Night / Day"), "file:Night Day");
    assert_eq!(base_name("Moss (Light)"), "Moss");
    assert_eq!(base_name("Moss (light)"), "Moss");
    assert_eq!(base_name("Moss"), "Moss");
    assert_eq!(decode(b"\xef\xbb\xbfname: x"), "name: x");
    assert_eq!(decode(&[0xFF, 0xFE, b'a', 0, b':', 0]), "a:");
    assert_eq!(decode(&[0xFE, 0xFF, 0, b'a', 0, b':']), "a:");
}

/// A skin file saved as ANSI (Notepad's old default) reads in the PC's own code page, not in
/// Glint's own one (its manifest makes that UTF-8, where an é as one byte is not a letter).
#[test]
fn an_ansi_skin_file_reads_in_the_pcs_own_code_page() {
    if crate::search::ansi_code_page() == 1252 {
        assert_eq!(decode(b"name: Caf\xE9 cr\xE8me"), "name: Caf\u{e9} cr\u{e8}me");
    }
    // Plain UTF-8 stays as it is.
    assert_eq!(decode("name: Caf\u{e9}".as_bytes()), "name: Caf\u{e9}");
}

#[test]
fn a_long_name_still_finds_a_free_one() {
    // A file name keeps 60 characters: each copy's number has to fit in them (or "... 2",
    // "... 3" are all the same file, none is ever free, and Glint hangs looking).
    let mut lib = Library::new();
    let long = "A skin whose name is far too long to fit in a file name of its own";
    let mut ids = HashSet::new();
    for n in 1..=12 {
        let name = lib.free_name(long);
        assert!(n == 1 || name.ends_with(&format!(" {n}")), "{name}");
        assert!(ids.insert(id_for(&name).to_lowercase()), "{name} is taken");
        lib.add_for_tests(&id_for(&name), &format!("name: {name}\n"));
    }
}

#[test]
fn files_are_written_atomically_and_listed() {
    let dir = std::env::temp_dir().join(format!("glint-skin-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let file = dir.join("Mine.glint");
    write_atomic(&file, "name: Mine\naccent: #123456\n").unwrap();
    write_atomic(&file, "name: Mine\naccent: #654321\n").unwrap();
    std::fs::write(dir.join("notes.txt"), "not a skin").unwrap();
    std::fs::write(dir.join("Other.GLINT"), "accent: #00ff00").unwrap();
    // A skin in a folder of its own, next to its picture.
    std::fs::create_dir_all(dir.join("Pink")).unwrap();
    std::fs::write(dir.join("Pink").join("Pink.glint"), "wallpaper: pink.png").unwrap();
    std::fs::write(dir.join("Pink").join("pink.png"), "not really a picture").unwrap();
    // Another of the same file name in a folder of its own, with its own picture of that name.
    std::fs::create_dir_all(dir.join("Rose")).unwrap();
    std::fs::write(dir.join("Rose").join("Pink.glint"), "name: Rose\nwallpaper: pink.png").unwrap();
    std::fs::write(dir.join("Rose").join("pink.png"), "not really a picture").unwrap();
    let listing = read_folder(&dir);
    let listed = &listing.own;
    let ids: Vec<&str> = listed.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, ["file:Mine", "file:Other", "file:Pink\\Pink", "file:Rose\\Pink"]);
    let mut lib = Library::new();
    lib.take_own(listed.clone());
    assert_eq!(lib.find("file:Rose\\Pink").map(|e| e.name.as_str()), Some("Rose"));
    assert_eq!(lib.theme("file:Pink", true).wallpaper, dir.join("Pink").join("pink.png").to_string_lossy());
    // Its picture next to it is found for the skin editor's notes too.
    assert!(lib.notes("file:Pink").is_empty() && lib.notes("file:Rose\\Pink").is_empty(), "{:?}", lib.notes("file:Pink"));
    assert_eq!(lib.theme("file:Rose\\Pink", true).wallpaper, dir.join("Rose").join("pink.png").to_string_lossy());
    assert!(listed[0].text.contains("#654321"));
    assert_eq!(listed[1].name, "Other", "no name: the file's name");
    assert!(std::fs::read_dir(&dir).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().ends_with(".tmp")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_hostile_skin_never_stops_glint() {
    // Odd bytes, odd numbers, odd lengths: every one is read without a panic or a hang, and every
    // size stays in its range.
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let pieces = [
        "accent", "background", "slant", "row-height", "font-size", "radius", "font", "name", "logo-text", ":", "=", " ", "%", "#", "//", "\n",
        "NaN", "inf", "-inf", "1e39", "-0", "999999999999", "rgb(", ")", ",", "accent 50%", "accent NaN%", "\u{feff}", "\u{1f600}", "\"", "'", "{", "}",
        "title-bar", "#fff", "45%", "linear-gradient(", "to bottom", "buttons", "liquid", "twin", "scrollbar-width", "tabs", "pills",
    ];
    for _ in 0..400 {
        let mut text = String::new();
        for _ in 0..(next() % 60) {
            text.push_str(pieces[(next() % pieces.len() as u64) as usize]);
        }
        let bytes: Vec<u8> = (0..(next() % 40)).map(|_| next() as u8).collect();
        text.push_str(&decode(&bytes));
        let t = parse(&text, "fuzz").theme;
        assert!((0.0..=20.0).contains(&t.slant) && (0.0..=16.0).contains(&t.radius) && (20.0..=48.0).contains(&t.row_h), "{text:?}");
        assert!(t.font_size.is_finite() && t.accent.a.is_finite() && t.hover.a.is_finite() && t.accent_tint.a.is_finite(), "{text:?}");
        assert!(t.titlebar.r.is_finite() && (4.0..=18.0).contains(&t.scrollbar_w), "{text:?}");
        if let Some(g) = t.titlebar_paint.gradient() {
            assert!(g.stops().windows(2).all(|s| s[0].at <= s[1].at) && g.stops().len() <= MAX_STOPS, "{text:?}");
        }
        let _ = with_value(&text, "accent", "#123456");
    }
    // Huge values are cut down to size.
    let long = format!("name: {}\ndescription: {}\nfont: {}\nselection: accent NaN%\n", "n".repeat(10_000), "d".repeat(10_000), "F, ".repeat(5_000));
    let p = parse(&long, "x");
    assert!(p.name.chars().count() <= MAX_NAME && p.description.chars().count() <= MAX_DESCRIPTION);
    assert!(p.theme.font.split(", ").count() <= MAX_FONTS);
    assert!(p.theme.accent_tint.a.is_finite(), "a strength that isn't a number is the standard one");
    assert!(p.notes.iter().any(|n| n.line == 4));
}

/// Every colour, shape and size of a theme that existed before paints and styles, as text.
fn old_fields(t: &Theme) -> String {
    let h = hex_of;
    format!(
        "{} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {:?} {} {} {} {} {} {} {} {} {}",
        t.dark, h(t.window), h(t.titlebar), h(t.toolbar), h(t.panel), h(t.sidebar), h(t.statusbar), h(t.input), h(t.chip), h(t.chip_hover),
        h(t.text), h(t.text_strong), h(t.muted), h(t.disabled), h(t.accent), h(t.accent_tint), h(t.select_edge), h(t.on_accent), h(t.hover),
        h(t.button_hover), h(t.button_pressed), h(t.crumb_hover), h(t.line), h(t.scroll_thumb), h(t.scroll_thumb_hover), h(t.bar_track),
        h(t.logo), h(t.logo_ink), h(t.tab_line), h(t.toolbar_line), h(t.caption_hover), h(t.caption_pressed), h(t.close_hover),
        t.shape, t.menus_dark, t.slant, t.path_slant, t.radius, t.row_h, t.tab_line_w, t.toolbar_line_w, t.font, t.font_size
    )
}

#[test]
fn the_older_skins_look_exactly_as_they_did() {
    // As the four skins read before gradients, the new colours and the styles existed (they are
    // files to download now; the base is AMD Radeon's values).
    let before = [
        ("AMD Radeon", "true #0e0e10 #0e0e10 #151517 #1b1b1e #0e0e10 #0e0e10 #0e0e10 #232327 #2c2c31 #e8e8ea #ffffff #8d8d96 #4a4a50 #e3262d #e3262d29 #e3262d #ffffff #202024 #232327 #2c2c31 #1b1b1e #2a2a2f #3a3a40 #4d4d55 #2a2a2f #e3262d #ffffff #e3262d #e3262d #232327 #2c2c31 #e3262d Slanted true 8 6 6 28 3 2 Segoe UI Variable Text, Segoe UI 12"),
        ("AMD Radeon (Light)", "false #e9e9ec #e9e9ec #f5f5f7 #ffffff #e9e9ec #e9e9ec #ffffff #e6e6ea #dcdce1 #1d1d1f #1d1d1f #6b6b73 #b8b8be #e3262d #e3262d1f #e3262d #ffffff #f3f3f5 #e6e6ea #dcdce1 #ededf0 #e0e0e4 #c6c6cc #a9a9b0 #dcdce1 #e3262d #ffffff #e3262d #e3262d #dcdce1 #dcdce1b3 #e3262d Slanted false 8 6 6 28 3 2 Segoe UI Variable Text, Segoe UI 12"),
        ("NVIDIA", "true #0f0f0f #0f0f0f #1a1a1a #222222 #0f0f0f #0f0f0f #0f0f0f #2b2b2b #363636 #ffffff #ffffff #a3a3a3 #505050 #76b900 #76b90033 #76b900 #0f0f0f #2a2a2a #2b2b2b #363636 #222222 #333333 #3d3d3d #575757 #333333 #76b900 #0f0f0f #76b900 #2b2b2b #2b2b2b #363636 #76b900 Straight true 0 0 2 28 3 1 NVIDIA Sans, Segoe UI Variable Text, Segoe UI 12"),
        ("NVIDIA (Light)", "false #e6e6e6 #e6e6e6 #f4f4f4 #ffffff #e6e6e6 #e6e6e6 #ffffff #e2e2e2 #d4d4d4 #1a1a1a #000000 #666666 #b3b3b3 #76b900 #76b9002e #76b900 #0f0f0f #f0f0f0 #e2e2e2 #d4d4d4 #ececec #dcdcdc #c4c4c4 #a6a6a6 #d4d4d4 #76b900 #0f0f0f #76b900 #dcdcdc #d4d4d4 #d4d4d4b3 #76b900 Straight false 0 0 2 28 3 1 NVIDIA Sans, Segoe UI Variable Text, Segoe UI 12"),
    ];
    assert_eq!(old_fields(&base_theme(true)), before[0].1, "the dark base");
    assert_eq!(old_fields(&base_theme(false)), before[1].1, "the light base");
    for (id, want) in before {
        let t = more_theme(id);
        assert_eq!(old_fields(&t), want, "{id}");
        // Every surface is its old colour, flat.
        for (paint, colour) in [
            (t.window_paint, t.window),
            (t.titlebar_paint, t.titlebar),
            (t.toolbar_paint, t.toolbar),
            (t.panel_paint, t.panel),
            (t.sidebar_paint, t.sidebar),
            (t.statusbar_paint, t.statusbar),
            (t.input_paint, t.input),
            (t.chip_paint, t.chip),
            (t.chip_hover_paint, t.chip_hover),
            (t.accent_paint, t.accent),
            (t.accent_tint_paint, t.accent_tint),
            (t.hover_paint, t.hover),
            (t.scroll_thumb_paint, t.scroll_thumb),
            (t.scroll_thumb_hover_paint, t.scroll_thumb_hover),
            (t.bar_track_paint, t.bar_track),
            (t.logo_paint, t.logo),
        ] {
            assert_eq!(paint, Paint::Flat(colour), "{id}");
        }
        // The newer colours follow the ones the parts were drawn with before them.
        assert_eq!((t.tab, t.tab_active), (Paint::CLEAR, t.toolbar_paint), "{id}");
        assert_eq!((t.tab_text, t.tab_active_text, t.tab_border.a, t.highlight.a), (t.muted, t.text, 0.0, 0.0), "{id}");
        assert_eq!((t.sidebar_panel, t.panel_header, t.panel_header_text), (t.panel_paint, t.toolbar_paint, t.muted), "{id}");
        assert_eq!((t.sidebar_selection, t.sidebar_selection_text), (t.accent_tint_paint, t.text_strong), "{id}");
        assert_eq!((t.list_header, t.list_header_text, t.column_line.a, t.status_text), (t.panel_paint, t.muted, 0.0, t.muted), "{id}");
        assert_eq!(t.status_line.a, 0.0, "{id}");
        assert_eq!((t.selection_text, t.selection_details, t.input_border.a, t.button_text), (t.text_strong, t.text, 0.0, t.text), "{id}");
        assert_eq!((t.marble, t.marble_close, t.usage_fill), (Paint::Flat(t.muted), Paint::Flat(t.close_hover), t.accent_paint), "{id}");
        assert!(t.scrollbar_track.is_clear() && t.scrollbar_border.a == 0.0 && t.scrollbar_grip_lines == t.muted, "{id}");
        // And the styles are the ones Glint always had.
        assert_eq!((t.buttons, t.caption_buttons, t.tabs, t.sidebar_style), (ButtonStyle::Flat, CaptionStyle::Symbols, TabStyle::Attached, SidebarStyle::Plain), "{id}");
        assert_eq!((t.scrollbar_grip, t.scrollbar_w, t.scrollbar_margin()), (false, size::SCROLLBAR_W, size::SCROLLBAR_MARGIN), "{id}");
        // No older Windows: today's icons, titles and menus as they were drawn before.
        assert_eq!((t.era, t.icons, t.title_font.as_str()), (Era::None, IconSet::Windows, ""), "{id}");
        assert_eq!((t.title_text, t.title_text_inactive, t.title_shadow.a, t.titlebar_inactive_paint), (t.text, t.muted, 0.0, t.titlebar_paint), "{id}");
        assert!(t.bevel_highlight.a == 0.0 && t.bevel_light.a == 0.0 && t.bevel_shadow.a == 0.0 && t.bevel_dark.a == 0.0, "{id}");
        assert_eq!((t.menu.a, t.sidebar_text), (0.0, t.text), "{id}");
    }
    // The tests' Theme::dark/light are the base, not the default skin (Lilac).
    assert_eq!((Theme::dark(), Theme::light()), (base_theme(true), base_theme(false)));
    assert_ne!(Theme::dark(), built_in_theme(DEFAULT));
    // A skin of the person's that names none of the newer things looks like its base skin did.
    let mine = parse("name: Mine\naccent: #3a7d44\ntoolbar: #202020\n", "x").theme;
    assert_eq!((mine.tab_active, mine.usage_fill, mine.logo_paint), (Paint::Flat(Color::hex(0x202020)), Paint::Flat(Color::hex(0x3a7d44)), Paint::Flat(Color::hex(0x3a7d44))));
}

/// The stops of a paint, as (position in %, colour) - rounded so they compare plainly.
fn stops(p: Paint) -> Vec<(u32, String)> {
    match p {
        Paint::Flat(c) => vec![(0, hex_of(c))],
        Paint::Gradient(g) => g.stops().iter().map(|s| ((s.at * 100.0).round() as u32, hex_of(s.color))).collect(),
    }
}

#[test]
fn colours_can_be_gradients() {
    let text = "title-bar: #fdfdfd, #c3cddb 45%, #8d9db8 55%, #dfe6f0\n\
                    toolbar: #000, #888, #fff\n\
                    panel: #000, #111 20%, #222, #333, #444 80%, #555\n\
                    sidebar: linear-gradient(180deg, #ffffff 0%, #000000 100%);\n\
                    status-bar: rgb(1, 2, 3), #ffffff\n\
                    input: accent 50% 30%, #ffffff\n\
                    hover: #000000 60%, #ffffff 20%\n\
                    accent: #102030\n\
                    button: title-bar\n\
                    selection: toolbar 50%\n\
                    tab-active: #ffffff, title-bar\n";
    let p = parse(text, "x");
    assert!(p.notes.is_empty(), "{:?}", p.notes);
    let t = p.theme;
    assert_eq!(stops(t.titlebar_paint), [(0, "#fdfdfd".into()), (45, "#c3cddb".into()), (55, "#8d9db8".into()), (100, "#dfe6f0".into())]);
    // Without a %: spread evenly between their neighbours.
    assert_eq!(stops(t.toolbar_paint).iter().map(|s| s.0).collect::<Vec<_>>(), [0, 50, 100]);
    assert_eq!(stops(t.panel_paint).iter().map(|s| s.0).collect::<Vec<_>>(), [0, 20, 40, 60, 80, 100]);
    // CSS's own way of writing it, its direction left out.
    assert_eq!(stops(t.sidebar_paint), [(0, "#ffffff".into()), (100, "#000000".into())]);
    assert_eq!(stops(t.statusbar_paint)[0], (0, "#010203".into()));
    // A strength, then the position.
    assert_eq!(stops(t.input_paint)[0], (30, "#10203080".into()));
    // A position before an earlier one moves up to it.
    assert_eq!(stops(t.hover_paint).iter().map(|s| s.0).collect::<Vec<_>>(), [60, 60]);
    // A name stands for the whole gradient (at a strength too); inside a gradient, for its one colour.
    assert_eq!(t.chip_paint, t.titlebar_paint);
    assert_eq!(t.accent_tint_paint, t.toolbar_paint.with_strength(0.5));
    assert_eq!(stops(t.tab_active)[1], (100, hex_of(t.titlebar_paint.base())));
    // The colour that stands for a gradient: its average along its length.
    assert_eq!(t.titlebar, t.titlebar_paint.base());
    assert_eq!(hex_of(t.toolbar), "#848484", "a quarter black, half #888, a quarter white");
    assert_eq!(hex_of(Paint::even(&[Color::hex(0), Color::hex(0xffffff)]).base()), "#808080");
    assert_eq!(Paint::from(Color::hex(0x123456)).base(), Color::hex(0x123456));
    // A gradient on the background is light or dark by its first colour.
    assert!(!parse("background: #f4f7fb, #cfd8e6", "x").theme.dark);
    assert!(parse("background: #101010 0%, #f0f0f0", "x").theme.dark);
}

#[test]
fn bad_gradient_colours_are_noted_and_fall_back_to_a_flat_colour() {
    let text = "title-bar: #fdfdfd, wobble, #000000\n\
                    toolbar: #ffffff, #000000 5x%\n\
                    panel: wobble, nope\n\
                    hover: #ffffff,,#000000\n\
                    sidebar: #000, #111, #222, #333, #444, #555, #666, #777, #888, #999\n";
    let p = parse(text, "x");
    let lines: Vec<usize> = p.notes.iter().map(|n| n.line).collect();
    assert_eq!(lines, [1, 2, 3, 4, 5], "{:?}", p.notes);
    let t = p.theme;
    assert_eq!(t.titlebar_paint, Paint::Flat(Color::hex(0xfdfdfd)), "its first good colour, flat");
    assert!(p.notes[0].text.contains("wobble") && p.notes[0].text.contains("#fdfdfd"), "{}", p.notes[0].text);
    assert_eq!(t.toolbar_paint, Paint::Flat(Color::hex(0xffffff)));
    assert!(p.notes[1].text.contains("5x%"), "{}", p.notes[1].text);
    assert_eq!(t.panel_paint, base_theme(true).panel_paint, "no good colour at all: the base's");
    assert_eq!(t.hover_paint, Paint::Flat(Color::hex(0xffffff)));
    assert_eq!(stops(t.sidebar_paint).len(), MAX_STOPS, "at most 8 colours, the rest left out");
    // Styles that aren't one of their words are noted too.
    let p = parse("buttons: wobbly\ntabs: pill\nsidebar-style: PANELS\ncaption-buttons: 3\nscrollbar-grip: maybe\nscrollbar-width: 40\n", "x");
    let lines: Vec<usize> = p.notes.iter().map(|n| n.line).collect();
    assert_eq!(lines, [1, 4, 5, 6], "{:?}", p.notes);
    assert_eq!((p.theme.buttons, p.theme.tabs, p.theme.sidebar_style, p.theme.caption_buttons), (ButtonStyle::Flat, TabStyle::Pills, SidebarStyle::Panels, CaptionStyle::Symbols));
    assert_eq!((p.theme.scrollbar_grip, p.theme.scrollbar_w), (false, 18.0));
    // How see-through 7's glass is: a number or a percentage, at most 90.
    assert_eq!(parse("see-through: 35%\n", "x").theme.see_through, 0.35);
    let p = parse("see-through: 120\n", "x");
    assert_eq!((p.theme.see_through, p.notes.len()), (0.9, 1));
    assert_eq!(parse("era: 7\n", "x").theme.see_through, 0.0, "solid unless the skin says");
    // The wallpaper's zoom, and where it sits across and up and down.
    let t = parse("wallpaper-zoom: 50\nwallpaper-position: left bottom\n", "x").theme;
    assert_eq!((t.wallpaper_zoom, t.wallpaper_at, t.wallpaper_at_y), (1.5, 0.0, Some(1.0)));
    let t = parse("wallpaper-position: middle\n", "x").theme;
    assert_eq!((t.wallpaper_zoom, t.wallpaper_at, t.wallpaper_at_y), (1.0, 0.5, None));
    assert_eq!(parse("wallpaper-position: top\n", "x").theme.wallpaper_at_y, Some(0.0));
    // Up and down first is fine too.
    for (v, at) in [("top right", (1.0, Some(0.0))), ("right top", (1.0, Some(0.0))), ("bottom left", (0.0, Some(1.0))), ("middle right", (1.0, Some(0.5)))] {
        let t = parse(&format!("wallpaper-position: {v}\n"), "x").theme;
        assert_eq!((t.wallpaper_at, t.wallpaper_at_y), at, "{v}");
    }
    assert_eq!(parse("wallpaper-zoom: -100\n", "x").theme.wallpaper_zoom, 0.5);
    assert_eq!(parse("wallpaper-zoom: 900\n", "x").theme.wallpaper_zoom, 6.0);
}

/// The skins shared as files (next to the source, not built in) read cleanly too, each with its
/// era. Skipped where the folder isn't there.
#[test]
fn the_shared_skin_files_read_cleanly() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("glint-test").join("skins");
    let Ok(listing) = std::fs::read_dir(&dir) else { return };
    // The skins there, and in folders one level down (as Glint reads a skins folder), each
    // read next to its pictures.
    let mut files: Vec<(PathBuf, PathBuf)> = Vec::new();
    for entry in listing.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let inner = std::fs::read_dir(&path).unwrap().flatten().map(|e| (e.path(), path.clone()));
            files.extend(inner);
        } else {
            files.push((path, dir.clone()));
        }
    }
    files.retain(|(f, _)| f.extension().is_some_and(|e| e.eq_ignore_ascii_case("glint")));
    let mut read = 0;
    for (file, next_to) in files {
        let text = std::fs::read_to_string(&file).unwrap();
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        let p = parse_in(&text, &name, Some(&next_to));
        assert!(p.notes.is_empty(), "{name}: {:?}", p.notes);
        // The older Windows looks each have an era; the picture skins have a wallpaper instead.
        assert!(value_in(&text, "era").is_some() || value_in(&text, "wallpaper").is_some(), "{name} has no era");
        read += 1;
    }
    assert!(read >= 6);
}

#[test]
fn chrome_and_gunmetal_are_liquid_chrome_and_a_pair() {
    let chrome_text = BUILT_IN.iter().find(|(i, _)| *i == "chrome").unwrap().1;
    for (id, dark, text) in [("chrome", false, chrome_text), ("gunmetal", true, MORE[4].1)] {
        let p = parse(text, id);
        assert!(p.notes.is_empty(), "{id}: {:?}", p.notes);
        let t = p.theme;
        assert_eq!(t.dark, dark, "{id}");
        assert_eq!((t.buttons, t.caption_buttons, t.tabs, t.sidebar_style), (ButtonStyle::Liquid, CaptionStyle::Marbles, TabStyle::Pills, SidebarStyle::Panels), "{id}");
        assert!(t.scrollbar_grip && t.scrollbar_w > size::SCROLLBAR_W && !t.scrollbar_track.is_clear(), "{id}");
        assert_eq!((t.shape, t.radius, t.font.as_str(), t.font_size), (Shape::Rounded, 10.0, "Verdana, Tahoma, Segoe UI", 8.0 * PT), "{id}");
        for paint in [t.titlebar_paint, t.toolbar_paint, t.sidebar_paint, t.chip_paint, t.marble, t.marble_close, t.scroll_thumb_paint, t.scrollbar_track, t.list_header, t.panel_header] {
            assert!(paint.gradient().is_some(), "{id}: {paint:?}");
        }
        assert_eq!(t.select_edge.a, 0.0, "{id}: no edge on selected rows");
    }
    let chrome = built_in_theme("chrome");
    assert_eq!(stops(chrome.titlebar_paint), [(0, "#fdfdfd".into()), (45, "#c3cddb".into()), (55, "#8d9db8".into()), (100, "#dfe6f0".into())]);
    assert_eq!((chrome.accent, chrome.text, chrome.button_text), (Color::hex(0x5a82c8), Color::hex(0x112233), Color::hex(0xffffff)));
    let lib = Library::new();
    let chrome = lib.find("chrome").unwrap();
    assert_eq!((chrome.name.as_str(), chrome.description.as_str()), ("Chrome", "Year 2000 chrome: shiny silver-blue, liquid buttons"));
    let gunmetal = parse(MORE[4].1, "x");
    assert_eq!((gunmetal.name.as_str(), gunmetal.description.as_str()), ("Gunmetal", "Year 2000 chrome in dark gunmetal, liquid buttons"));
}

#[test]
fn twins_named_in_the_skin_pair_up() {
    let mut lib = Library::new();
    assert_eq!(lib.twin("chrome", true), "chrome", "Gunmetal isn't built in");
    assert_eq!(lib.twin("chrome", false), "chrome");
    // Gunmetal downloaded into the skins folder is Chrome's dark side again.
    lib.add_for_tests("file:Gunmetal", MORE[4].1);
    assert_eq!(lib.twin("chrome", true), "file:Gunmetal");
    assert_eq!(lib.twin("file:Gunmetal", false), "chrome");
    assert_eq!(lib.twin(DEFAULT, false), DEFAULT_LIGHT, "names still pair up");
    // The person's own: by id or by name, and one named by the other half works both ways.
    lib.add_for_tests("file:Dusk", "name: Dusk\ndark: true\ntwin: Morning glow\n");
    lib.add_for_tests("file:Morning glow", "name: Morning glow\ndark: false\n");
    lib.add_for_tests("file:Night", "name: Night\ndark: true\ntwin: chrome\n");
    lib.add_for_tests("file:Wrong", "name: Wrong\ndark: true\ntwin: file:Gunmetal\n");
    assert_eq!(lib.twin("file:Dusk", false), "file:Morning glow");
    assert_eq!(lib.twin("file:Morning glow", true), "file:Dusk");
    assert_eq!(lib.twin("file:Night", false), "chrome");
    assert_eq!(lib.twin("file:Wrong", false), "file:Wrong", "a twin that's dark too isn't the light version");
    // A light skin of the person's naming Lilac doesn't take Lilac's light side.
    lib.add_for_tests("file:Mine light", "name: Mine light\ndark: false\ntwin: Lilac\n");
    assert_eq!(lib.twin(DEFAULT, false), DEFAULT_LIGHT);
    // Names pair up whatever the spaces and capitals, in any letters.
    lib.add_for_tests("file:Moss", "name: Moss\ndark: true\n");
    lib.add_for_tests("file:Moss light", "name: Moss  (Light)\ndark: false\n");
    lib.add_for_tests("file:Elan", "name: \u{c9}lan\ndark: true\n");
    lib.add_for_tests("file:elan light", "name: \u{e9}lan (Light)\ndark: false\n");
    assert_eq!((lib.twin("file:Moss", false), lib.twin("file:Moss light", true)), ("file:Moss light".into(), "file:Moss".into()));
    assert_eq!((lib.twin("file:Elan", false), lib.twin("file:elan light", true)), ("file:elan light".into(), "file:Elan".into()));
    // A dark skin called "X (Light)" says why it doesn't pair up.
    assert_eq!(parse("name: Moss (Light)\ndark: true\n", "x").notes.len(), 1);
    assert!(parse("name: Moss (Light)\ndark: false\n", "x").notes.is_empty());
    // A copy is a skin of its own: it doesn't take the original's other half.
    let copy = copy_text(BUILT_IN[2].1, "My chrome", "Chrome");
    let p = parse(&copy, "x");
    assert!(p.notes.is_empty(), "{:?}", p.notes);
    assert_eq!((p.twin.as_str(), p.name.as_str()), ("", "My chrome"));
    assert_eq!(p.theme, built_in_theme("chrome"));
}

#[test]
fn values_come_back_as_written() {
    for name in ["Night // Day", "Moss;", "\"Moss\"", "'Moss'", "Moss,", " Moss", "a // b // c", "Plain"] {
        let t = with_value("dark: true\n", "name", name);
        assert_eq!(value_in(&t, "name").as_deref(), Some(name), "{t}");
        assert!(parse(&t, "x").notes.is_empty(), "{t}");
    }
    // Plain values aren't quoted; a note after a quoted value stays a note.
    assert_eq!(with_value("", "name", "Plain"), "name: Plain\r\n");
    assert_eq!(value_in("name: \"Night // Day\" // my note\n", "name").as_deref(), Some("Night // Day"));
    let t = with_value("name: x // my note\n", "name", "Night // Day");
    assert_eq!(t, "name: \"Night // Day\" // my note\r\n");
    // A network path written without quotes is a value, not a note.
    assert_eq!(value_in("wallpaper: //server/share/a.png\n", "wallpaper").as_deref(), Some("//server/share/a.png"));
}

#[test]
fn new_and_renamed_skins_never_write_over_another_file() {
    let dir = std::env::temp_dir().join(format!("glint-skin-safe-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let theirs = dir.join("Taken.glint");
    std::fs::write(&theirs, "name: Someone else's\n").unwrap();
    // A new skin whose file turned out to be there already: refused, the file kept.
    let new = run_job(FileJob::Write { file: theirs.clone(), text: "name: Mine\n".into(), name: "Mine".into(), new: true });
    assert!(new.is_err());
    assert_eq!(std::fs::read_to_string(&theirs).unwrap(), "name: Someone else's\n");
    // A rename onto it: refused, both files as they were, nothing written.
    let mine = dir.join("Mine.glint");
    std::fs::write(&mine, "name: Mine\n").unwrap();
    let renamed = run_job(FileJob::Rename { from: mine.clone(), to: theirs.clone(), text: "name: Taken\n".into(), name: "Taken".into() });
    assert!(renamed.is_err());
    assert_eq!(std::fs::read_to_string(&theirs).unwrap(), "name: Someone else's\n");
    assert_eq!(std::fs::read_to_string(&mine).unwrap(), "name: Mine\n");
    // A rename to a free name moves the file and writes the new text; only the capitals: too.
    let free = dir.join("Sunset.glint");
    assert!(run_job(FileJob::Rename { from: mine.clone(), to: free.clone(), text: "name: Sunset\n".into(), name: "Sunset".into() }).is_ok());
    assert!(!mine.exists());
    assert_eq!(std::fs::read_to_string(&free).unwrap(), "name: Sunset\n");
    let caps = dir.join("SUNSET.glint");
    assert!(run_job(FileJob::Rename { from: free.clone(), to: caps.clone(), text: "name: SUNSET\n".into(), name: "SUNSET".into() }).is_ok());
    assert_eq!(std::fs::read_to_string(&caps).unwrap(), "name: SUNSET\n");
    // Capitals in any letters: "élan" to "Élan" is the same file, not a taken name.
    let elan = dir.join("élan.glint");
    if std::fs::write(&elan, "name: élan\n").is_ok() {
        let big = dir.join("Élan.glint");
        assert!(run_job(FileJob::Rename { from: elan.clone(), to: big.clone(), text: "name: Élan\n".into(), name: "Élan".into() }).is_ok());
        assert_eq!(std::fs::read_to_string(&big).unwrap(), "name: Élan\n");
    }
    // A listing knows the names of files it left out, and new names keep clear of them.
    std::fs::write(dir.join("Huge.glint"), vec![b' '; MAX_FILE_BYTES as usize + 1]).unwrap();
    let listing = read_folder(&dir);
    assert!(listing.stems.contains("huge") && !listing.own.iter().any(|e| e.id == "file:Huge"));
    let mut lib = Library::new();
    lib.stems = listing.stems;
    lib.take_own(listing.own);
    assert_eq!(lib.free_name("Huge"), "Huge 2");
    assert_eq!(lib.free_name("Taken"), "Taken 2");
    // Renaming one's own skin: to its own name in other capitals yes, onto a file left out or
    // another skin's no.
    let at = lib.entries().iter().position(|e| e.name == "SUNSET").unwrap();
    assert!(lib.free_for(at, "Sunset") && lib.free_for(at, "Dawn"));
    assert!(!lib.free_for(at, "Huge") && !lib.free_for(at, "taken"));
    assert_eq!(lib.rename(&lib.entries()[at].id.clone(), "Huge"), None, "refused before anything is queued");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The hint for a window's title names the windows as they're called.
#[test]
fn the_title_text_hint_names_the_windows() {
    let hint = all_settings().find(|(k, _)| *k == "title-text").map(|(_, about)| about);
    assert_eq!(hint, Some("window titles (Settings, Folder rules)"));
}

#[test]
fn every_colour_is_listed_as_the_skin_makes_it() {
    let at = |key: &str| COLOURS.iter().position(|(k, _)| *k == key).unwrap();
    // The same colours as the look the skin makes.
    let chrome = BUILT_IN.iter().find(|(id, _)| *id == "chrome").unwrap().1;
    let all = colours_of(chrome);
    let theme = built_in_theme("chrome");
    assert_eq!(all.len(), COLOURS.len());
    assert_eq!(all[at("title-bar")], (theme.titlebar_paint, None));
    assert_eq!(all[at("marble-close")].0, theme.marble_close);
    assert_eq!(all[at("accent")].0, theme.accent_paint);
    // A colour that names another follows it, and says so; one left out follows its base
    // skin's line or the colour it came after.
    assert_eq!(all[at("tab-line")], (theme.accent_paint, Some("accent".to_string())));
    let mine = colours_of("dark: true\naccent: #102030\nselection: Accent 20%\n");
    assert_eq!(mine[at("selection")].1.as_deref(), Some("accent 20%"));
    assert_eq!(mine[at("selection")].0, Paint::Flat(Color::hex(0x102030).with_alpha(0.2)));
    assert_eq!(mine[at("title-bar")].1.as_deref(), Some("background"));
    assert_eq!(mine[at("tab-active")].1.as_deref(), Some("toolbar"));
    assert_eq!(mine[at("accent")].1, None);
    // Gradients and plain colours don't follow anything.
    assert_eq!(mine[at("panel")].1, None);
}

/// The lines of a skin's notes.
fn noted(p: &Parsed) -> Vec<usize> {
    p.notes.iter().map(|n| n.line).collect()
}

#[test]
fn wallpaper_fits_and_positions_that_arent_understood_are_noted_and_fall_back() {
    for (word, fit) in [("fill", WallpaperFit::Fill), ("whole", WallpaperFit::Whole), ("Stretch", WallpaperFit::Stretch), ("TILE", WallpaperFit::Tile), ("actual", WallpaperFit::Actual)] {
        let p = parse(&format!("wallpaper-fit: {word}\n"), "x");
        assert_eq!((p.theme.wallpaper_fit, p.notes.len()), (fit, 0), "{word}");
    }
    for bad in ["wobble", "cover", "", "fill whole", "7"] {
        let p = parse(&format!("name: x\nwallpaper-fit: {bad}\n"), "x");
        assert_eq!(noted(&p), [2], "{bad:?}: {:?}", p.notes);
        assert_eq!(p.theme.wallpaper_fit, WallpaperFit::Fill, "{bad:?}: the standard fit");
        assert!(p.notes[0].text.contains("fill, whole, stretch, tile or actual"), "{}", p.notes[0].text);
    }
    // Every word pair, either way round, and the percentages.
    let words = [("left", 0.0), ("middle", 0.5), ("right", 1.0)];
    let downs = [("top", 0.0), ("middle", 0.5), ("bottom", 1.0)];
    for (a, x) in words {
        for (d, y) in downs {
            for v in [format!("{a} {d}"), format!("{d} {a}")] {
                let p = parse(&format!("wallpaper-position: {v}\n"), "x");
                assert_eq!((p.theme.wallpaper_at, p.theme.wallpaper_at_y, p.notes.len()), (x, Some(y), 0), "{v}");
            }
        }
    }
    for (v, at) in [("30% 70%", (0.3, Some(0.7))), ("0% 100%", (0.0, Some(1.0))), ("100%, 0%", (1.0, Some(0.0))), ("bottom", (0.5, Some(1.0))), ("centre", (0.5, None))] {
        let p = parse(&format!("wallpaper-position: {v}\n"), "x");
        assert_eq!((p.theme.wallpaper_at, p.theme.wallpaper_at_y, p.notes.len()), (at.0, at.1, 0), "{v}");
    }
    for bad in ["sideways", "left wobble", "left right", "top bottom", "left top middle", "150% 20%", "-10% 20%", "30%", "30% left", "x% 20%", "left left"] {
        let p = parse(&format!("wallpaper-position: {bad}\n"), "x");
        assert_eq!(noted(&p), [1], "{bad}: {:?}", p.notes);
        assert_eq!((p.theme.wallpaper_at, p.theme.wallpaper_at_y), (0.5, None), "{bad}: the standard place");
    }
}

#[test]
fn wallpaper_numbers_past_their_ends_or_not_numbers_are_noted() {
    // (value, what it is then, noted)
    let opacity = |v: &str| {
        let p = parse(&format!("wallpaper-opacity: {v}\n"), "x");
        (p.theme.wallpaper_opacity, p.notes.len())
    };
    assert_eq!(opacity("0"), (0.0, 0));
    assert_eq!(opacity("100"), (1.0, 0));
    assert_eq!(opacity("150"), (1.0, 1));
    assert_eq!(opacity("-5"), (0.0, 1));
    assert_eq!(opacity("lots"), (0.5, 1), "the standard 50");
    assert_eq!(opacity(""), (0.5, 1));
    let zoom = |v: &str| {
        let p = parse(&format!("wallpaper-zoom: {v}\n"), "x");
        (p.theme.wallpaper_zoom, p.notes.len())
    };
    assert_eq!(zoom("-500"), (1.0 / 6.0, 0));
    assert_eq!(zoom("-9900"), (0.01, 0));
    assert_eq!(zoom("-9901"), (0.01, 1));
    assert_eq!(zoom("big"), (1.0, 1));
    assert_eq!(zoom("NaN"), (1.0, 1));
    let size = |v: &str| {
        let p = parse(&format!("wallpaper-size: {v}\n"), "x");
        (p.theme.wallpaper_size, p.notes.len())
    };
    assert_eq!(parse("", "x").theme.wallpaper_size, None, "not set: the fit decides");
    assert_eq!(size("50%"), (Some(0.5), 0));
    assert_eq!(size("400"), (Some(4.0), 0));
    assert_eq!(size("1%"), (Some(0.01), 0));
    assert_eq!(size("0"), (Some(0.01), 1));
    assert_eq!(size("500%"), (Some(4.0), 1));
    assert_eq!(size("-20%"), (Some(0.01), 1));
    assert_eq!(size("half"), (None, 1));
    let blur = |v: &str| {
        let p = parse(&format!("wallpaper-blur: {v}\n"), "x");
        (p.theme.wallpaper_blur, p.notes.len())
    };
    assert_eq!(blur("0"), (0, 0));
    assert_eq!(blur("50"), (50, 0));
    assert_eq!(blur("7.6"), (8, 0));
    assert_eq!(blur("51"), (50, 1));
    assert_eq!(blur("-3"), (0, 1));
    assert_eq!(blur("soft"), (0, 1));
    let fade = |v: &str| {
        let p = parse(&format!("wallpaper-fade: {v}\n"), "x");
        (p.theme.wallpaper_fade, p.notes.len())
    };
    assert_eq!(fade("0"), (0.0, 0));
    assert_eq!(fade("50"), (0.5, 0));
    assert_eq!(fade("10%"), (0.1, 0));
    assert_eq!(fade("60"), (0.5, 1));
    assert_eq!(fade("-1"), (0.0, 1));
    assert_eq!(fade("edges"), (0.0, 1));
    let offset = |v: &str| {
        let p = parse(&format!("wallpaper-offset: {v}\n"), "x");
        (p.theme.wallpaper_offset, p.notes.len())
    };
    assert_eq!(parse("", "x").theme.wallpaper_offset, (0.0, 0.0));
    assert_eq!(offset("20 -10"), ((20.0, -10.0), 0));
    assert_eq!(offset("20px, -10px"), ((20.0, -10.0), 0));
    assert_eq!(offset("0 0"), ((0.0, 0.0), 0));
    assert_eq!(offset("2000 -2000"), ((2000.0, -2000.0), 0));
    assert_eq!(offset("3000 -2500"), ((2000.0, -2000.0), 1));
    for bad in ["20", "1 2 3", "a b", "", "inf 0", "20 down"] {
        assert_eq!(offset(bad), ((0.0, 0.0), 1), "{bad:?}");
    }
    // Each note is on its own line, and the skin still reads the rest.
    let p = parse("wallpaper-blur: 99\naccent: #ff0000\nwallpaper-fade: x\n", "x");
    assert_eq!(noted(&p), [1, 3]);
    assert_eq!(p.theme.accent, Color::hex(0xff0000));
    // Every number setting is a setting.
    assert!(NUMBERS.iter().all(|(k, ..)| known_key(k)));
}

#[test]
fn a_wallpaper_that_isnt_there_is_noted() {
    let dir = std::env::temp_dir().join(format!("glint-wallpaper-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let here = dir.join("here.png");
    std::fs::write(&here, "not really a picture").unwrap();
    let gone = dir.join("gone.png");
    // A full path: there, or not.
    let p = parse(&format!("wallpaper: {}\n", here.display()), "x");
    assert!(p.notes.is_empty(), "{:?}", p.notes);
    let p = parse(&format!("name: x\nwallpaper: \"{}\"\n", gone.display()), "x");
    assert_eq!(noted(&p), [2], "{:?}", p.notes);
    assert!(p.notes[0].text.contains("gone.png"), "{}", p.notes[0].text);
    assert_eq!(p.theme.wallpaper, gone.to_string_lossy(), "the skin still reads, with its path");
    // A file name: next to the skin, then the skins folder.
    let p = parse_in("wallpaper: here.png\n", "x", Some(&dir));
    assert!(p.notes.is_empty(), "{:?}", p.notes);
    let missing = format!("glint-no-such-picture-{}.png", std::process::id());
    let p = parse_in(&format!("wallpaper: {missing}\n"), "x", Some(&dir));
    assert_eq!(noted(&p), [1]);
    assert!(p.notes[0].text.contains("next to the skin"), "{}", p.notes[0].text);
    // A network path isn't looked for (a server that's away would hold the window up), and
    // no wallpaper is nothing to look for.
    assert!(parse("wallpaper: \\\\nowhere-glint\\share\\a.png\n", "x").notes.is_empty());
    assert!(parse("wallpaper:\n", "x").notes.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_setting_written_twice_is_noted_on_the_line_that_wins() {
    // The same key twice, notes and blank lines between: the later one wins, and says so.
    let p = parse("name: x\nwallpaper-blur: 4\n\n// a note\n  wallpaper-blur: 8 // the one\n", "x");
    assert_eq!(noted(&p), [5], "{:?}", p.notes);
    assert_eq!(p.notes[0].text, "wallpaper-blur is already set on line 2 (this one wins).");
    assert_eq!(p.theme, parse("name: x\nwallpaper-blur: 8\n", "x").theme, "the last one still wins");
    // Under another of its names, or in other capitals and spellings: the same setting.
    let p = parse("window: #101010\nbackground: #202020\n", "x");
    assert_eq!(noted(&p), [2]);
    assert!(p.notes[0].text.contains("background is already set on line 1"), "{}", p.notes[0].text);
    assert_eq!(p.theme.window, Color::hex(0x202020));
    let p = parse("Title Bar: #101010\ntitle_bar: #202020\nTITLEBAR = #303030\n", "x");
    assert_eq!(noted(&p), [2, 3], "{:?}", p.notes);
    assert!(p.notes[0].text.contains("line 1") && p.notes[1].text.contains("line 2"), "{:?}", p.notes);
    assert_eq!(p.theme.titlebar, Color::hex(0x303030));
    // Settings Glint doesn't know aren't counted twice (they're noted as such), and different
    // settings aren't the same one.
    let p = parse("sparkle: 1\nsparkle: 2\naccent: #ff0000\ntext: #ff0000\n", "x");
    assert_eq!(noted(&p), [1, 2], "{:?}", p.notes);
    assert!(p.notes.iter().all(|n| n.text.contains("doesn't exist")));
}

#[test]
fn a_name_glint_doesnt_know_says_which_is_near() {
    let p = parse("acent: #fff\nhello: 1\ntext: hello\ntext-bright: accnt\nwobble\n: #fff\n", "x");
    let said = |line: usize| p.notes.iter().find(|n| n.line == line).map(|n| n.text.as_str());
    assert_eq!(said(1), Some("\u{201c}acent\u{201d} doesn't exist. Did you mean accent?"));
    assert_eq!(said(2), Some("\u{201c}hello\u{201d} doesn't exist."));
    assert_eq!(said(3), Some("\u{201c}hello\u{201d} doesn't exist. Using the standard text instead."));
    assert_eq!(said(4), Some("\u{201c}accnt\u{201d} doesn't exist. Did you mean accent? Using the standard text-bright instead."));
    assert_eq!(said(5), Some("\u{201c}wobble\u{201d} doesn't exist."));
    assert_eq!(said(6), Some("This line has no name."));
}

// ------------------------------------------------------------ importing

/// A folder for an import test (made empty): the skins folder in it, and a folder to import from.
fn import_test(case: &str) -> (PathBuf, PathBuf, PathBuf) {
    let base = std::env::temp_dir().join(format!("glint-import-{case}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (skins, from) = (base.join("skins"), base.join("Downloads"));
    std::fs::create_dir_all(&skins).unwrap();
    std::fs::create_dir_all(&from).unwrap();
    (base, skins, from)
}

/// The library as Glint has it with `skins` as the skins folder.
fn library_of(skins: &Path) -> Library {
    let mut lib = Library::new();
    let listing = read_folder(skins);
    lib.stems = listing.stems;
    lib.take_own(listing.own);
    lib
}

/// IMPORT… of `file`, all the way: brought in, added, its files written.
fn import(lib: &mut Library, file: &Path, skins: &Path) -> (String, String, bool) {
    let said = lib.take_import(prepare_import(file, skins).unwrap());
    wait_for_writes(Duration::from_secs(10));
    said
}

/// An emoji for names - or, under Wine without a UTF-8 locale (where such names can't be made),
/// a plain sign.
fn flower(dir: &Path) -> &'static str {
    if crate::search::odd_names_work(dir) {
        "\u{1f338}"
    } else {
        "+"
    }
}

/// The zip tests take turns: one checks that no temporary folder of this process is left.
static ZIP_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn a_skin_with_a_gif_wallpaper_exports_and_imports_with_it() {
    let _turn = ZIP_TESTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_base, skins, from) = import_test("gif zip");
    // A big animated GIF next to the skin (11 MB, as a real one can be).
    let dir = from.join("Party");
    std::fs::create_dir_all(&dir).unwrap();
    let gif: Vec<u8> = (0..11 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
    std::fs::write(dir.join("dance.gif"), &gif).unwrap();
    let text = "name: Party
dark: true
wallpaper: dance.gif
";
    let zip = from.join("Party.zip");
    assert_eq!(pack_skin(&zip, text, "Party", Some(&dir), &skins).unwrap().as_deref(), Some(""));
    let mut z = zip::ZipArchive::new(std::fs::File::open(&zip).unwrap()).unwrap();
    let mut names: Vec<String> = (0..z.len()).map(|i| z.by_index(i).unwrap().name().unwrap().to_string()).collect();
    names.sort();
    assert_eq!(names, ["Party/Party.glint", "Party/dance.gif"]);
    let mut lib = library_of(&skins);
    let (id, said, problem) = import(&mut lib, &zip, &skins);
    assert!(!problem, "{said}");
    assert_eq!(files_in(&skins.join("Party")), ["Party.glint", "dance.gif"]);
    assert_eq!(value_in(&lib.find(&id).unwrap().text, "wallpaper").as_deref(), Some("dance.gif"));
    assert_eq!(std::fs::read(skins.join("Party").join("dance.gif")).unwrap(), gif, "the whole GIF, every frame");
}

#[test]
fn a_skin_with_a_wallpaper_anywhere_exports_as_a_zip_that_imports_ready() {
    let _turn = ZIP_TESTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (base, skins, from) = import_test("zip");
    // The picture is somewhere else entirely (a full path), not next to the skin.
    let pics = base.join("Pictures");
    std::fs::create_dir_all(&pics).unwrap();
    let beach = pics.join("beach.png");
    std::fs::write(&beach, b"not really a png").unwrap();
    let text = format!("name: Moss\ndark: true\nwallpaper: {}\n", beach.display());
    let zip = from.join("Moss.zip");
    assert_eq!(pack_skin(&zip, &text, "Moss", None, &skins).unwrap().as_deref(), Some(""));
    // Inside: a folder named after the skin, with the skin and the picture.
    let mut z = zip::ZipArchive::new(std::fs::File::open(&zip).unwrap()).unwrap();
    let mut names: Vec<String> = (0..z.len()).map(|i| z.by_index(i).unwrap().name().unwrap().to_string()).collect();
    names.sort();
    assert_eq!(names, ["Moss/Moss.glint", "Moss/beach.png"]);
    // Imported on another PC (the picture gone from where it was): a folder of its own in the
    // skins folder, the picture next to the skin, named by its file name.
    std::fs::remove_file(&beach).unwrap();
    let mut lib = library_of(&skins);
    let (id, said, problem) = import(&mut lib, &zip, &skins);
    assert!(!problem, "{said}");
    assert_eq!(files_in(&skins.join("Moss")), ["Moss.glint", "beach.png"]);
    let e = lib.find(&id).unwrap();
    assert_eq!(value_in(&e.text, "wallpaper").as_deref(), Some("beach.png"));
    assert_eq!(std::fs::read(skins.join("Moss").join("beach.png")).unwrap(), b"not really a png");
    // The temporary folder it was taken apart in is gone.
    let left = std::fs::read_dir(std::env::temp_dir()).unwrap().flatten().any(|i| i.file_name().to_string_lossy().starts_with(&format!("glint-skin-{}-", std::process::id())));
    assert!(!left);
    // A wallpaper that isn't there: the zip has just the skin, and says which picture.
    let zip2 = from.join("Gone.zip");
    assert_eq!(pack_skin(&zip2, "name: Gone\nwallpaper: nowhere.jpg\n", "Gone", None, &skins).unwrap().as_deref(), Some("nowhere.jpg"));
    // No wallpaper: None (Export makes a plain .glint for those).
    assert!(!has_wallpaper("name: Plain\n"));
    assert!(has_wallpaper(&text));
    // A zip with no skin in it says so.
    let empty = from.join("Empty.zip");
    let mut w = zip::ZipWriter::new(std::fs::File::create(&empty).unwrap());
    w.start_file("readme.txt", zip::write::SimpleFileOptions::default()).unwrap();
    std::io::Write::write_all(&mut w, b"hi").unwrap();
    w.finish().unwrap();
    assert!(prepare_import(&empty, &skins).is_err());
    let _ = std::fs::remove_dir_all(&base);
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().flatten().map(|i| i.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

#[test]
fn an_imported_skin_brings_its_picture() {
    let (base, skins, from) = import_test("picture");
    // A folder with other things in it (not the skin's own): the picture goes next to the skin.
    std::fs::write(from.join("letter.docx"), "not a skin's").unwrap();
    std::fs::write(from.join("sakura.jpg"), "a picture").unwrap();
    let file = from.join("Blue Cardigan.glint");
    std::fs::write(&file, "name: Blue Cardigan\ndark: true\nwallpaper: \"sakura.jpg\"\n").unwrap();
    let mut lib = library_of(&skins);
    let (id, said, problem) = import(&mut lib, &file, &skins);
    assert_eq!((id.as_str(), said.as_str(), problem), ("file:Blue Cardigan", "Imported Blue Cardigan.", false));
    assert_eq!(files_in(&skins), ["Blue Cardigan.glint", "sakura.jpg"]);
    assert_eq!(std::fs::read_to_string(skins.join("sakura.jpg")).unwrap(), "a picture");
    assert_eq!(lib.theme(&id, true).wallpaper, skins.join("sakura.jpg").to_string_lossy());
    assert!(lib.notes(&id).is_empty(), "{:?}", lib.notes(&id));
    // Again: a skin of its own with a number, the very same picture serving both.
    let (id2, said, problem) = import(&mut lib, &file, &skins);
    assert_eq!((id2.as_str(), said.as_str(), problem), ("file:Blue Cardigan 2", "Imported Blue Cardigan 2.", false));
    assert_eq!(files_in(&skins), ["Blue Cardigan 2.glint", "Blue Cardigan.glint", "sakura.jpg"]);
    // A different picture of that name: never written over, the new one numbered.
    std::fs::write(from.join("sakura.jpg"), "another picture").unwrap();
    let (id3, _, problem) = import(&mut lib, &file, &skins);
    assert!(!problem);
    assert_eq!(std::fs::read_to_string(skins.join("sakura.jpg")).unwrap(), "a picture");
    assert_eq!(std::fs::read_to_string(skins.join("sakura 2.jpg")).unwrap(), "another picture");
    let text = std::fs::read_to_string(skins.join("Blue Cardigan 3.glint")).unwrap();
    assert_eq!(value_in(&text, "wallpaper").as_deref(), Some("sakura 2.jpg"), "{text}");
    assert_eq!(lib.theme(&id3, true).wallpaper, skins.join("sakura 2.jpg").to_string_lossy());
    assert_eq!(lib.theme(&id, true).wallpaper, skins.join("sakura.jpg").to_string_lossy(), "the first one keeps its own");
    // A path from the skin's folder: the picture comes too, the line naming it there.
    std::fs::create_dir_all(from.join("pics")).unwrap();
    std::fs::write(from.join("pics").join("moss.png"), "moss").unwrap();
    let moss = from.join("Moss.glint");
    std::fs::write(&moss, "name: Moss\nwallpaper: pics\\moss.png\n").unwrap();
    let (id, said, _) = import(&mut lib, &moss, &skins);
    assert_eq!(said, "Imported Moss.");
    assert_eq!(value_in(&lib.find(&id).unwrap().text, "wallpaper").as_deref(), Some("moss.png"));
    assert_eq!(std::fs::read_to_string(skins.join("moss.png")).unwrap(), "moss");
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_skin_in_its_own_folder_comes_as_a_folder_with_its_other_half() {
    let (base, skins, from) = import_test("folder");
    let f = flower(&base);
    let own = from.join(format!("{f} Blue #1 Cardigan"));
    std::fs::create_dir_all(&own).unwrap();
    let night = format!("sakura #1 {f}.jpg");
    std::fs::write(own.join(&night), "night").unwrap();
    std::fs::write(own.join("day.png"), "day").unwrap();
    std::fs::write(own.join("readme.txt"), "made by someone").unwrap();
    let dark = own.join(format!("{f} Blue #1.glint"));
    std::fs::write(&dark, format!("name: {f} Blue #1\ndark: true\nwallpaper: {night}\n")).unwrap();
    // Its light half, with a picture of its own, named by the name.
    std::fs::write(own.join(format!("{f} Blue #1 (Light).glint")), format!("name: {f} Blue #1 (Light)\ndark: false\nwallpaper: day.png\n")).unwrap();
    let mut lib = library_of(&skins);
    let (id, said, problem) = import(&mut lib, &dark, &skins);
    assert_eq!(said, format!("Imported {f} Blue #1 and {f} Blue #1 (Light)."));
    assert!(!problem);
    let folder = skins.join(format!("{f} Blue #1 Cardigan"));
    assert_eq!(files_in(&skins), [format!("{f} Blue #1 Cardigan")]);
    let mut expected = vec!["day.png".to_string(), night.clone(), format!("{f} Blue #1 (Light).glint"), format!("{f} Blue #1.glint")];
    expected.sort();
    assert_eq!(files_in(&folder), expected);
    let light = lib.twin(&id, false);
    // (Its id has its folder's name, as the listing gives it.)
    assert_eq!(light, format!("file:{f} Blue #1 Cardigan\\{f} Blue #1 (Light)"));
    assert_eq!(id, format!("file:{f} Blue #1 Cardigan\\{f} Blue #1"));
    assert_eq!(lib.twin(&light, true), id);
    assert_eq!(lib.theme(&id, true).wallpaper, folder.join(&night).to_string_lossy());
    assert_eq!(lib.theme(&light, false).wallpaper, folder.join("day.png").to_string_lossy());
    // Listed as Glint reads the folder, the two are there with their pictures.
    let listed = library_of(&skins);
    assert!(listed.find(&id).is_some_and(|e| e.id == id), "the same id as listed");
    assert_eq!(listed.twin(&id, false), light);
    assert_eq!(listed.theme(&light, false).wallpaper, folder.join("day.png").to_string_lossy());
    // Again: a folder of its own with a number, the two still a pair.
    let (id2, said, _) = import(&mut lib, &dark, &skins);
    assert_eq!(said, format!("Imported {f} Blue #1 2 and {f} Blue #1 2 (Light)."));
    let folder2 = skins.join(format!("{f} Blue #1 Cardigan 2"));
    assert_eq!(files_in(&folder2).len(), 4);
    assert_eq!(lib.twin(&id2, false), format!("file:{f} Blue #1 Cardigan 2\\{f} Blue #1 2 (Light)"));
    assert_eq!(lib.twin(&id, false), light, "the first pair stays a pair");
    // Picking the light half brings the dark one.
    let (id3, said, _) = import(&mut lib, &own.join(format!("{f} Blue #1 (Light).glint")), &skins);
    assert_eq!(said, format!("Imported {f} Blue #1 3 (Light) and {f} Blue #1 3."));
    assert_eq!(lib.twin(&id3, true), format!("file:{f} Blue #1 Cardigan 3\\{f} Blue #1 3"));
    // Listed again, every id is as it was given.
    let listed = library_of(&skins);
    for i in [&id, &id2, &id3] {
        assert!(listed.find(i).is_some_and(|e| e.id == *i), "{i}");
    }
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_twin_named_by_its_twin_line_comes_too_and_still_pairs_with_numbers() {
    let (base, skins, from) = import_test("twin-line");
    std::fs::write(from.join("letter.docx"), "x").unwrap();
    // The two share a picture: it's copied once.
    std::fs::write(from.join("shared.png"), "shared").unwrap();
    let night = from.join("night.glint");
    std::fs::write(&night, "name: Night\ndark: true\ntwin: file:morning\nwallpaper: shared.png\n").unwrap();
    std::fs::write(from.join("morning.glint"), "name: Morning\ndark: false\nwallpaper: shared.png\n").unwrap();
    std::fs::write(from.join("other.glint"), "name: Other\ndark: false\n").unwrap();
    let mut lib = library_of(&skins);
    let (id, said, problem) = import(&mut lib, &night, &skins);
    assert_eq!((said.as_str(), problem), ("Imported Night and Morning.", false));
    // Its file is called after its name now: the `twin` line says the name.
    assert_eq!(lib.twin(&id, false), "file:Morning");
    assert_eq!(lib.twin("file:Morning", true), id);
    assert_eq!(files_in(&skins), ["Morning.glint", "Night.glint", "shared.png"]);
    let (id2, said, _) = import(&mut lib, &night, &skins);
    assert_eq!(said, "Imported Night 2 and Morning 2.");
    assert_eq!(lib.twin(&id2, false), "file:Morning 2");
    assert_eq!(lib.twin("file:Morning 2", true), id2);
    assert_eq!(lib.twin(&id, false), "file:Morning");
    assert_eq!(files_in(&skins).iter().filter(|f| f.ends_with(".png")).count(), 1);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn what_an_imported_skin_needs_and_lacks_is_said() {
    let (base, skins, from) = import_test("missing");
    std::fs::write(from.join("letter.docx"), "x").unwrap();
    let mut lib = library_of(&skins);
    // Its picture isn't there: imported, and said so (not again as a skipped line).
    let gone = format!("glint-gone-{}.jpg", std::process::id());
    let file = from.join("Lonely.glint");
    std::fs::write(&file, format!("name: Lonely\nwallpaper: {gone}\n")).unwrap();
    let (id, said, problem) = import(&mut lib, &file, &skins);
    assert_eq!(said, format!("Imported Lonely, but its picture {gone} wasn't found."));
    assert!(problem);
    assert_eq!(value_in(&lib.find(&id).unwrap().text, "wallpaper").as_deref(), Some(gone.as_str()), "the line stays, for the picture put there later");
    // Its other half isn't there either.
    let file = from.join("Dusk.glint");
    std::fs::write(&file, format!("name: Dusk\ndark: true\ntwin: Dusk morning\nwallpaper: {gone}\nsparkle: 1\n")).unwrap();
    let (_, said, problem) = import(&mut lib, &file, &skins);
    assert_eq!(said, format!("Imported Dusk, but its picture {gone} wasn't found, and its light version \u{201c}Dusk morning\u{201d} wasn't found. 1 line has a mistake: see Show as text."));
    assert!(problem);
    // An other half that is one of the skins already (a built-in one) is fine.
    let file = from.join("Steel.glint");
    std::fs::write(&file, "name: Steel\ndark: true\ntwin: chrome\n").unwrap();
    let (id, said, problem) = import(&mut lib, &file, &skins);
    assert_eq!((said.as_str(), problem), ("Imported Steel.", false));
    assert_eq!(lib.twin(&id, false), "chrome");
    // A full path: left as it is when it's there (nothing copied), said when it isn't.
    let pic = base.join("far away.png");
    std::fs::write(&pic, "far").unwrap();
    let file = from.join("Far.glint");
    std::fs::write(&file, format!("name: Far\nwallpaper: {}\n", pic.display())).unwrap();
    let before = files_in(&skins);
    let (id, said, problem) = import(&mut lib, &file, &skins);
    assert_eq!((said.as_str(), problem), ("Imported Far.", false));
    assert_eq!(lib.theme(&id, true).wallpaper, pic.to_string_lossy());
    assert_eq!(files_in(&skins).len(), before.len() + 1, "only the skin");
    let file = from.join("Farther.glint");
    std::fs::write(&file, format!("name: Farther\nwallpaper: {}\n", base.join("nowhere.png").display())).unwrap();
    let (_, said, _) = import(&mut lib, &file, &skins);
    assert_eq!(said, "Imported Farther, but its picture nowhere.png wasn't found.");
    // A picture put in the skins folder before is found there: nothing to say.
    std::fs::write(skins.join("already.png"), "here").unwrap();
    let file = from.join("Ready.glint");
    std::fs::write(&file, "name: Ready\nwallpaper: already.png\n").unwrap();
    assert_eq!(import(&mut lib, &file, &skins).1, "Imported Ready.");
    // A skin that can't be read isn't imported.
    assert!(prepare_import(&from.join("no such.glint"), &skins).is_err());
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_skin_imported_from_the_skins_folder_is_copied_next_to_itself() {
    let (base, skins, _) = import_test("inside");
    std::fs::write(skins.join("sakura.jpg"), "a picture").unwrap();
    let file = skins.join("Blue Cardigan.glint");
    std::fs::write(&file, "name: Blue Cardigan\ndark: true\nwallpaper: sakura.jpg\n").unwrap();
    let mut lib = library_of(&skins);
    let (id, said, problem) = import(&mut lib, &file, &skins);
    assert_eq!((id.as_str(), said.as_str(), problem), ("file:Blue Cardigan 2", "Imported Blue Cardigan 2.", false));
    assert_eq!(files_in(&skins), ["Blue Cardigan 2.glint", "Blue Cardigan.glint", "sakura.jpg"]);
    assert_eq!(lib.theme(&id, true).wallpaper, skins.join("sakura.jpg").to_string_lossy());
    // In a folder of its own there (with its other half): the copies go next to them.
    let pack = skins.join("Pack");
    std::fs::create_dir_all(&pack).unwrap();
    std::fs::write(pack.join("leaf.png"), "leaf").unwrap();
    std::fs::write(pack.join("Leaf.glint"), "name: Leaf\ndark: true\nwallpaper: leaf.png\n").unwrap();
    std::fs::write(pack.join("Leaf (Light).glint"), "name: Leaf (Light)\ndark: false\nwallpaper: leaf.png\n").unwrap();
    let mut lib = library_of(&skins);
    let (id, said, _) = import(&mut lib, &pack.join("Leaf.glint"), &skins);
    assert_eq!(said, "Imported Leaf 2 and Leaf 2 (Light).");
    assert_eq!(files_in(&skins), ["Blue Cardigan 2.glint", "Blue Cardigan.glint", "Pack", "sakura.jpg"]);
    assert_eq!(files_in(&pack), ["Leaf (Light).glint", "Leaf 2 (Light).glint", "Leaf 2.glint", "Leaf.glint", "leaf.png"]);
    assert_eq!(id, "file:Pack\\Leaf 2");
    assert_eq!(lib.twin(&id, false), "file:Pack\\Leaf 2 (Light)");
    assert!(library_of(&skins).find(&id).is_some_and(|e| e.id == id), "listed under the same id");
    assert_eq!(lib.theme(&id, true).wallpaper, pack.join("leaf.png").to_string_lossy());
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn long_names_are_imported_and_numbered_within_bounds() {
    let (base, skins, from) = import_test("long");
    std::fs::write(from.join("letter.docx"), "x").unwrap();
    let long = flower(&base).repeat(3) + &"a".repeat(140);
    let picture = format!("{long}.jpg");
    std::fs::write(from.join(&picture), "one").unwrap();
    let file = from.join(format!("{long}.glint"));
    std::fs::write(&file, format!("wallpaper: {picture}\n")).unwrap();
    let mut lib = library_of(&skins);
    let (id, said, problem) = import(&mut lib, &file, &skins);
    assert!(!problem, "{said}");
    assert_eq!(std::fs::read_to_string(skins.join(&picture)).unwrap(), "one");
    assert_eq!(lib.theme(&id, true).wallpaper, skins.join(&picture).to_string_lossy());
    // Again with another picture of that name: numbered, cut to make room.
    std::fs::write(from.join(&picture), "two").unwrap();
    let (id2, said, problem) = import(&mut lib, &file, &skins);
    assert!(!problem, "{said}");
    assert_ne!(id2, id);
    let numbered: Vec<String> = files_in(&skins).into_iter().filter(|f| f.ends_with(" 2.jpg")).collect();
    assert_eq!(numbered.len(), 1, "{:?}", files_in(&skins));
    assert!(numbered[0].chars().count() <= MAX_STEM + 4, "{}", numbered[0]);
    assert_eq!(std::fs::read_to_string(skins.join(&numbered[0])).unwrap(), "two");
    assert_eq!(lib.theme(&id2, true).wallpaper, skins.join(&numbered[0]).to_string_lossy());
    let _ = std::fs::remove_dir_all(&base);
}

// ------------------------------------------------------------ ids that stay

/// A skin in a folder keeps its id when another skin of that file name comes or goes (two
/// packs with a dark.glint each, one deleted or renamed): the one in use stays in use. The ids
/// Glint 1 saved still find their skin.
#[test]
fn a_skins_id_stays_when_other_skins_come_and_go() {
    let (base, skins, _) = import_test("ids");
    let f = flower(&base);
    for pack in ["Win7", "XP"] {
        std::fs::create_dir_all(skins.join(pack)).unwrap();
        std::fs::write(skins.join(pack).join("dark.glint"), format!("name: {pack} dark\ndark: true\naccent: #123456\n")).unwrap();
    }
    let lib = library_of(&skins);
    let ids: Vec<String> = lib.entries().iter().filter(|e| !e.built_in()).map(|e| e.id.clone()).collect();
    assert_eq!(ids, ["file:Win7\\dark", "file:XP\\dark"]);
    // Glint 1 gave the first of them the plain id: it still finds that one.
    assert_eq!(lib.find("file:dark").map(|e| e.id.as_str()), Some("file:Win7\\dark"));
    assert_eq!(lib.find("FILE:DARK").map(|e| e.id.as_str()), Some("file:Win7\\dark"));
    assert_eq!(lib.find("file:xp\\DARK").map(|e| e.id.as_str()), Some("file:XP\\dark"));
    // The one in use (XP's) after Win7's is deleted, then after a dark.glint turns up in the
    // skins folder itself and in another pack: still XP's, by the same id.
    std::fs::remove_dir_all(skins.join("Win7")).unwrap();
    let lib = library_of(&skins);
    assert_eq!(lib.find("file:XP\\dark").map(|e| e.id.as_str()), Some("file:XP\\dark"));
    assert_eq!(lib.twin("file:XP\\dark", true), "file:XP\\dark");
    std::fs::write(skins.join("dark.glint"), "name: Plain dark\ndark: true\n").unwrap();
    std::fs::create_dir_all(skins.join("Aero")).unwrap();
    std::fs::write(skins.join("Aero").join("dark.glint"), "name: Aero dark\ndark: true\n").unwrap();
    let lib = library_of(&skins);
    assert_eq!(lib.find("file:XP\\dark").map(|e| e.name.as_str()), Some("XP dark"));
    assert_eq!(lib.find("file:dark").map(|e| e.name.as_str()), Some("Plain dark"), "the skins folder's own first");
    assert_eq!(lib.find("file:Aero\\dark").map(|e| e.name.as_str()), Some("Aero dark"));
    // A skin alone in a folder of its own (as Glint 1 gave "file:Pink"), with odd names too.
    let odd = format!("{f} Pack");
    std::fs::create_dir_all(skins.join(&odd)).unwrap();
    std::fs::write(skins.join(&odd).join(format!("{f}.glint")), "name: Odd\n").unwrap();
    let lib = library_of(&skins);
    let odd_id = format!("file:{odd}\\{f}");
    assert_eq!(lib.find(&format!("file:{f}")).map(|e| e.id.clone()), Some(odd_id.clone()));
    // The light-or-dark switch at start gives the id as listed (what settings then saves).
    assert_eq!(lib.twin(&format!("file:{f}"), true), odd_id);
    assert_eq!(lib.twin(&format!("file:{f}"), false), odd_id, "no other half: itself");
    // An id of nothing finds nothing; a built-in id isn't mistaken for a file's.
    assert!(lib.find("file:nothing").is_none() && lib.find("file:").is_none() && lib.find("file").is_none() && lib.find("").is_none());
    assert!(lib.find(DEFAULT).is_some_and(|e| e.built_in()));
    let _ = std::fs::remove_dir_all(&base);
}

/// A dark skin renamed "X (Light)" becomes X's light version: its text says so, and light and
/// dark switch between the two.
#[test]
fn a_dark_skin_renamed_to_a_light_name_becomes_light() {
    let (base, skins, _) = import_test("rename-light");
    std::fs::write(skins.join("Moss.glint"), "name: Moss\ndark: true\n").unwrap();
    std::fs::write(skins.join("Moss copy.glint"), "name: Moss copy\ndark: true\n").unwrap();
    let mut lib = library_of(&skins);
    let light = lib.rename("file:Moss copy", "Moss (Light)").unwrap();
    let e = lib.find(&light).unwrap();
    assert!(!e.dark);
    assert_eq!(value_in(&e.text, "dark").as_deref().map(str::trim), Some("false"));
    assert_eq!(lib.twin("file:Moss", false), light);
    assert_eq!(lib.twin(&light, true), "file:Moss");
    wait_for_writes(Duration::from_secs(10));
    lib.take_written();
    assert!(std::fs::read_to_string(skins.join("Moss (Light).glint")).unwrap().contains("dark: false"));
    // Any other name leaves it as it is.
    let night = lib.rename("file:Moss", "Night").unwrap();
    assert!(lib.find(&night).unwrap().dark);
    wait_for_writes(Duration::from_secs(10));
    let _ = std::fs::remove_dir_all(&base);
}

/// Renaming a skin in a folder keeps it in that folder and under that folder's id: listed
/// again, it's the same id. A skin moved off a taken file name (`move_off`) keeps its folder too.
#[test]
fn a_renamed_skin_in_a_folder_keeps_its_folder_in_its_id() {
    let (base, skins, _) = import_test("rename-pack");
    std::fs::create_dir_all(skins.join("XP")).unwrap();
    std::fs::write(skins.join("XP").join("dark.glint"), "name: dark\ndark: true\n").unwrap();
    std::fs::write(skins.join("dark.glint"), "name: Plain\ndark: true\n").unwrap();
    let mut lib = library_of(&skins);
    // Its own name in other capitals is fine, though another file is called dark too.
    assert!(lib.may_rename("file:XP\\dark", "DARK"));
    assert!(!lib.may_rename("file:XP\\dark", "plain"), "another skin's name");
    let new_id = lib.rename("file:XP\\dark", "Night").unwrap();
    assert_eq!(new_id, "file:XP\\Night");
    wait_for_writes(Duration::from_secs(10));
    lib.take_written();
    assert!(skins.join("XP").join("Night.glint").is_file());
    let listed = library_of(&skins);
    assert!(listed.find(&new_id).is_some_and(|e| e.id == new_id && e.name == "Night"));
    assert_eq!(listed.find("file:dark").map(|e| e.name.as_str()), Some("Plain"));
    let _ = std::fs::remove_dir_all(&base);
}

/// Changing only capitals of a name - in any letters, "élan" to "Élan" - isn't refused as a
/// name that's taken; another skin's name, in other capitals, is.
#[test]
fn a_change_of_capitals_in_any_letters_is_the_same_name() {
    // As listed (the file names known), without touching the disk.
    let mut lib = Library::new();
    let entry = |stem: &str| Entry::new(format!("file:{stem}"), format!("name: {stem}\n"), Some(PathBuf::from(format!("C:\\skins\\{stem}.glint"))), stem);
    lib.take_own(vec![entry("élan"), entry("Ωmega")]);
    lib.stems = ["élan", "ωmega"].into_iter().map(String::from).collect();
    let id = "file:élan".to_string();
    assert_eq!(lib.find("FILE:ÉLAN").map(|e| e.id.clone()), Some(id.clone()));
    assert!(lib.may_rename(&id, "Élan") && lib.may_rename(&id, "ÉLAN") && lib.may_rename(&id, "Elan"));
    assert!(!lib.may_rename(&id, "ωMEGA") && !lib.may_rename(&id, "  ΩMEGA "), "the other skin's, in other capitals");
    assert_eq!(lib.free_name("ÉLAN"), "ÉLAN 2", "a new skin keeps clear of it");
    assert_eq!(lib.free_name("ωmega"), "ωmega 2");
    let at = lib.entries().iter().position(|e| e.id == id).unwrap();
    assert!(lib.free_for(at, "Élan"), "rename's own check agrees");
    // Renamed for real, where Windows takes such names.
    let (base, skins, _) = import_test("caps");
    if !crate::search::odd_names_work(&base) {
        let _ = std::fs::remove_dir_all(&base);
        return;
    }
    std::fs::write(skins.join("élan.glint"), "name: élan\n").unwrap();
    let mut lib = library_of(&skins);
    let id = lib.entries().iter().find(|e| e.name == "élan").map(|e| e.id.clone()).unwrap();
    let new_id = lib.rename(&id, "Élan").expect("renamed");
    wait_for_writes(Duration::from_secs(10));
    lib.take_written();
    assert_eq!(lib.find(&new_id).map(|e| e.name.as_str()), Some("Élan"));
    // Done again (no change): nothing.
    assert_eq!(lib.rename(&new_id, "Élan"), None);
    let _ = std::fs::remove_dir_all(&base);
}

/// A wallpaper on the network isn't looked for while a skin is read (a server or a mapped
/// drive that's away would hold up the window); one on this computer that isn't there is
/// still noted.
#[test]
fn a_wallpaper_on_the_network_is_never_looked_for() {
    for p in [r"\\server\share\bg.jpg", "//server/share/bg.jpg", r"\\?\UNC\server\share\bg.jpg", r"\/server\bg.jpg"] {
        assert!(on_network(p), "{p}");
    }
    for p in [r"C:\Pictures\bg.jpg", "c:/bg.jpg", "bg.jpg", "", r"\bg.jpg", "\u{1f338}:\\x"] {
        assert!(!on_network(p), "{p}");
    }
    let missing = |text: &str| parse(text, "x").notes.iter().any(|n| n.text.starts_with(WALLPAPER_MISSING));
    assert!(!missing("wallpaper: \\\\server\\share\\bg.jpg\n"));
    assert!(!missing("wallpaper: \"\\\\server\\share\\\u{1f338}.jpg\"\n"));
    let gone = std::env::temp_dir().join(format!("glint-no-such-{}", std::process::id())).join("\u{1f338} bg.jpg");
    assert!(missing(&format!("wallpaper: {}\n", gone.display())), "a missing picture here is still noted");
    assert!(missing("wallpaper: Q:\\nope.jpg\n") || on_network("Q:\\"), "a drive that isn't there: noted");
}

#[test]
fn no_skin_has_selection_lines_unless_it_says_so() {
    // Every skin Glint has or ships: no line beside selected rows, menus or lists.
    for (id, text) in BUILT_IN.into_iter().chain(MORE).chain([("base-dark", BASE_DARK), ("base-light", BASE_LIGHT)]) {
        let t = parse(text, id).theme;
        assert!(!t.select_lines(), "{id}");
        assert_eq!(t.thin_select_edge(), 0.0, "{id}");
    }
    // A colour and a width alone don't bring it back.
    let t = parse("selection-edge: #112233\nselection-edge-width: 4\nsidebar-selection-edge: #00ff00\n", "x").theme;
    assert!(!t.select_lines());
    assert_eq!((t.select_edge_w, t.thin_select_edge()), (4.0, 0.0), "the width is kept for when it's turned on");
    // Turned on: as before.
    let t = parse("selection-edge: #112233\nselection-lines: true\n", "x").theme;
    assert!(t.select_lines());
    assert_eq!(t.thin_select_edge(), 2.0);
}

/// Renaming one half of a light/dark pair keeps the pair: by name ("Sea" and "Sea (Light)") and by a
/// `twin` line naming the old name. Read again from disk, it's still a pair.
#[test]
fn renaming_one_half_of_a_pair_keeps_the_pair() {
    let (base, skins, _) = import_test("rename-pair");
    std::fs::write(skins.join("Sea.glint"), "name: Sea\ndark: true\n").unwrap();
    std::fs::write(skins.join("Sea (Light).glint"), "name: Sea (Light)\ndark: false\n").unwrap();
    std::fs::write(skins.join("Fog.glint"), "name: Fog\ndark: true\ntwin: Day\n").unwrap();
    std::fs::write(skins.join("Day.glint"), "name: Day\ndark: false\ntwin: Fog\n").unwrap();
    let mut lib = library_of(&skins);
    assert_eq!(lib.twin("file:Sea", false), "file:Sea (Light)");
    let ocean = lib.rename("file:Sea", "Ocean").unwrap();
    assert_eq!(lib.twin(&ocean, false), "file:Sea (Light)");
    assert_eq!(lib.twin("file:Sea (Light)", true), ocean);
    let mist = lib.rename("file:Fog", "Mist").unwrap();
    assert_eq!(lib.twin(&mist, false), "file:Day");
    assert_eq!(lib.twin("file:Day", true), mist);
    wait_for_writes(Duration::from_secs(10));
    lib.take_written();
    let listed = library_of(&skins);
    assert_eq!(listed.twin(&ocean, false), "file:Sea (Light)");
    assert_eq!(listed.twin("file:Sea (Light)", true), ocean);
    assert_eq!(listed.twin("file:Day", true), mist);
    // A skin that was no pair stays without a `twin` line.
    std::fs::write(skins.join("Lone.glint"), "name: Lone\ndark: true\n").unwrap();
    let mut lib = library_of(&skins);
    let solo = lib.rename("file:Lone", "Solo").unwrap();
    assert_eq!(value_in(&lib.find(&solo).unwrap().text, "twin"), None);
    wait_for_writes(Duration::from_secs(10));
    let _ = std::fs::remove_dir_all(&base);
}

/// DUPLICATE of a skin kept in a folder of its own puts the copy in that folder, so the copy
/// keeps the skin's own picture, not another folder's picture of the same name.
#[test]
fn a_copy_of_a_skin_in_its_own_folder_keeps_its_picture() {
    let (base, skins, _) = import_test("copy-pack");
    for (pack, bytes) in [("Aaa", b"AAAA"), ("Bbb", b"BBBB")] {
        std::fs::create_dir_all(skins.join(pack)).unwrap();
        std::fs::write(skins.join(pack).join(format!("{pack}.glint")), format!("name: {pack}\nwallpaper: background.png\n")).unwrap();
        std::fs::write(skins.join(pack).join("background.png"), bytes).unwrap();
    }
    let mut lib = library_of(&skins);
    let from = lib.find("file:Bbb\\Bbb").cloned().expect("Bbb");
    let copy = lib.add_copy_of(&from.id, "Bbb copy", &copy_text(&from.text, "Bbb copy", &from.name));
    assert_eq!(copy, "file:Bbb\\Bbb copy");
    let wallpaper = lib.theme(&copy, true).wallpaper;
    assert_eq!(std::fs::read(&wallpaper).unwrap(), b"BBBB", "{wallpaper}");
    wait_for_writes(Duration::from_secs(10));
    lib.take_written();
    assert!(skins.join("Bbb").join("Bbb copy.glint").is_file());
    let _ = std::fs::remove_dir_all(&base);
}

/// A skin's zip is taken apart with only the skins and the pictures they name: other pictures
/// (padding, say) aren't written to the temporary folder. Names Windows takes as devices are left
/// out.
#[test]
fn a_skin_zip_unpacks_only_the_pictures_its_skins_use() {
    let _turn = ZIP_TESTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (base, _skins, from) = import_test("zip-only-used");
    let zip = from.join("Pack.zip");
    let mut w = zip::ZipWriter::new(std::fs::File::create(&zip).unwrap());
    let put = |w: &mut zip::ZipWriter<std::fs::File>, name: &str, data: &[u8]| {
        w.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        std::io::Write::write_all(w, data).unwrap();
    };
    put(&mut w, "Pack/Pack.glint", b"name: Pack\nwallpaper: Sea.PNG\n");
    put(&mut w, "Pack/sea.png", b"the picture");
    for i in 0..5 {
        put(&mut w, &format!("Pack/pad{i}.png"), &vec![0u8; 100_000]);
    }
    put(&mut w, "Pack/NUL.glint", b"name: Device\n");
    put(&mut w, "Pack/COM1.png", b"x");
    put(&mut w, "Pack/readme.txt", b"hi");
    w.finish().unwrap();
    let temp = base.join("temp");
    let skin = unpack_skin(&zip, &temp).unwrap();
    assert_eq!(skin.file_name().unwrap().to_string_lossy(), "Pack.glint");
    assert_eq!(files_in(&temp.join("Pack")), ["Pack.glint", "readme.txt", "sea.png"]);
    assert!(is_device_name("nul.glint") && is_device_name("COM1.png") && is_device_name("lpt9") && is_device_name("CON .txt") && is_device_name("aux.tar.gz"));
    assert!(!is_device_name("console.glint") && !is_device_name("COM10.png") && !is_device_name("Nullify.png") && !is_device_name("COM.png"));
    let _ = std::fs::remove_dir_all(&base);
}

/// The logo's word (and a skin's name) is cut at whole letters: a family emoji, a flag or a letter
/// with its accent typed after it is kept whole or left out, never split.
#[test]
fn the_logo_word_is_cut_at_whole_letters() {
    let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}";
    assert_eq!(logo_word(&format!("GLINTTEST{family}")), format!("GLINTTEST{family}"));
    assert_eq!(logo_word(&format!("ABCDEFGHIJKL{family}")), "ABCDEFGHIJKL");
    assert_eq!(logo_word("ABCDEFGHIJKe\u{301}X"), "ABCDEFGHIJKe\u{301}");
    let flag = "\u{1F1F3}\u{1F1F4}";
    assert_eq!(take_letters(&format!("{flag}{flag}{flag}"), 2), format!("{flag}{flag}"));
    assert_eq!(take_letters("\u{1F44D}\u{1F3FD}ok", 2), "\u{1F44D}\u{1F3FD}o");
    assert_eq!(take_letters("plain", 3), "pla");
}

/// A bare wallpaper name is looked up on disk once, not at every slider step in the skin editor;
/// a change in the skins folder (refresh) makes it look again.
#[test]
fn a_bare_wallpaper_name_is_looked_up_once_until_the_folder_changes() {
    let (base, skins, _) = import_test("wallpaper-cache");
    let first = wallpaper_path_in("later.png", Some(&skins), &skins);
    assert_eq!(first, skins.join("later.png").to_string_lossy());
    std::fs::create_dir_all(skins.join("Pack")).unwrap();
    std::fs::write(skins.join("Pack").join("later.png"), b"p").unwrap();
    assert_eq!(wallpaper_path_in("later.png", Some(&skins), &skins), first, "not looked for again");
    forget_wallpapers_found();
    assert_eq!(wallpaper_path_in("later.png", Some(&skins), &skins), skins.join("Pack").join("later.png").to_string_lossy());
    let _ = std::fs::remove_dir_all(&base);
}
