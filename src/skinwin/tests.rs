use super::*;

/// The Skins window's class asks Windows for double-clicks (a double-click in the text picks a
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
fn the_search_finds_colours_by_name() {
    let found: Vec<&str> = COLOURS.iter().map(|(_, t)| *t).filter(|t| found_by(t, "scroll")).collect();
    assert_eq!(found, ["Scroll bars", "Scroll bars, under the mouse", "Scroll bar track", "Scroll bar edges"]);
    assert!(found_by("Accent", " ACC "));
    assert!(COLOURS.iter().all(|(_, t)| found_by(t, "")));
}

#[test]
fn labels_and_numbers() {
    assert_eq!(number(8.0), "8");
    assert_eq!(number(10.5), "10.5");
    assert_eq!(slant_label(0.0), "0 (standard)");
    assert_eq!(slant_label(8.0), "8");
    assert_eq!(row_label(28.0), "28 (standard)");
    assert_eq!(size_label(9.0), "9 pt (standard)");
    assert_eq!(size_label(10.5), "10.5 pt");
    assert_eq!((width_label(0.0), width_label(2.0)), ("0 (none)".to_string(), "2".to_string()));
}

#[test]
fn every_skin_colour_is_offered_once() {
    for (key, _) in skin::COLOURS {
        assert_eq!(COLOURS.iter().filter(|(k, _)| k == key).count(), 1, "{key}");
    }
    assert_eq!(COLOURS.len(), skin::COLOURS.len());
    // Every colour and every part shows once, in a card of CARDS, in its order.
    let cards = cards(&[]);
    assert_eq!(cards.iter().map(|(t, _)| *t).collect::<Vec<_>>(), CARDS.to_vec());
    for i in 0..COLOURS.len() {
        assert_eq!(cards.iter().flat_map(|(_, r)| r).filter(|(c, ..)| *c == Ctl::Colour(i)).count(), 1, "{}", COLOURS[i].0);
    }
    // (filter-width does nothing any more: it has no row.)
    for p in crate::skin::parts::ALL.into_iter().filter(|p| *p != crate::skin::parts::P::FilterW) {
        assert_eq!(cards.iter().flat_map(|(_, r)| r).filter(|(c, ..)| *c == Ctl::Part(p)).count(), 1, "{p:?}");
    }
    let rows: Vec<Ctl> = cards.iter().flat_map(|(_, r)| r.iter().map(|(c, ..)| *c)).collect();
    assert!(rows.iter().enumerate().all(|(n, c)| !rows[..n].contains(c)), "no row twice");
    assert_eq!(rows.len(), 179, "100 settings and 79 colours");
    // Each shows what the skin says, read back from its own line.
    let text: String = COLOURS.iter().enumerate().map(|(i, (k, _))| format!("{k}: #{:02x}0203\n", i + 1)).collect();
    for (i, c) in shown_colours(&text).iter().enumerate() {
        assert_eq!(c.text, format!("#{:02x}0203", i + 1), "{}", COLOURS[i].0);
        assert!(c.follows.is_none() && c.hint.is_empty());
    }
    let at = |key: &str| COLOURS.iter().position(|(k, _)| *k == key).unwrap();
    let shown = shown_colours("dark: true\naccent: #102030\nselection: accent 20%\ntab: none\n");
    assert_eq!(shown[at("selection")].text, "#10203033");
    assert_eq!(shown[at("selection")].follows.as_deref(), Some("accent 20%"));
    assert_eq!(shown[at("selection")].hint, "follows Accent at 20%");
    assert_eq!(shown[at("title-bar")].hint, "follows Window background");
    assert_eq!(shown[at("tab")].text, "none");
}

#[test]
fn gradients_are_shown_and_typed_as_text() {
    let lib = skin::Library::new();
    let chrome_text = &lib.find("chrome").unwrap().text;
    let chrome = skin::built_in_theme("chrome");
    let shown = shown_colours(chrome_text);
    let at = |key: &str| COLOURS.iter().position(|(k, _)| *k == key).unwrap();
    assert_eq!(shown[at("title-bar")].text, "#fdfdfd, #c3cddb 45%, #8d9db8 55%, #dfe6f0");
    assert_eq!(shown[at("input")].text, "#e9eef6, #ffffff");
    assert_eq!(shown[at("title-bar")].paint, chrome.titlebar_paint);
    // A colour that follows another shows that one's colour, and says so.
    assert_eq!(shown[at("tab-line")].paint, chrome.accent_paint);
    assert_eq!(shown[at("tab-line")].hint, "follows Accent");
    // What the box shows, typed back, is the same gradient; a flat colour is a colour.
    let typed = typed_paint("title-bar", "#fdfdfd, #c3cddb 45%, #8d9db8 55%, #dfe6f0").unwrap();
    assert_eq!(typed, chrome.titlebar_paint);
    assert_eq!(typed_paint("toolbar", " #123456 "), Some(Color::hex(0x123456).into()));
    assert_eq!(typed_value("toolbar", " #ABCDEF; "), Some("#abcdef".to_string()));
    assert_eq!(typed_value("tab-line", "Accent 50%"), Some("accent 50%".to_string()));
    assert_eq!(typed_value("tab", "none"), Some("none".to_string()));
    // Half typed, or not colours: nothing yet.
    for bad in ["#fdfdfd, #c3", "#fdfdfd,", "red, blue", "#fdfdfd, #c3cddb 4x%", "", "#12", "acc", "tab-line", "#fff // x"] {
        assert_eq!(typed_value("tab-line", bad), None, "{bad:?}");
    }
    // Windows' colour picker on a gradient changes its first colour only.
    let picked = with_first(&chrome.titlebar_paint, Color::hex(0xff0000));
    assert_eq!(paint_text(&picked), "#ff0000, #c3cddb 45%, #8d9db8 55%, #dfe6f0");
    assert_eq!(with_first(&Color::hex(0x010203).into(), Color::hex(0xff0000)), Color::hex(0xff0000).into());
}

#[test]
fn the_style_choices_write_what_the_skin_reads() {
    for (style, word, _) in BUTTON_STYLES {
        assert_eq!(skin::parse(&format!("buttons: {word}"), "x").theme.buttons, style);
    }
    for (style, word, _) in CAPTION_STYLES {
        assert_eq!(skin::parse(&format!("caption-buttons: {word}"), "x").theme.caption_buttons, style);
    }
    for (style, word, _) in TAB_STYLES {
        assert_eq!(skin::parse(&format!("tabs: {word}"), "x").theme.tabs, style);
    }
    for (style, word, _) in SIDEBAR_STYLES {
        assert_eq!(skin::parse(&format!("sidebar-style: {word}"), "x").theme.sidebar_style, style);
    }
    assert_eq!(word_at(&TAB_STYLES, 1, "tabs"), [("tabs", "pills".to_string())]);
    assert!(word_at(&TAB_STYLES, 7, "tabs").is_empty());
    let chrome = skin::built_in_theme("chrome");
    assert_eq!(label_of(&BUTTON_STYLES, chrome.buttons), "Glossy");
    assert_eq!(label_of(&SIDEBAR_STYLES, skin::built_in_theme(skin::DEFAULT).sidebar_style), "Plain");
}

/// The search finds every row by its title and by its name in the skin's text, on any page.
#[test]
fn the_search_finds_every_row() {
    let hints: Vec<String> = shown_colours("dark: true\n").into_iter().map(|c| c.hint).collect();
    for (card, ctls) in cards(&hints) {
        for (c, t, n) in ctls {
            assert!(row_found(card, c, t, n, &t.to_lowercase()), "{t}");
            if !matches!(c, Ctl::Colour(_) | Ctl::Part(_)) {
                assert!(!skin_keys(c).is_empty(), "{t} has no name");
            }
        }
    }
    let found = |typed: &str| -> Vec<&str> { cards(&hints).into_iter().flat_map(|(card, ctls)| ctls.into_iter().filter(move |(c, t, n)| row_found(card, *c, t, n, typed)).map(|r| r.1)).collect() };
    let waves = found("wave");
    assert!(["Waves", "Wave", "Wave glow"].iter().all(|w| waves.contains(w)), "{waves:?}");
    assert!(found("wallpaper-panels").contains(&"See-through panels"));
    assert!(found("caption-buttons").contains(&"Window button style"));
    assert!(!found("see-through").contains(&"Panel corners"));
    assert!(found("other windows").contains(&"Window title"));
    assert!(found("stripes").contains(&"Lines between rows") && found("whole window").contains(&"Text size"));
    assert!(OLD_NAMES.iter().all(|(now, _)| cards(&hints).iter().any(|(_, rows)| rows.iter().any(|r| r.1 == *now))));
}

/// The waves' drop-down and colours: in the Wallpaper card (popped out, the colours are with the
/// other colours), writing the skin's lines, with the colours a skin without them has.
#[test]
fn the_waves_rows_write_what_the_skin_reads() {
    for (n, (mode, word, label)) in WAVES.into_iter().enumerate() {
        assert_eq!(word_at(&WAVES, n, "waves"), [("waves", word.to_string())]);
        let p = skin::parse(&skin::with_value("name: x\n", "waves", word), "x");
        assert_eq!((p.theme.waves.mode, p.notes.len(), label_of(&WAVES, mode)), (mode, 0, label.to_string()));
    }
    assert!(word_at(&WAVES, 3, "waves").is_empty());
    let at = |key: &str| COLOURS.iter().position(|(k, _)| *k == key).unwrap();
    let (line, glow) = (Ctl::Colour(at("wave")), Ctl::Colour(at("wave-glow")));
    let hints: Vec<String> = shown_colours("dark: true\n").into_iter().map(|c| c.hint).collect();
    let cards = cards(&hints);
    let card = &cards.iter().find(|(t, _)| *t == "Wallpaper").unwrap().1;
    let from = card.iter().position(|(c, ..)| *c == Ctl::Waves).unwrap();
    assert_eq!(card[from..from + 3].iter().map(|r| (r.0, r.1)).collect::<Vec<_>>(), [(Ctl::Waves, "Waves"), (line, "Wave"), (glow, "Wave glow")]);
    assert_eq!((card[from + 1].2, card[from + 2].2), ("The lines", FOLLOWS));
    assert!(pop_page_has(PopPage::Wallpaper, "Wallpaper", Ctl::Waves));
    assert!(pop_page_has(PopPage::Colours, "Wallpaper", line) && pop_page_has(PopPage::Colours, "Wallpaper", glow));
    // Left out: soft white lines, and a glow that follows them.
    let shown = shown_colours("dark: true\n");
    assert_eq!((shown[at("wave")].text.as_str(), shown[at("wave-glow")].hint.as_str()), ("#ffffff29", "follows Wave at 60%"));
    let t = skin::parse("dark: true\nwave: #ff0000 50%\n", "x").theme;
    assert!((t.waves.glow.a - 0.3).abs() < 0.01 && t.waves.glow.r == 1.0 && t.waves.glow.g == 0.0);
    // Typed in their boxes, as the Wave skins write them.
    assert_eq!(typed_value("wave", "#bed2f0 13%").as_deref(), Some("#bed2f0 13%"));
    assert_eq!(typed_value("wave-glow", "none").as_deref(), Some("none"));
}

/// The settings that were only in the skin's text once: each row is in its card, and writes
/// what the skin reads.
#[test]
fn every_skin_setting_has_its_row() {
    let cards = cards(&[]);
    let card = |c: Ctl| cards.iter().find(|(_, r)| r.iter().any(|(x, ..)| *x == c)).map(|(t, _)| *t);
    assert_eq!([Ctl::Edges, Ctl::Slide(Slide::Radius), Ctl::Partner].map(card), [Some("Overall look"); 3]);
    assert_eq!([Ctl::TitleFont, Ctl::TitleRuns, Ctl::Slide(Slide::Glass)].map(card), [Some("Title bar"); 3]);
    assert_eq!([Slide::Width, Slide::MoveAcross, Slide::MoveDown].map(|s| card(Ctl::Slide(s))), [Some("Wallpaper"); 3]);
    assert_eq!(card(Ctl::Menus), Some("Menus"));
    for (n, (across, word, label)) in RUNS.into_iter().enumerate() {
        assert_eq!(word_at(&RUNS, n, "title-bar-across"), [("title-bar-across", word.to_string())]);
        let p = skin::parse(&format!("title-bar-across: {word}"), "x");
        assert_eq!((p.theme.title_across, p.notes.len(), label_of(&RUNS, across)), (across, 0, label.to_string()));
    }
    for (dark, word, label) in MENUS {
        let p = skin::parse(&format!("dark: {}\nmenus: {word}", !dark), "x");
        assert_eq!((p.theme.menus_dark, p.notes.len(), label_of(&MENUS, dark)), (dark, 0, label.to_string()));
    }
    for on in [true, false] {
        let p = skin::parse(&format!("bevels: {on}"), "x");
        assert_eq!((p.theme.bevels, p.notes.len()), (on, 0));
    }
    // Everything a skin can set has its place here (path-slant goes with the slant; the rest
    // is the skin's name and words about it).
    // (skinwin.rs is the window's code only: its tests are here.)
    let source = include_str!("../skinwin.rs");
    for (key, _) in skin::OTHERS {
        assert!(source.contains(&format!("\"{key}\"")), "{key} has no control in the Skins window");
    }
}

#[test]
fn the_width_is_auto_until_set_and_the_offsets_keep_each_other() {
    let t = |text: &str| skin::parse(text, "x").theme;
    assert_eq!(slide_shown(Slide::Width, &t("")), "Auto");
    let set = slid("", Slide::Width, 100.0);
    assert_eq!((set.trim(), slide_shown(Slide::Width, &t(&set)).as_str()), ("wallpaper-size: 100", "100%"));
    assert_eq!(slide_shown(Slide::Width, &t(&slide_reset(&set, Slide::Width, &t(&set)))), "Auto");
    let both = slid(&slid("", Slide::MoveAcross, -20.0), Slide::MoveDown, 35.0);
    assert_eq!(both.trim(), "wallpaper-offset: -20 35");
    let across = slide_reset(&both, Slide::MoveAcross, &t(&both));
    assert_eq!(across.trim(), "wallpaper-offset: 0 35");
    assert_eq!(slide_reset(&across, Slide::MoveDown, &t(&across)).trim(), "");
    // Greyed out while they'd do nothing.
    let on = |text: &str| SLIDES.iter().map(|s| s.0).filter(|s| slide_on(*s, &t(text))).collect::<Vec<_>>();
    assert!(on("shape: straight").is_empty());
    assert_eq!(on("shape: rounded\nera: 7"), [Slide::Radius, Slide::Glass]);
    let picture = on("shape: straight\nwallpaper: C:\\a.png");
    assert_eq!(picture.len(), SLIDES.len() - 2, "{picture:?}");
    assert!(!on("wallpaper: C:\\a.png\nwallpaper-fit: stretch").contains(&Slide::Width));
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
fn the_choices_write_what_the_skin_reads() {
    for (shape, word, _) in SHAPES {
        assert_eq!(skin::parse(&format!("shape: {word}"), "x").theme.shape, shape);
    }
    for v in FONT_SIZES {
        let t = skin::parse(&format!("font-size: {}pt", number(v)), "x");
        assert!(t.notes.is_empty(), "{v}: {:?}", t.notes);
        assert!((t.theme.font_size / PT - v).abs() < 0.01);
    }
    for v in ROW_HEIGHTS {
        assert_eq!(skin::parse(&format!("row-height: {}", number(v)), "x").theme.row_h, v);
    }
}


/// The skin's text after slider `s` is moved to `v` (as the Skins window does it: read the skin,
/// write what the slider says into its text).
fn slid(text: &str, s: Slide, v: f32) -> String {
    let theme = skin::parse(text, "x").theme;
    slide_changes(s, v, &theme).iter().fold(text.to_string(), |t, (k, val)| skin::with_value(&t, k, val))
}

fn shown(text: &str, s: Slide) -> f32 {
    slide_value(s, &skin::parse(text, "x").theme)
}

#[test]
fn every_slider_value_is_written_and_read_back_the_same() {
    for (s, _, min, max, ..) in SLIDES {
        // (Every 4th of the 4,001 a picture can be moved.)
        let step = ((max - min) / 1000.0).ceil().max(1.0);
        let mut v = min;
        while v <= max {
            let text = slid("dark: true\n", s, v);
            let p = skin::parse(&text, "x");
            assert!(p.notes.is_empty(), "{s:?} {v}: {:?}\n{text}", p.notes);
            assert_eq!(shown(&text, s), v, "{s:?} at {v}:\n{text}");
            v += step;
        }
    }
}

#[test]
fn sliders_stop_at_their_ends_and_ignore_nonsense() {
    for (s, _, min, max, ..) in SLIDES {
        assert_eq!(shown(&slid("", s, min - 9999.0), s), min, "{s:?}");
        assert_eq!(shown(&slid("", s, max + 9999.0), s), max, "{s:?}");
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(slide_changes(s, bad, &skin::parse("", "x").theme).is_empty(), "{s:?} {bad}");
        }
        // Between whole steps: the nearest one.
        assert_eq!(shown(&slid("", s, min + 10.4), s), min + 10.0, "{s:?}");
    }
    // With nothing written, each shows the skin's standard: half strong, its usual size, in
    // the middle.
    assert_eq!((shown("", Slide::Opacity), shown("", Slide::Zoom), shown("", Slide::Blur)), (50.0, 0.0, 0.0));
    assert_eq!((shown("", Slide::Across), shown("", Slide::Down)), (50.0, 50.0));
}

#[test]
fn the_track_maps_the_mouse_to_values_and_pulls_to_the_middle() {
    let area = Rect::new(100.0, 0.0, 214.0, 30.0);
    for (s, _, min, max, ..) in SLIDES {
        let mid = (min + max) / 2.0;
        assert_eq!(slide_at(s, area, -1e6, mid), min, "{s:?}");
        assert_eq!(slide_at(s, area, 1e6, mid), max, "{s:?}");
        assert_eq!(slide_at(s, area, 107.0, mid), min, "{s:?}");
        assert_eq!(slide_at(s, area, 307.0, mid), max, "{s:?}");
    }
    // Very near the default: exactly it (a notch); a little further: just the value.
    assert_eq!(slide_at(Slide::Zoom, area, 208.5, 0.0), 0.0);
    assert_eq!(slide_at(Slide::Zoom, area, 212.0, 0.0), 25.0, "5 DIPs away doesn't snap");
    assert_eq!(slide_at(Slide::Opacity, area, 208.5, 50.0), 50.0);
    assert_eq!(slide_at(Slide::Opacity, area, 210.0, 50.0), 52.0, "1.5% away doesn't snap");
    assert_eq!(slide_at(Slide::Opacity, area, 209.0, 40.0), 51.0, "only the default snaps");
    // A slider squashed to nothing doesn't divide by zero.
    assert!(slide_at(Slide::Zoom, Rect::new(0.0, 0.0, 0.0, 0.0), 5.0, 0.0).is_finite());
}

#[test]
fn position_uses_words_when_it_can_and_keeps_the_other_half() {
    assert_eq!(slid("", Slide::Across, 0.0).trim(), "wallpaper-position: left");
    assert_eq!(slid("", Slide::Across, 50.0).trim(), "wallpaper-position: middle");
    // Down said: the second word.
    assert_eq!(slid("wallpaper-position: left\n", Slide::Down, 0.0).trim(), "wallpaper-position: left top");
    assert_eq!(slid("wallpaper-position: right\n", Slide::Down, 50.0).trim(), "wallpaper-position: right middle");
    assert_eq!(slid("wallpaper-position: middle\n", Slide::Down, 100.0).trim(), "wallpaper-position: middle bottom");
    // In between: percentages, the other half kept as it shows.
    assert_eq!(slid("wallpaper-position: left bottom\n", Slide::Across, 30.0).trim(), "wallpaper-position: 30% 100%");
    assert_eq!(slid("wallpaper-position: 30% 70%\n", Slide::Down, 20.0).trim(), "wallpaper-position: 30% 20%");
    // Down not said is the middle, whatever the fit.
    let t = slid("wallpaper-fit: whole\n", Slide::Across, 25.0);
    assert!(t.contains("wallpaper-position: 25% 50%"), "{t}");
    assert_eq!(shown("wallpaper-fit: whole\n", Slide::Down), 50.0);
    assert_eq!(shown("wallpaper-fit: tile\n", Slide::Down), 50.0);
    // Every place across and down reads back where it was put.
    for x in (0..=100).step_by(5) {
        for y in (0..=100).step_by(5) {
            let t = slid(&slid("", Slide::Across, x as f32), Slide::Down, y as f32);
            assert_eq!((shown(&t, Slide::Across), shown(&t, Slide::Down)), (x as f32, y as f32), "{t}");
        }
    }
}

#[test]
fn text_typed_while_a_slider_moves_is_kept() {
    // Typed in the text: a note on the line, and other lines.
    let mut text = "name: Mine\r\nwallpaper-opacity: 10 // my note\r\naccent: #ff0000\r\n".to_string();
    for v in [20.0, 35.0, 90.0] {
        text = slid(&text, Slide::Opacity, v);
        assert!(text.contains(&format!("wallpaper-opacity: {} // my note", number(v))), "{text}");
        // Typing in between: a new line, and the opacity written by hand.
        text.push_str("tab: none\r\n");
        text = text.replace(&format!("wallpaper-opacity: {}", number(v)), "wallpaper-opacity: 55");
        assert_eq!(shown(&text, Slide::Opacity), 55.0, "the slider follows the text");
    }
    assert_eq!(text.matches("wallpaper-opacity").count(), 1, "{text}");
    assert_eq!(text.matches("tab: none").count(), 3);
    assert!(text.contains("accent: #ff0000"));
    // Something the text has wrong: the slider shows the standard, and moving it puts it right.
    let bad = "wallpaper-zoom: lots\r\n";
    assert_eq!(shown(bad, Slide::Zoom), 0.0);
    let fixed = slid(bad, Slide::Zoom, 50.0);
    assert!(skin::parse(&fixed, "x").notes.is_empty(), "{fixed}");
    assert_eq!(shown(&fixed, Slide::Zoom), 50.0);
    // The same setting written twice: the last line counts, and is the one moved.
    let twice = slid("wallpaper-blur: 3\r\nwallpaper-blur: 4\r\n", Slide::Blur, 9.0);
    assert_eq!(shown(&twice, Slide::Blur), 9.0, "{twice}");
    // Closed and opened again: the sliders read the saved text.
    let saved = slid(&slid("", Slide::Fade, 12.0), Slide::Zoom, -250.0);
    assert_eq!((shown(&saved, Slide::Fade), shown(&saved, Slide::Zoom)), (12.0, -250.0));
}

#[test]
fn esc_puts_back_the_text_from_before_the_drag() {
    let mut d = Sliding::new(Slide::Zoom);
    assert_eq!(d.put_back("mine"), None, "nothing changed yet");
    d.changing("mine", "before");
    d.changing("mine", "during");
    assert_eq!(d.put_back("MINE"), Some(("mine", "before")));
    // Another skin in use now (picked from the main window): nothing goes into it.
    assert_eq!(d.put_back("other"), None);
}

#[test]
fn the_wallpaper_is_named_as_glint_finds_it() {
    use std::path::Path;
    let skins = Path::new(r"C:\Users\x\AppData\Roaming\Glint\skins");
    let pack = Path::new(r"C:\Users\x\AppData\Roaming\Glint\skins\beach");
    assert_eq!(written_picture(Path::new(r"C:\Users\x\AppData\Roaming\Glint\skins\beach\sea.jpg"), Some(pack), skins), "sea.jpg");
    // In the skins folder, for a skin in a folder of its own: its full path (a bg.png next to
    // the skin would be found first by its name).
    assert_eq!(written_picture(Path::new(r"C:\Users\x\AppData\Roaming\Glint\skins\sun.png"), Some(pack), skins), r"C:\Users\x\AppData\Roaming\Glint\skins\sun.png");
    // A skin in the skins folder itself: a picture there is next to it.
    assert_eq!(written_picture(Path::new(r"c:\users\X\appdata\roaming\glint\SKINS\sun.png"), Some(skins), skins), "sun.png");
    assert_eq!(written_picture(Path::new(r"c:\users\X\appdata\roaming\glint\SKINS\sun.png"), None, skins), "sun.png");
    assert_eq!(written_picture(Path::new(r"D:\Pictures\cat.jpg"), Some(pack), skins), r"D:\Pictures\cat.jpg");
    assert_eq!(written_picture(Path::new(r"\\server\share\a b.jpg"), None, skins), r"\\server\share\a b.jpg");
    // Typed: quotes and spaces round it go; a line break or a note can't go in a line.
    assert_eq!(typed_picture("  \"beach.jpg\" ").as_deref(), Some("beach.jpg"));
    assert_eq!(typed_picture("").as_deref(), Some(""));
    assert_eq!(typed_picture("a.jpg\r\naccent: #fff"), None);
    assert_eq!(typed_picture("a.jpg // x"), None);
    // What the box shows is the skin's own line.
    assert_eq!(picture_of("wallpaper: 'sea.jpg'\r\n"), "sea.jpg");
    assert_eq!(picture_of("accent: #fff\r\n"), "");
    // A path with spaces and a drive's colon is one value.
    let t = skin::with_value("", "wallpaper", r"D:\My Pictures\a b.jpg");
    assert_eq!(picture_of(&t), r"D:\My Pictures\a b.jpg");
    // Names that start with a quote or a space, or a network path, come back as written.
    for name in ["'90s.png", " sea.png", "sea.png ", "\"x\".png", "//server/share/a.png", r"\\server\share\a.png", "a;"] {
        let t = skin::with_value("name: a\r\n", "wallpaper", name);
        assert_eq!(picture_of(&t), name, "{t}");
    }
    assert_eq!(typed_picture("'90s.png").as_deref(), Some("'90s.png"));
    assert_eq!(typed_picture("//server/share/a.png").as_deref(), Some("//server/share/a.png"));
    // NONE takes the line out; the rest stays.
    let t = skin::without_value("name: a\r\nwallpaper: sea.jpg // the sea\r\nwallpaper-opacity: 30\r\n", "wallpaper");
    assert_eq!(t, "name: a\r\nwallpaper-opacity: 30\r\n");
    assert_eq!(picture_of(&t), "");
}

#[test]
fn the_fit_choices_write_what_the_skin_reads() {
    for (fit, word, _) in FITS {
        let p = skin::parse(&format!("wallpaper-fit: {word}"), "x");
        assert_eq!(p.theme.wallpaper_fit, fit);
        assert!(p.notes.is_empty());
    }
    assert_eq!(word_at(&FITS, 3, "wallpaper-fit"), [("wallpaper-fit", "tile".to_string())]);
    assert!(word_at(&FITS, 9, "wallpaper-fit").is_empty());
    assert_eq!(label_of(&FITS, WallpaperFit::default()), "Fill");
}

#[test]
fn slider_numbers_and_labels_are_short() {
    assert_eq!(slide_label(Slide::Zoom, 50.0), "+50");
    assert_eq!(slide_label(Slide::Zoom, -50.0), "-50");
    assert_eq!(slide_label(Slide::Zoom, 0.0), "0");
    assert_eq!(slide_label(Slide::Across, 30.0), "30%");
    assert_eq!(slide_label(Slide::Opacity, 40.0), "40");
    for (s, _, min, max, ..) in SLIDES {
        assert!(slide_label(s, min).chars().count() <= 5 && slide_label(s, max).chars().count() <= 5, "{s:?}");
    }
}

#[test]
fn numbers_typed_in_the_box_are_understood_or_waited_for() {
    assert_eq!(typed_number(Slide::Zoom, "-50"), Some(-50.0));
    assert_eq!(typed_number(Slide::Zoom, "+20"), Some(20.0));
    assert_eq!(typed_number(Slide::Zoom, " 120 "), Some(120.0));
    assert_eq!(typed_number(Slide::Across, "30%"), Some(30.0));
    assert_eq!(typed_number(Slide::Across, "30 %"), Some(30.0));
    assert_eq!(typed_number(Slide::Opacity, "7.6"), Some(8.0));
    assert_eq!(typed_number(Slide::Opacity, "7,4"), Some(7.0), "a decimal comma");
    // Past the ends: the end. A minus where there can't be one: the smallest.
    assert_eq!(typed_number(Slide::Zoom, "-99999"), Some(-500.0));
    assert_eq!(typed_number(Slide::Zoom, "1e9"), Some(500.0));
    assert_eq!(typed_number(Slide::Opacity, "-5"), Some(0.0));
    assert_eq!(typed_number(Slide::Blur, "51"), Some(50.0));
    // Not a number yet: nothing changes.
    for half in ["", " ", "-", "+", "%", "abc", "1-", "--5", "NaN", "inf", "-inf", "5 5"] {
        assert_eq!(typed_number(Slide::Zoom, half), None, "{half:?}");
    }
    // What the box shows reads back as the same number.
    for (s, _, min, max, ..) in SLIDES {
        let mut v = min;
        while v <= max {
            assert_eq!(typed_number(s, &slide_label(s, v)), Some(v), "{s:?} {v}");
            v += 1.0;
        }
    }
}

#[test]
fn defaults_are_what_a_skin_without_the_line_shows() {
    for fit in ["fill", "whole", "stretch", "tile", "actual"] {
        let text = format!("wallpaper-fit: {fit}\n");
        let t = skin::parse(&text, "x").theme;
        for (s, ..) in SLIDES {
            assert_eq!(slide_default(s, &t), shown(&text, s), "{s:?} with {fit}");
        }
    }
    assert_eq!([Slide::Opacity, Slide::Zoom, Slide::Across, Slide::Down, Slide::Blur, Slide::Fade].map(|s| slide_default(s, &skin::parse("", "x").theme)), [50.0, 0.0, 50.0, 50.0, 0.0, 0.0]);
}

#[test]
fn a_reset_slider_shows_its_default_and_keeps_the_rest() {
    let reset = |text: &str, s: Slide| slide_reset(text, s, &skin::parse(text, "x").theme);
    let text = "name: Mine\r\nwallpaper-opacity: 70 // strong\r\nwallpaper-zoom: -200\r\nwallpaper-blur: 9\r\n";
    let t = reset(text, Slide::Opacity);
    assert_eq!(t, "name: Mine\r\nwallpaper-zoom: -200\r\nwallpaper-blur: 9\r\n");
    assert_eq!(shown(&t, Slide::Opacity), 50.0);
    assert_eq!(shown(&reset(text, Slide::Zoom), Slide::Zoom), 0.0);
    assert_eq!(shown(&reset(text, Slide::Zoom), Slide::Blur), 9.0);
    // Across and down share a line: resetting one keeps the other.
    let both = "wallpaper-position: 30% 70%\r\n";
    let t = reset(both, Slide::Across);
    assert_eq!((shown(&t, Slide::Across), shown(&t, Slide::Down)), (50.0, 70.0), "{t}");
    let t = reset(both, Slide::Down);
    assert_eq!((shown(&t, Slide::Across), shown(&t, Slide::Down)), (30.0, 50.0), "{t}");
    let t = reset("wallpaper-position: left bottom\r\n", Slide::Down);
    assert_eq!(t.trim(), "wallpaper-position: left");
    // Both at their defaults: the line goes.
    let t = reset(&reset(both, Slide::Across), Slide::Down);
    assert!(!t.contains("wallpaper-position"), "{t}");
    // Nothing to reset: nothing changes.
    assert_eq!(reset("name: a\r\n", Slide::Blur), "name: a\r\n");
}

#[test]
fn each_square_of_the_3x3_writes_its_words() {
    let words = ["left top", "middle top", "right top", "left middle", "middle middle", "right middle", "left bottom", "middle bottom", "right bottom"];
    for (i, w) in words.iter().enumerate() {
        let (x, y) = grid_place(i);
        assert_eq!(position_text(x / 100.0, Some(y / 100.0), WallpaperFit::Fill), *w);
        let text = format!("wallpaper-position: {w}\n");
        assert!(skin::parse(&text, "x").notes.is_empty(), "{w}");
        assert_eq!((shown(&text, Slide::Across), shown(&text, Slide::Down)), (x, y), "{w}");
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
    // Read small in the background: these aren't real pictures, so none, but the list stays.
    let (list, current, too_big) = read_nearby(&dir, &dir.join("old.jpg").to_string_lossy());
    assert_eq!(list.len(), 3);
    assert!(list.iter().all(|(_, pic)| pic.is_none()) && current.is_none() && !too_big);
    // A picture on another computer isn't read for the pad.
    assert!(read_nearby(&dir, r"\\nowhere\share\a.jpg").1.is_none());
    let _ = std::fs::remove_dir_all(&dir);
    // Which one is in use, whatever the capitals or slashes.
    assert!(same_path(std::path::Path::new(r"C:\Skins\Sea.JPG"), "c:/skins/sea.jpg"));
    assert!(!same_path(std::path::Path::new(r"C:\Skins\sea.jpg"), ""));
    assert!(!same_path(std::path::Path::new(r"C:\Skins\sea.jpg"), r"C:\Skins\sea.jpeg"));
}

#[test]
fn the_picture_on_the_pad_moves_with_the_mouse() {
    // Smaller than the pad (room to move): dragged right, it goes right.
    let d = (50.0, 50.0);
    assert_eq!(pan_place((0.0, 0.0), (30.0, 0.0), (60.0, 40.0), d), (50.0, 0.0));
    assert_eq!(pan_place((50.0, 50.0), (-15.0, 10.0), (60.0, 40.0), d), (25.0, 75.0));
    // Bigger than the pad (it fills it): dragged right, its left side comes into view.
    assert_eq!(pan_place((100.0, 0.0), (30.0, 0.0), (-60.0, -40.0), d), (50.0, 0.0));
    // Past the ends: the end.
    assert_eq!(pan_place((10.0, 90.0), (-1000.0, 1000.0), (60.0, 40.0), d), (0.0, 100.0));
    // No room (as wide as the pad), or nonsense: it stays.
    assert_eq!(pan_place((30.0, 70.0), (25.0, 25.0), (0.4, -0.2), d), (30.0, 70.0));
    assert_eq!(pan_place((30.0, 70.0), (f32::NAN, f32::INFINITY), (60.0, 40.0), d), (30.0, 70.0));
    // Very near the default: exactly it; a bit further: where it was dragged.
    assert_eq!(pan_place((0.0, 0.0), (29.6, 0.0), (60.0, 40.0), d), (50.0, 0.0));
    assert_eq!(pan_place((0.0, 0.0), (28.8, 0.0), (60.0, 40.0), d), (48.0, 0.0));
}

/// Popped out, every setting is on exactly one page.
#[test]
fn popped_out_every_setting_is_on_one_page() {
    let hints = vec![String::new(); COLOURS.len()];
    for (title, rows) in cards(&hints) {
        for (ctl, name, _) in rows {
            let on: Vec<_> = POP_PAGES.iter().filter(|(p, _)| pop_page_has(*p, title, ctl)).map(|(_, n)| *n).collect();
            assert_eq!(on.len(), 1, "{title} > {name} is on {on:?}");
        }
    }
    let m = Metrics::popped();
    assert_eq!((m.width, m.min_width, m.list_w, m.header_h), (POP_W, POP_MIN_W, NAV_W, 0.0));
}

/// Docked it's one column, 420 wide, with no list and 32-tall rows. The menu of the rest has
/// what the popped-out Skins page's buttons do. At first only the wallpaper and the main
/// colours are open. (An old "SkinsWindow" in settings.json is ignored.)
#[test]
fn docked_is_one_column_and_has_every_button() {
    let c = Metrics::docked();
    assert_eq!((c.width, c.list_w, c.row_h, c.header_h, c.row_pad), (420.0, 0.0, 32.0, 96.0, 10.0));
    assert!(c.min_width <= c.width);
    assert!(serde_json::to_value(crate::settings::Settings::default()).unwrap().get("SkinsWindow").is_none());
    let old: crate::settings::Settings = serde_json::from_str(r#"{"SkinsWindow":"wide"}"#).unwrap();
    assert!(!old.skins_popped);
    let buttons: Vec<Btn> = BUTTONS.iter().map(|(b, _)| *b).collect();
    assert_eq!(MORE.iter().map(|(b, _)| *b).collect::<Vec<_>>(), buttons[2..].to_vec());
    let folded = first_folded();
    assert!(!folded.contains(&"Wallpaper") && !folded.contains(&"Main colours"));
    assert!(!folded.contains(&"Overall look") && folded.contains(&"Tabs") && folded.contains(&"3D edges"));
    assert_eq!(folded.len(), CARDS.len() - 3);
}

#[test]
fn boxes_and_lines_grow_for_what_they_show() {
    // A value that fits keeps the standard box; a longer one takes what the name leaves.
    assert_eq!((grown(124.0, 60.0, 150.0), grown(124.0, 140.0, 150.0), grown(124.0, 300.0, 150.0)), (124.0, 140.0, 150.0));
    // A long name: the box gives it room while its own value fits.
    assert_eq!((grown(124.0, 60.0, 100.0), grown(124.0, 110.0, 100.0), grown(124.0, 300.0, 100.0)), (100.0, 110.0, 124.0));
    // Columns: the same, one wider when the others can spare it, or not at all.
    assert_eq!(share_widths(&[200.0, 250.0, 100.0], 804.0), Some(vec![268.0; 3]));
    assert_eq!(share_widths(&[255.0, 280.0, 100.0], 804.0), Some(vec![262.0, 280.0, 262.0]));
    assert_eq!(share_widths(&[262.0, 280.0, 100.0], 800.0), Some(vec![262.0, 280.0, 258.0]));
    assert_eq!(share_widths(&[300.0, 280.0, 260.0], 804.0), None);
}

/// What a page cuts short: names, notes and values (those of any length too with `all`).
fn cuts(w: &mut SkinWindow, all: bool) -> Vec<String> {
    let m = w.m();
    let mut out = Vec::new();
    for row in w.rows.clone() {
        let (name, note) = (TextStyle::new(Color::hex(0)), TextStyle::new(Color::hex(0)).size(ksize::NOTE_FONT));
        if w.popped {
            let (_, room) = w.pop_title_room(&row, row.rect, &m);
            let title = w.renderer.measure(row.title, &name);
            if title > room {
                out.push(format!("name {} ({title} in {room})", row.title));
            }
        } else {
            let controls = match row.ctl {
                Ctl::Place => 3.0 * GRID_CELL + 2.0 * GRID_GAP + 22.0 + w.pad_w(),
                Ctl::Thumbs => row.rect.w - 2.0 * m.row_pad - m.thumbs_title,
                c => controls_w(&m, c, row.value_w),
            };
            let room = row.rect.w - 2.0 * m.row_pad - controls - 8.0;
            let mut used = 0.0;
            for line in &row.name_lines {
                used = w.renderer.measure(line, &name);
                if used > room {
                    out.push(format!("name {line} ({used} in {room})"));
                }
            }
            let room = if row.inline { room - used.ceil() - 8.0 } else { room };
            for line in &row.note_lines {
                let wide = w.renderer.measure(line, &note);
                if wide > room {
                    out.push(format!("note {} > {line} ({wide} in {room})", row.title));
                }
            }
            assert!(row.name_lines.join(" ") == row.title && row.note.is_empty() == row.note_lines.is_empty(), "{row:?}");
            let tall = row.name_lines.len() as f32 * NAME_H + if row.inline { 0.0 } else { row.note_lines.len() as f32 * NOTE_H };
            assert!(tall <= row.rect.h, "{row:?}");
        }
        if let Ctl::Slide(s) = row.ctl {
            let (_, min, max, ..) = slide_spec(s);
            for v in [min, max] {
                let number = slide_label(s, v);
                if w.renderer.measure(&number, &TextStyle::new(Color::hex(0))) > m.value_w - 16.0 {
                    out.push(format!("number {} > {number}", row.title));
                }
            }
        }
        if matches!(row.ctl, Ctl::Colour(_)) && !w.popped && w.renderer.measure("Gradient", &TextStyle::new(Color::hex(0))) > row.value_w - 16.0 {
            out.push(format!("value {} > Gradient", row.title));
        }
        if all || !any_length(row.ctl) {
            let need = value_need(&mut w.renderer, row.ctl, &row.value);
            if need > row.value_w + 1.0 {
                out.push(format!("value {} > {} ({need} in {})", row.title, row.value, row.value_w));
            }
        }
    }
    out
}

/// No name, note or value is cut on any page, in a thin, a plain and a wide font, at every
/// width the window can have. (Not shown: the windows are only measured.)
#[test]
fn nothing_is_cut_on_any_page() {
    let mut said = Vec::new();
    for font in ["Segoe UI Light, Segoe UI Semilight, Segoe UI", "Segoe UI Variable Text, Segoe UI", "Segoe UI", "Verdana, Tahoma, Segoe UI"] {
        let mut app = AppState::for_tests(crate::settings::Settings::default());
        for popped in [true, false] {
            app.theme = skin::built_in_theme(skin::DEFAULT);
            app.theme.font = font.into();
            let mut w = create(HWND::default(), &app.theme, popped, None).expect("a window");
            w.folded.clear();
            // Every choice of every drop-down.
            for n in 0..8 {
                let mut text = String::new();
                for p in crate::skin::parts::ALL {
                    let choices: Vec<_> = crate::skin::parts::choices(p).into_iter().filter_map(|(_, v)| v).collect();
                    text += &format!("{}: {}\n", crate::skin::parts::SPECS[p as usize].key, choices[n % choices.len()]);
                }
                fn word<T>(choices: &[(T, &'static str, &'static str)], n: usize) -> &'static str {
                    choices[n % choices.len()].1
                }
                text += &format!("era: {}\nicons: {}\nlogo-style: {}\ncaption-buttons: {}\n", word(&ERAS, n), word(&ICON_SETS, n), word(&LOGOS, n), word(&CAPTION_STYLES, n));
                text += &format!("wallpaper-fit: {}\nwallpaper-area: {}\nwaves: {}\ntitle-bar-across: {}\n", word(&FITS, n), word(&AREAS, n), word(&WAVES, n), word(&RUNS, n));
                text += &format!("font-size: {}pt\nslant: {}\nrow-height: {}\n", FONT_SIZES[n], SLANTS[n], ROW_HEIGHTS[n % 7]);
                app.theme = skin::parse(&text, "x").theme;
                app.theme.font = font.into();
                w.apply_theme(&app.theme);
                let widths: Vec<f32> = if popped { (704..=1040).step_by(12).chain([998, 1300, 1900]).map(|w| w as f32).collect() } else { vec![344.0, 360.0, 404.0, 420.0, 600.0] };
                for width in widths {
                    w.size = (width, 900.0);
                    for page in [PopPage::Colours, PopPage::Shapes, PopPage::Wallpaper].into_iter().take(if popped { 3 } else { 1 }) {
                        w.pop_page = page;
                        w.layout(&app);
                        assert!(w.rows.len() > 10 && w.rows.iter().all(|r| r.rect.right() <= width), "{width} {page:?}");
                        // (As wide as it opens, it keeps its three columns in Glint's own font.)
                        if width == 998.0 && page != PopPage::Wallpaper && !font.starts_with("Verdana") {
                            let mut lefts: Vec<i32> = w.blocks.iter().map(|b| b.rect().x as i32).collect();
                            lefts.sort_unstable();
                            lefts.dedup();
                            assert_eq!(lefts.len(), 3, "{font} {n} {page:?}");
                        }
                        said.extend(cuts(&mut w, false).into_iter().map(|c| format!("{font} {n} {width} {popped} {page:?}: {c}")));
                    }
                }
            }
        }
    }
    assert!(said.is_empty(), "{} cut:\n{}", said.len(), said.join("\n"));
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

/// An import that finishes after its Skins window closed is still taken in (by the window open now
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

/// A popped-out Skins window saved mostly off screen comes back fully on the nearest screen.
#[test]
fn a_popped_out_window_comes_back_fully_on_screen() {
    let work = RECT { left: 0, top: 0, right: 1920, bottom: 1040 };
    let r = pull_onto(RECT { left: 1900, top: -500, right: 2700, bottom: 100 }, work);
    assert_eq!((r.left, r.top, r.right, r.bottom), (1120, 0, 1920, 600));
    let inside = RECT { left: 100, top: 100, right: 900, bottom: 700 };
    let r = pull_onto(inside, work);
    assert_eq!((r.left, r.top, r.right, r.bottom), (100, 100, 900, 700), "already on screen: where it was");
    let r = pull_onto(RECT { left: -3000, top: 0, right: 0, bottom: 2000 }, work);
    assert_eq!((r.left, r.top, r.right, r.bottom), (0, 0, 1920, 1040), "too big: made to fit");
}
