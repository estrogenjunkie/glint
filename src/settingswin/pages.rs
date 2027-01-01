//! What Settings shows: its seven pages, sorted by what the settings are for. Every row has a short
//! title, a note only where the title can't say enough, a control, and the setting it changes - by its
//! name in settings.json ("ShowHidden"), so a row works with whatever Rust type holds it.
//!
//! - [`after_change`] is what happens right away when a setting changes in the window (besides
//!   being saved, which always happens). Settings that are read when they're used (New tabs open,
//!   Ask before deleting, the terminal...) need nothing there.
//! - [`outside`] and [`set_outside`] are the switches whose value isn't in settings.json but in
//!   Windows (Glint as the default file explorer, Win+E): keys starting with "@".

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::app::AppState;
use crate::folder;
use crate::life;
use crate::settings::{DateFormat, Settings, SizeFormat, Terminal, COLUMN_NAMES};
use crate::update;
use crate::ui::Command;

/// The pages, in the order of the list on the left.
pub const PAGES: [&str; 7] = ["Startup", "Appearance", "File list", "Home and mouse", "Tools", "Keyboard shortcuts", "About"];
/// The Keyboard shortcuts page.
pub const KEYS: usize = 5;
/// Where About Glint (the sidebar's Settings, right-clicked) goes: the About page, at the row about updates.
pub const ABOUT: usize = 6;
pub const ABOUT_ROW: &str = "Updates";

/// The (i) next to "System info" in About.
pub const SETUP_INFO: &str = "Copies your Glint and Windows versions and the settings that change how Glint works. Paste it into a bug report: then whoever looks at the bug can set up Glint the same way and see it happen. No file, folder, user or PC names are included.";

/// Why "Alternative Win+E handling" is there, behind its (i).
pub const TEMP_WIN_E_FIX: &str = "Windows 11 sometimes takes Win+E back for File Explorer, like after a restart. This keeps a small part of Glint running in the background so Win+E keeps opening Glint, even when Glint is closed.";

/// How to close Glint fully, behind the (i) of "Keep running in the background".
pub const STAY_RUNNING: &str = "When on, closing the window only hides Glint, so it opens again instantly. To close it fully, right-click the tray icon, or Settings at the bottom of the sidebar, and pick Exit Glint.";

/// When "Install updates automatically" installs, and that Glint doesn't restart, behind its (i).
pub const UPDATE_AUTOMATICALLY: &str = "Installs a new version as soon as an automatic check finds one, without asking. Glint doesn't restart: the new version opens the next time Glint starts, and the status bar says so.";

/// What "Row size" changes, behind its (i).
pub const ROW_SIZE: &str = "Small and Medium change only the spacing. Large also makes the text and icons bigger.";

/// What "Use multiple cores" does, behind its (i).
pub const ALL_CORES: &str = "Makes zip and 7z files faster on a PC with several processor cores, by packing on several of them at once, always leaving one free. On a PC with one or two cores, or off, it uses one core and the PC stays calmer while it works.";
pub const PACK_SPEED: &str = "Changes how hard 7z files are packed. Smallest makes the smallest files but is the slowest. Balanced is almost as small and about twice as fast. Fastest is about four times as fast, but the files come out bigger.";
pub const ZSTANDARD: &str = "Packs zip and 7z files with Zstandard, a newer and faster method. Windows and plain 7-Zip may not open those files (Glint can). For 7z it takes the place of the choice above.";
/// What "Draw with" and "Git status" are, behind their (i).
pub const DRAW_WITH: &str = "What draws Glint's windows. Automatic uses the graphics card, and the processor while the card is busy, like in a game.";
pub const GIT_STATUS: &str = "Marks the files that changed in folders looked after by Git, a program that keeps track of changes.";
/// What "Video frame rate" changes, behind its (i).
pub const VIDEO_FPS: &str = "Increases the frame rate of video previews, at the cost of slightly more CPU and GPU use.";

/// The file size the "Size format" choices show as their example.
const SIZE_EXAMPLE: u64 = 3_247_000;
/// From Windows' first second (1601) to 1970's, to turn the time now into a file's kind of time.
const SECONDS_1601_TO_1970: u64 = 11_644_473_600;

/// Calls `f` with every row of every page: the page's number, the row's heading and the row.
fn each_row(facts: &Facts, mut f: impl FnMut(usize, &'static str, Row)) {
    for i in 0..PAGES.len() {
        let mut heading = "";
        for item in page(i, facts) {
            match item {
                Item::Heading(h) => heading = h,
                Item::Card(rows) => rows.into_iter().for_each(|row| f(i, heading, row)),
            }
        }
    }
}

/// Every setting the command box can find: its title and its page, in the pages' order - also each of
/// several to pick from ("Item count"). The shortcuts and rows without a title are left out.
pub fn findable(settings: &Settings) -> Vec<(String, usize)> {
    let values = match serde_json::to_value(settings) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    };
    let mut out: Vec<(String, usize)> = Vec::new();
    each_row(&plain_facts(&values), |page, _, row| {
        if matches!(row.ctl, Ctl::Text(_) | Ctl::Shortcut(..)) {
            return;
        }
        let picks = if let Ctl::Several(picks) = &row.ctl { picks.as_slice() } else { &[] };
        for title in std::iter::once(row.title.as_str()).chain(picks.iter().map(|p| p.label)) {
            if !title.is_empty() && !out.iter().any(|(t, _)| t == title) {
                out.push((title.to_string(), page));
            }
        }
    });
    out
}

/// The row the command box's "Setting: `title`" is about, as [`findable`] names it: its page and key,
/// and which of several to pick from.
pub fn row_named(values: &Map<String, Value>, title: &str) -> Option<(usize, &'static str, Option<usize>)> {
    let mut found = None;
    each_row(&plain_facts(values), |page, _, row| {
        if found.is_some() || matches!(row.ctl, Ctl::Text(_) | Ctl::Shortcut(..)) {
            return;
        }
        if !row.title.is_empty() && row.title == title.trim() {
            found = Some((page, row.key, None));
        } else if let Ctl::Several(picks) = &row.ctl {
            found = picks.iter().position(|p| p.label == title.trim()).map(|n| (page, row.key, Some(n)));
        }
    });
    found
}

/// The pages' facts without anything looked up (the command box, `title_of`).
pub fn plain_facts(values: &Map<String, Value>) -> Facts<'_> {
    Facts {
        values,
        terminals: None,
        config: String::new(),
        logs: String::new(),
        cache: String::new(),
        cache_size: None,
        cache_said: None,
        clear_asked: false,
        portable_said: None,
        bug_said: None,
        info_open: None,
        portable_locked: false,
        skins: &[],
        update_said: String::new(),
        update_busy: false,
    }
}

/// What Settings calls the setting `key` (its name in settings.json): its row's title, or its button's
/// among several to pick from. None for a setting no row shows.
pub fn title_of(key: &str) -> Option<String> {
    let Ok(Value::Object(values)) = serde_json::to_value(Settings::default()) else { return None };
    let mut title = None;
    each_row(&plain_facts(&values), |_, _, row| {
        if title.is_some() {
            return;
        }
        if row.key == key && !row.title.is_empty() {
            title = Some(row.title);
        } else if let Ctl::Several(picks) = &row.ctl {
            title = picks.iter().find(|p| p.key == key).map(|p| p.label.to_string());
        }
    });
    title
}

/// What happens right away when the setting `key` got a new value in `app.settings` (from the
/// Settings window; `before` is the settings as they were). A command that comes back is the
/// window's to run (light or dark repaints the whole window).
pub fn after_change(key: &str, before: &Settings, app: &mut AppState) -> Option<Command> {
    match key {
        // Light or dark picks the skin's light or dark version (AppState::set_dark keeps "Skin" in
        // step with what's on screen).
        "Theme" => Some(Command::SetTheme(app.settings.theme)),
        // A skin picked: "Light/dark mode" follows it (app/skins.rs); the windows follow the look.
        "Skin" => {
            let id = app.settings.skin.clone();
            app.pick_skin(&id);
            None
        }
        "ShowHidden" => {
            let on = app.settings.show_hidden;
            app.set_show_hidden(on);
            None
        }
        "ShowSystem" => {
            let on = app.settings.show_system;
            app.set_show_system(on);
            None
        }
        // The Win+E catcher starts or ends, and its Run value comes or goes (catcher.rs).
        "WinEAfterQuit" => {
            crate::life::catcher::sync(crate::life::catcher::wanted(app.settings.win_e_after_quit));
            None
        }
        // Every tab is sorted again (by the rules, or by its column).
        "CustomSort" => {
            let on = app.settings.custom_sort;
            app.set_custom_sort(on, None);
            None
        }
        "CustomViews" => {
            let on = app.settings.custom_views;
            app.set_custom_views(on);
            None
        }
        "ErrorLog" => {
            let on = app.settings.error_log;
            app.set_error_log(on);
            None
        }
        // The next Compress packs on every core, or on one.
        "PackZstandard" => {
            crate::archive::set_pack_zstandard(app.settings.pack_zstandard);
            None
        }
        "PackAllCores" => {
            crate::archive::set_pack_all_cores(app.settings.pack_all_cores);
            None
        }
        // Every window draws again, with what was picked (render/drawwith.rs).
        "DrawWith" => {
            crate::render::drawwith::set_choice(app.settings.draw_with);
            None
        }
        // The next 7z is packed this hard.
        "PackSpeed" => {
            crate::archive::set_pack_speed(app.settings.pack_speed);
            None
        }
        // How Glint runs (life.rs).
        "StayRunning" => {
            let on = app.settings.stay_running;
            life::apply_stay_running(&mut app.settings, on);
            let keys = app.keys(crate::keymap::Action::ExitGlint);
            app.say(if on { crate::keymap::say_with(&keys, "Closing now hides Glint ({keys} exits).", "Closing now hides Glint.") } else { "Closing now exits Glint.".to_string() });
            None
        }
        "TrayIcon" => {
            let on = app.settings.tray_icon;
            life::apply_tray_icon(&mut app.settings, on);
            None
        }
        "StartWithWindows" => {
            // The setting only says what the registry says: when Windows says no, it goes back.
            let on = app.settings.start_with_windows;
            app.settings.start_with_windows = !on;
            match life::apply_start_with_windows(&mut app.settings, on) {
                Ok(()) if on => app.say("Glint now starts with Windows."),
                Ok(()) => app.say("Glint no longer starts with Windows."),
                Err(e) => app.say(e),
            }
            None
        }
        // The file list's (list.rs reads the rest - dates, sizes, extensions, clicks, Backspace - when
        // it uses them).
        "Size" => {
            // Changed from the size before, so every tab keeps the same rows on screen.
            let size = app.settings.size;
            app.settings.size = before.size;
            app.set_list_size(size);
            None
        }
        "ShowSidebar" => Some(Command::ShowSidebar(app.settings.show_sidebar)),
        "FileButtons" => Some(Command::FileButtons),
        "ShowDetails" => Some(Command::ShowDetails(app.settings.show_details)),
        "DetailsWidth" => Some(Command::DetailsWidth),
        "ShowStatusBar" => Some(Command::ShowStatusBar(app.settings.show_status_bar)),
        // Every tab shows its files this way now (the VIEW button changes one tab).
        "View" => {
            let view = app.settings.view;
            app.set_view_everywhere(view);
            None
        }
        // Git is asked, or ended, at once (app/git.rs).
        "GitStatus" => {
            app.sync_git();
            None
        }
        "FoldersFirst" => {
            let on = app.settings.folders_first;
            app.set_folders_first(on);
            None
        }
        "Columns" => {
            // A tab sorted by a column that went away is sorted by name again.
            for name in COLUMN_NAMES {
                let on = app.settings.shows_column(name);
                app.set_column(name, on);
            }
            None
        }
        _ => None,
    }
}

/// What the registry said about the "@" switches, and when: looked up again after a second at the
/// most (they're drawn every frame; another Glint or a command line may have changed them meanwhile).
static OUTSIDE: Mutex<Option<(Instant, bool, bool)>> = Mutex::new(None);

/// The value of a switch kept by Windows rather than settings.json ("@Folders": folders and drives
/// open in Glint; "@WinE": Win+E opens Glint). None: not one of them.
pub fn outside(key: &str) -> Option<bool> {
    if key == "@UpdateReady" {
        // CHECK FOR UPDATES can be pressed: this is the main Glint, and no check or install is
        // under way (update.rs).
        return Some(update::about(life::is_main(), true).1);
    }
    if key != "@Folders" && key != "@WinE" {
        return None;
    }
    let mut known = OUTSIDE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (folders, win_e) = match *known {
        Some((at, f, w)) if at.elapsed() < Duration::from_secs(1) => (f, w),
        _ => {
            let (f, w) = (life::default_explorer_on(), life::win_e_on());
            *known = Some((Instant::now(), f, w));
            (f, w)
        }
    };
    Some(if key == "@Folders" { folders } else { win_e })
}

/// Changes such a switch (only ever when the person flips it). Returns why it couldn't be done.
pub fn set_outside(key: &str, on: bool) -> Result<(), String> {
    let result = match key {
        "@Folders" => life::apply_default_explorer(on),
        "@WinE" => life::apply_win_e(on),
        _ => Err(format!("{key} isn't in this version yet.")),
    };
    // Read back from the registry the next time it's drawn.
    *OUTSIDE.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    result
}

// ---------------------------------------------------------------- the rows

/// A value a drop-down can choose, as it's written in settings.json.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Val {
    S(&'static str),
    B(bool),
    /// A number (a width, how many in a row), saved as settings.json writes an f32.
    N(f32),
}

impl Val {
    pub fn json(self) -> Value {
        match self {
            Val::S(s) => Value::String(s.to_string()),
            Val::B(b) => Value::Bool(b),
            Val::N(n) => Value::from(n as f64),
        }
    }
}

/// Something a button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// Open the config folder in a Glint tab.
    OpenSettingsFolder,
    /// Open the logs folder in a Glint tab.
    OpenLogsFolder,
    ClearCache,
    Update,
    SkinEditor,
    SortEditor,
    /// GitHub's issues page, to report a bug.
    ReportBug,
    /// Copy the bug info (bugreport.rs) to the clipboard.
    CopyBugInfo,
    /// Glint's license on GitHub.
    Licenses,
}

/// The control on the right of a row.
#[derive(Clone, Debug, PartialEq)]
pub enum Ctl {
    /// An on/off switch for a true/false setting.
    Toggle(&'static str),
    /// The same, the other way round: on when the setting is false ("Show file extensions" is
    /// HideKnownExtensions).
    ToggleNot(&'static str),
    /// On when the list setting `.0` holds `.1` (a column in Columns).
    ToggleIn(&'static str, &'static str),
    /// A drop-down list: the setting and its choices with their names.
    Choice(&'static str, Vec<(Val, String)>),
    Button(String, Act),
    /// Several to pick from, any number of them on (what the status bar shows, the columns).
    Several(Vec<Pick>),
    /// A button and a switch side by side (EDIT and the sort rules).
    ButtonToggle(String, Act, &'static str),
    /// Text in a second column (the shortcuts that can't be changed).
    Text(&'static str),
    /// A shortcut that can be changed: its name in settings.json's "Shortcuts" (keymap.rs), the keys
    /// as they show on its button, and whether it differs from its default (then RESET shows too).
    Shortcut(&'static str, String, bool),
    /// The text box for the start folder, with BROWSE.
    Folder,
    /// Nothing: only words.
    None,
}

/// One of several to pick from: its words, the switch it flips, or the list setting it's an `item` of
/// (a column in Columns).
#[derive(Clone, Debug, PartialEq)]
pub struct Pick {
    pub label: &'static str,
    pub key: &'static str,
    pub item: Option<&'static str>,
    /// Usable only while this switch is on.
    pub needs: Option<&'static str>,
}

impl Pick {
    /// The same as a switch of its own.
    pub fn ctl(&self) -> Ctl {
        self.item.map_or(Ctl::Toggle(self.key), |item| Ctl::ToggleIn(self.key, item))
    }
}

/// One row of a card.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub title: String,
    pub note: Option<String>,
    pub ctl: Ctl,
    /// What the row is about: a setting's name in settings.json or an "@" name.
    pub key: &'static str,
    /// Pulled in a little: it belongs to the row above it (the tray icon under background mode).
    pub indent: bool,
    /// Usable only while this switch is on.
    pub needs: Option<&'static str>,
    /// Shown only while this setting has this value (the start folder, for "A specific folder").
    pub only_if: Option<(&'static str, Val)>,
    /// An (i) after the title: clicking it shows (or hides) why the setting is there, as its note.
    pub info: bool,
}

impl Row {
    pub fn new(key: &'static str, title: &str, note: Option<&str>, ctl: Ctl) -> Row {
        Row { title: title.to_string(), note: note.map(str::to_string), ctl, key, indent: false, needs: None, only_if: None, info: false }
    }
    /// With an (i) that shows `why` while it's open.
    fn info(mut self, f: &Facts, why: &str) -> Row {
        self.info = true;
        if f.info_open == Some(self.key) {
            self.note = Some(self.note.map_or(why.to_string(), |note| format!("{why}\n{note}")));
        }
        self
    }
    pub fn indent(mut self) -> Row {
        self.indent = true;
        self
    }
    fn needs(mut self, key: &'static str) -> Row {
        self.needs = Some(key);
        self
    }
    fn only_if(mut self, key: &'static str, v: Val) -> Row {
        self.only_if = Some((key, v));
        self
    }
}

/// A page is headings and groups of rows.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Heading(&'static str),
    Card(Vec<Row>),
}

/// What the pages need to know that changes while Glint runs.
pub struct Facts<'a> {
    /// The settings as they are written in settings.json.
    pub values: &'a Map<String, Value>,
    /// Which terminals are installed (in `Terminal::ALL`'s order), once looked up.
    pub terminals: Option<[bool; 6]>,
    pub config: String,
    pub logs: String,
    pub cache: String,
    /// How much the cache holds, once measured.
    pub cache_size: Option<u64>,
    /// What pressing CLEAR said last.
    pub cache_said: Option<String>,
    /// CLEAR was pressed once and waits for a second press (it says PRESS AGAIN).
    pub clear_asked: bool,
    /// What switching Portable said last.
    pub portable_said: Option<String>,
    /// What COPY next to System info said last.
    pub bug_said: Option<String>,
    /// The row whose (i) is open: its words show as its note.
    pub info_open: Option<&'static str>,
    /// Portable can't be switched (the folders were pointed elsewhere for testing).
    pub portable_locked: bool,
    /// Every skin, built-in ones first: id, name and its one line about itself (skin.rs).
    pub skins: &'a [(String, String, String)],
    /// What About says about updates (update::about), and whether a check is under way.
    pub update_said: String,
    pub update_busy: bool,
}

/// A skin's id as the `&'static str` a drop-down's choice holds. Skin ids aren't fixed words (a
/// person's own are file names), so each is kept once for the rest of the run - a handful of short
/// strings.
fn interned(id: &str) -> &'static str {
    static KEPT: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let mut kept = KEPT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(s) = kept.iter().find(|s| **s == id) {
        return s;
    }
    let s: &'static str = Box::leak(id.to_string().into_boxed_str());
    kept.push(s);
    s
}

fn toggle(key: &'static str, title: &str, note: Option<&str>) -> Row {
    Row::new(key, title, note, Ctl::Toggle(key))
}

fn choice(key: &'static str, title: &str, note: Option<&str>, choices: &[(Val, &str)]) -> Row {
    Row::new(key, title, note, Ctl::Choice(key, choices.iter().map(|(v, l)| (*v, l.to_string())).collect()))
}

/// A shortcut that can't be changed, and what it does.
fn keys(keys: &'static str, what: &str) -> Row {
    Row::new("@Keys", what, None, Ctl::Text(keys))
}

/// The rows of page `i` (see [`PAGES`]).
pub fn page(i: usize, f: &Facts) -> Vec<Item> {
    match i {
        0 => startup(f),
        1 => appearance(f),
        2 => file_list(f),
        3 => home_and_mouse(),
        4 => tools(f),
        KEYS => keys_page(f),
        _ => about(f),
    }
}

fn startup(f: &Facts) -> Vec<Item> {
    use Val::S;
    vec![
        Item::Heading("When Glint opens"),
        Item::Card(vec![
            choice("Startup", "On startup, open", None, &[(S("restore"), "Previous tabs"), (S("home"), "User folder"), (S("thispc"), "This PC"), (S("folder"), "A specific folder")]),
            Row::new("StartupFolder", "", None, Ctl::Folder).only_if("Startup", S("folder")),
            toggle("RememberSplit", "Restore split view on startup", None),
            toggle("StartWithWindows", "Start with Windows", None),
        ]),
        Item::Heading("In the background"),
        Item::Card(vec![
            toggle("StayRunning", "Keep running in the background", None).info(f, STAY_RUNNING),
            toggle("TrayIcon", "Show system tray icon", None).indent().needs("StayRunning"),
        ]),
        Item::Heading("Default file explorer"),
        Item::Card(vec![
            toggle("@Folders", "Open folders and drives in Glint", None),
            toggle("@WinE", "Win+E opens Glint", None),
            toggle("WinEAfterQuit", "Alternative Win+E handling", None).indent().needs("@WinE").info(f, TEMP_WIN_E_FIX),
        ]),
    ]
}

fn home_and_mouse() -> Vec<Item> {
    use Val::{B, S};
    vec![
        Item::Heading("Home and tabs"),
        Item::Card(vec![
            choice("NewTab", "New tabs open", None, &[(S("same"), "Current folder"), (S("home"), "Home"), (S("thispc"), "This PC")]),
            choice("HomeOpens", "Home button opens", None, &[(S("page"), "Home page"), (S("folder"), "User folder")]),
            choice("HomeColumns", "Maximum columns on Home", None, &[(Val::N(2.0), "Up to 2"), (Val::N(3.0), "Up to 3"), (Val::N(4.0), "Up to 4"), (Val::N(5.0), "Up to 5"), (Val::N(6.0), "Up to 6")]).only_if("HomeOpens", S("page")),
            choice("HomeTiles", "Home icon size", None, &[(S("small"), "Small"), (S("normal"), "Medium"), (S("large"), "Large")]).only_if("HomeOpens", S("page")),
        ]),
        Item::Heading("Mouse"),
        Item::Card(vec![
            choice("SingleClick", "Open with", None, &[(B(true), "Single-click"), (B(false), "Double-click")]),
            toggle("DoubleClickUp", "Double-click empty space to go up", None),
            toggle("CtrlWheelView", "Ctrl+scroll wheel changes view", None),
            toggle("DiskBarClick", "Click a drive's usage bar to open Disk space", None),
        ]),
    ]
}

fn tools(f: &Facts) -> Vec<Item> {
    use Val::S;
    let terminals: Vec<(Val, String)> = Terminal::ALL
        .iter()
        .enumerate()
        .map(|(i, (t, name))| {
            let missing = *t != Terminal::Auto && f.terminals.is_some_and(|found| !found[i]);
            let value = serde_json::to_value(t).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
            (S(terminal_key(&value)), if missing { format!("{name} (not found)") } else { name.to_string() })
        })
        .collect();
    vec![
        Item::Heading("Right-click menu"),
        Item::Card(vec![toggle("ShellItemsInMenu", "Show menu commands from other apps", None), Row::new("Terminal", "Open terminals in", None, Ctl::Choice("Terminal", terminals))]),
        Item::Heading("Deleting"),
        Item::Card(vec![choice("ConfirmDelete", "Ask before deleting", None, &[(S("permanent"), "Only when deleting permanently"), (S("always"), "Always"), (S("never"), "Never")])]),
        Item::Heading("Compress"),
        Item::Card(vec![
            choice("PackSpeed", "7z packing", None, &[(S("smallest"), "Smallest"), (S("balanced"), "Balanced"), (S("fastest"), "Fastest")]).info(f, PACK_SPEED),
            toggle("PackZstandard", "Use Zstandard", None).info(f, ZSTANDARD),
            toggle("PackAllCores", "Use multiple cores", None).info(f, ALL_CORES),
        ]),
        Item::Heading("Disk space and video"),
        Item::Card(vec![
            choice("DiskView", "Disk space view", None, &[(S("ring"), "Big ring"), (S("tree"), "Tree and map"), (S("drives"), "All drives"), (S("changes"), "Changes")]),
            choice("VideoFps", "Video frame rate", None, &[(Val::N(30.0), "30 fps"), (Val::N(60.0), "60 fps"), (Val::N(120.0), "120 fps"), (Val::N(240.0), "240 fps")]).info(f, VIDEO_FPS),
            choice("DrawWith", "Draw with", None, &[(S("auto"), "Automatic"), (S("gpu"), "Graphics card"), (S("cpu"), "Processor")]).info(f, DRAW_WITH),
        ]),
    ]
}

/// The terminal's value in settings.json as a `&'static str` (they're fixed words).
fn terminal_key(value: &str) -> &'static str {
    ["auto", "wt", "powershell", "pwsh", "cmd", "gitbash"].into_iter().find(|k| *k == value).unwrap_or("auto")
}

/// The skin choices: the built-in skins, then the person's own. A skin whose file is gone still
/// shows by its id, so the list never looks empty.
pub fn skin_choices(f: &Facts) -> Vec<(Val, String)> {
    let current = f.values.get("Skin").and_then(Value::as_str).unwrap_or("");
    let mut skins: Vec<(Val, String)> = f.skins.iter().map(|(id, name, _)| (Val::S(interned(id)), name.clone())).collect();
    if !current.is_empty() && !f.skins.iter().any(|(id, _, _)| id == current) {
        let name = current.strip_prefix(crate::skin::FILE_PREFIX).unwrap_or(current);
        skins.push((Val::S(interned(current)), format!("{name} (file missing)")));
    }
    skins
}

fn appearance(f: &Facts) -> Vec<Item> {
    use Val::S;
    let shows = |key, label| Pick { label, key, item: None, needs: None };
    vec![
        Item::Heading("Skin"),
        Item::Card(vec![
            Row::new("Skin", "Skin", None, Ctl::Choice("Skin", skin_choices(f))),
            choice("Theme", "Light/dark mode", None, &[(S("system"), "System"), (S("light"), "Light"), (S("dark"), "Dark")]),
            Row::new("@SkinEditor", "Skins", None, Ctl::Button("EDIT SKINS".into(), Act::SkinEditor)),
        ]),
        Item::Heading("Parts of the window"),
        Item::Card(vec![
            toggle("ShowSidebar", "Sidebar", None),
            toggle("FileButtons", "File buttons", None),
            toggle("ShowDetails", "Details panel", None),
            choice(
                "DetailsWidth",
                "Details panel width",
                None,
                &[(Val::N(0.0), "Default (280 px)"), (Val::N(240.0), "240 px"), (Val::N(300.0), "300 px"), (Val::N(340.0), "340 px"), (Val::N(400.0), "400 px"), (Val::N(480.0), "480 px")],
            )
            .indent()
            .needs("ShowDetails"),
            toggle("ShowStatusBar", "Status bar", None),
            Row::new(
                "@StatusShows",
                "Status bar shows",
                None,
                Ctl::Several(vec![
                    shows("StatusCount", "Item count"),
                    shows("StatusSelected", "Selected items\u{2019} size"),
                    shows("StatusFree", "Available disk space"),
                    shows("StatusTotal", "Total size"),
                    shows("StatusOpened", "Folder opening time"),
                    shows("StatusStarted", "Startup time"),
                    shows("StatusMemory", "Memory usage"),
                ]),
            )
            .indent()
            .needs("ShowStatusBar"),
        ]),
        Item::Heading("Settings window"),
        Item::Card(vec![
            choice("SettingsOpens", "Display settings as", None, &[(S("tab"), "Tab"), (S("floating"), "Floating")]),
            choice("OptionStyle", "Option style", None, &[(S("buttons"), "Buttons"), (S("dropdowns"), "Drop-downs")]),
        ]),
    ]
}

fn file_list(f: &Facts) -> Vec<Item> {
    use Val::S;
    let column = |item, label| Pick { label, key: "Columns", item: Some(item), needs: None };
    // Each choice with an example, in the person's own date and number style (as the column
    // titles' menu shows them).
    let now = (update::now_seconds() + SECONDS_1601_TO_1970) * 10_000_000;
    let earlier = now.saturating_sub(2 * 3600 * 10_000_000);
    let dates = [
        (S("default"), format!("System ({})", folder::format_date(now))),
        (S("relative"), format!("Relative ({})", folder::format_date_as(earlier, DateFormat::Relative))),
        (S("iso"), format!("Year first ({})", folder::format_date_as(now, DateFormat::Iso))),
    ];
    let sizes = [
        (S("auto"), format!("Automatic ({})", folder::format_size_as(SIZE_EXAMPLE, SizeFormat::Auto))),
        (S("kb"), format!("Always in KB ({})", folder::format_size_as(SIZE_EXAMPLE, SizeFormat::Kb))),
    ];
    vec![
        Item::Heading("Layout"),
        Item::Card(vec![
            choice(
                "View",
                "File view",
                None,
                &[(S("details"), "Details"), (S("list"), "List"), (S("medium"), "Medium icons"), (S("large"), "Large icons"), (S("extralarge"), "Extra large icons"), (S("tree"), "Tree")],
            ),
            choice("Size", "Row size", None, &[(S("small"), "Small"), (S("medium"), "Medium"), (S("large"), "Large")]).info(f, ROW_SIZE),
        ]),
        Item::Heading("Show"),
        Item::Card(vec![
            toggle("ShowHidden", "Hidden files", None),
            toggle("ShowSystem", "Protected system files", None).indent().needs("ShowHidden"),
            Row::new("HideKnownExtensions", "File extensions", None, Ctl::ToggleNot("HideKnownExtensions")),
            toggle("GitStatus", "Git status", None).info(f, GIT_STATUS),
        ]),
        Item::Heading("Columns"),
        Item::Card(vec![
            Row::new(
                "Columns",
                "Columns",
                None,
                Ctl::Several(vec![
                    column("modified", "Date modified"),
                    column("created", "Date created"),
                    column("type", "Type"),
                    column("size", "Size"),
                    column("dimensions", "Image dimensions"),
                    column("length", "Duration"),
                    // (A switch of its own, so people with saved columns get it too.)
                    Pick { label: "Git status", key: "GitColumn", item: None, needs: Some("GitStatus") },
                ]),
            ),
            Row::new("DateFormat", "Date format", None, Ctl::Choice("DateFormat", dates.to_vec())),
            Row::new("SizeFormat", "Size format", None, Ctl::Choice("SizeFormat", sizes.to_vec())),
        ]),
        Item::Heading("Sorting"),
        Item::Card(vec![
            toggle("FoldersFirst", "Folders first", None),
            Row::new("CustomSort", "Sort rules", None, Ctl::ButtonToggle("EDIT".into(), Act::SortEditor, "CustomSort")),
            Row::new("CustomViews", "View rules", None, Ctl::ButtonToggle("EDIT".into(), Act::SortEditor, "CustomViews")),
        ]),
    ]
}

fn keys_page(f: &Facts) -> Vec<Item> {
    use crate::keymap::{Group, KeyMap, ALL};
    use Val::S;
    // The shortcuts as they are now (settings.json's "Shortcuts" holds the changed ones).
    let saved = f.values.get("Shortcuts").and_then(Value::as_object).map(|m| m.iter().filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_string()))).collect()).unwrap_or_default();
    let map = KeyMap::of(&saved);
    let mut items = vec![
        Item::Heading("Backspace"),
        Item::Card(vec![choice("Backspace", "Backspace", None, &[(S("up"), "Goes up a folder"), (S("back"), "Goes back")])]),
    ];
    // Every one in one box, Glint's own first.
    let rows = Group::ALL
        .iter()
        .flat_map(|group| ALL.iter().filter(move |s| s.group == *group))
        .map(|s| {
            let text = map.text(s.action);
            // (No keys: removed with a right-click, or a hand-edited settings.json gave them to another.)
            let shown = if text.is_empty() { "Not set".to_string() } else { text };
            Row::new("@Keys", s.label, None, Ctl::Shortcut(s.name, shown, map.changed(s.action)))
        })
        .collect();
    items.push(Item::Heading("Shortcuts"));
    items.push(Item::Card(rows));
    items.push(Item::Heading("Can't be changed"));
    items.push(Item::Card(vec![
        keys("Shift+right-click", "Full right-click menu"),
        keys("Ctrl+Shift+1 to 6", "Change view"),
        keys("Ctrl+1 to 9", "Go to tab 1 to 9"),
    ]));
    items
}

/// About: Glint's version and updates, help, and Glint's own files (Portable last: it moves them).
fn about(f: &Facts) -> Vec<Item> {
    let cache_label = match f.cache_size {
        _ if f.clear_asked => "PRESS AGAIN".to_string(),
        Some(bytes) => format!("CLEAR CACHE ({})", folder::format_size(bytes)),
        None => "CLEAR CACHE".to_string(),
    };
    let mut cache_note = f.cache.clone();
    if let Some(said) = &f.cache_said {
        cache_note = format!("{cache_note}\n{said}");
    }
    let mut portable_note = "Keep Glint's files next to Glint.exe, in \u{201c}Glint data\u{201d}.".to_string();
    if f.portable_locked {
        portable_note.push_str("\nPortable mode is locked while testing.");
    }
    if let Some(said) = &f.portable_said {
        portable_note = format!("{portable_note}\n{said}");
    }
    vec![
        Item::Heading(concat!("Glint ", env!("CARGO_PKG_VERSION"))),
        Item::Card(vec![
            Row::new("@Update", ABOUT_ROW, Some(&f.update_said), Ctl::Button(if f.update_busy { "CHECKING\u{2026}".into() } else { "CHECK FOR UPDATES".into() }, Act::Update)).needs("@UpdateReady"),
            toggle("CheckForUpdates", "Check for updates automatically", None).indent(),
            toggle("UpdateAutomatically", "Install updates automatically", None).indent().needs("CheckForUpdates").info(f, UPDATE_AUTOMATICALLY),
        ]),
        Item::Heading("Help"),
        Item::Card(vec![
            Row::new("@ReportBug", "Report an issue on GitHub", None, Ctl::Button("REPORT".into(), Act::ReportBug)),
            // (What COPY said shows under why it's there.)
            Row::new("@BugInfo", "System info", f.bug_said.as_deref(), Ctl::Button("COPY".into(), Act::CopyBugInfo)).info(f, SETUP_INFO),
            Row::new("@Licenses", "Licenses", None, Ctl::Button("OPEN".into(), Act::Licenses)),
        ]),
        Item::Heading("Glint's files"),
        Item::Card(vec![
            Row::new("@SettingsFolder", "Settings folder", Some(&f.config), Ctl::Button("OPEN".into(), Act::OpenSettingsFolder)),
            Row::new("@LogsFolder", "Log folder", Some(&f.logs), Ctl::Button("OPEN".into(), Act::OpenLogsFolder)),
            toggle("ErrorLog", "Write errors to a file", None),
            Row::new("@Cache", "Disk cache", Some(&cache_note), Ctl::Button(cache_label, Act::ClearCache)),
            Row::new("@Portable", "Portable mode", Some(&portable_note), Ctl::Toggle("@Portable")),
        ]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    fn values() -> Map<String, Value> {
        let Value::Object(values) = serde_json::to_value(Settings::default()).unwrap() else { panic!() };
        values
    }

    fn facts(values: &Map<String, Value>) -> Facts<'_> {
        Facts { terminals: Some([true, false, true, true, true, false]), config: "C:\\c".into(), logs: "C:\\l".into(), cache: "C:\\k".into(), cache_size: Some(0), update_said: "You have the newest Glint.".into(), ..plain_facts(values) }
    }

    fn rows(items: &[Item]) -> impl Iterator<Item = &Row> {
        items.iter().flat_map(|i| match i {
            Item::Card(rows) => rows.as_slice(),
            Item::Heading(_) => &[],
        })
    }

    /// The keys of page `p`, under each heading.
    fn sorted(p: usize) -> Vec<(&'static str, Vec<&'static str>)> {
        let values = values();
        let items = page(p, &facts(&values));
        items
            .chunks(2)
            .map(|pair| match pair {
                [Item::Heading(h), Item::Card(rows)] => (*h, rows.iter().map(|r| r.key).collect()),
                other => panic!("a heading, then its rows: {other:?}"),
            })
            .collect()
    }

    #[test]
    fn every_setting_the_command_box_finds_names_a_row() {
        let values = values();
        let found = findable(&Settings::default());
        for (title, page) in &found {
            assert_eq!(row_named(&values, title).map(|(p, ..)| p), Some(*page), "{title}");
        }
        assert_eq!(row_named(&values, "Ask before deleting"), Some((4, "ConfirmDelete", None)));
        assert_eq!(row_named(&values, "Date format"), Some((2, "DateFormat", None)));
        assert_eq!(row_named(&values, "Memory usage"), Some((1, "@StatusShows", Some(6))));
        assert_eq!(row_named(&values, "Duration"), Some((2, "Columns", Some(5))));
        assert_eq!(row_named(&values, "No such setting"), None);
        assert_eq!(found.iter().filter(|(t, _)| t == "Git status").count(), 1);
        // (The command box has the shortcuts' actions themselves.)
        assert!(!found.iter().any(|(t, _)| t.is_empty() || t == "New tab" || t == "Rename"));
    }

    /// Every row is bound to a real setting (or an "@" name), and every choice is a value that setting
    /// can hold.
    #[test]
    fn every_row_is_bound_to_a_real_setting() {
        let values = values();
        for p in 0..PAGES.len() {
            for row in rows(&page(p, &facts(&values))) {
                let mut keys = vec![row.key];
                keys.extend(row.needs);
                keys.extend(row.only_if.map(|o| o.0));
                match &row.ctl {
                    Ctl::Toggle(k) | Ctl::ToggleNot(k) | Ctl::ToggleIn(k, _) | Ctl::ButtonToggle(_, _, k) => keys.push(k),
                    Ctl::Choice(k, choices) => {
                        keys.push(k);
                        for (v, label) in choices {
                            let mut trial = values.clone();
                            trial.insert(k.to_string(), v.json());
                            assert!(serde_json::from_value::<Settings>(Value::Object(trial)).is_ok(), "{label} isn't a value of {k}");
                        }
                    }
                    Ctl::Several(picks) => {
                        for pick in picks {
                            keys.push(pick.key);
                            keys.extend(pick.needs);
                            assert!(pick.item.is_none_or(|item| COLUMN_NAMES.contains(&item)));
                        }
                    }
                    _ => {}
                }
                for k in keys {
                    assert!(k.starts_with('@') || values.contains_key(k), "{k} (row \"{}\") isn't a setting", row.title);
                }
                assert!(!row.title.is_empty() || row.ctl == Ctl::Folder, "every row says what it is");
            }
        }
    }

    /// What sits together, in its order.
    #[test]
    fn settings_are_sorted_by_what_they_are_for() {
        assert_eq!(
            sorted(0),
            [
                ("When Glint opens", vec!["Startup", "StartupFolder", "RememberSplit", "StartWithWindows"]),
                ("In the background", vec!["StayRunning", "TrayIcon"]),
                ("Default file explorer", vec!["@Folders", "@WinE", "WinEAfterQuit"]),
            ]
        );
        assert_eq!(
            sorted(1),
            [
                ("Skin", vec!["Skin", "Theme", "@SkinEditor"]),
                ("Parts of the window", vec!["ShowSidebar", "FileButtons", "ShowDetails", "DetailsWidth", "ShowStatusBar", "@StatusShows"]),
                ("Settings window", vec!["SettingsOpens", "OptionStyle"]),
            ]
        );
        assert_eq!(
            sorted(2),
            [
                ("Layout", vec!["View", "Size"]),
                ("Show", vec!["ShowHidden", "ShowSystem", "HideKnownExtensions", "GitStatus"]),
                ("Columns", vec!["Columns", "DateFormat", "SizeFormat"]),
                ("Sorting", vec!["FoldersFirst", "CustomSort", "CustomViews"]),
            ]
        );
        assert_eq!(sorted(3), [("Home and tabs", vec!["NewTab", "HomeOpens", "HomeColumns", "HomeTiles"]), ("Mouse", vec!["SingleClick", "DoubleClickUp", "CtrlWheelView", "DiskBarClick"])]);
        assert_eq!(
            sorted(4),
            [
                ("Right-click menu", vec!["ShellItemsInMenu", "Terminal"]),
                ("Deleting", vec!["ConfirmDelete"]),
                ("Compress", vec!["PackSpeed", "PackZstandard", "PackAllCores"]),
                ("Disk space and video", vec!["DiskView", "VideoFps", "DrawWith"]),
            ]
        );
        assert_eq!(sorted(KEYS).iter().map(|(h, _)| *h).collect::<Vec<_>>(), ["Backspace", "Shortcuts", "Can't be changed"]);
        let about = sorted(ABOUT);
        assert_eq!(about[0], (concat!("Glint ", env!("CARGO_PKG_VERSION")), vec!["@Update", "CheckForUpdates", "UpdateAutomatically"]));
        assert_eq!(about[1..], [("Help", vec!["@ReportBug", "@BugInfo", "@Licenses"]), ("Glint's files", vec!["@SettingsFolder", "@LogsFolder", "ErrorLog", "@Cache", "@Portable"])]);
        assert_eq!((PAGES[KEYS], PAGES[ABOUT]), ("Keyboard shortcuts", "About"));
    }

    #[test]
    fn missing_terminals_say_so() {
        let values = Map::new();
        let items = page(4, &facts(&values));
        let terminal = rows(&items).find(|r| r.key == "Terminal").unwrap();
        let Ctl::Choice(_, choices) = &terminal.ctl else { panic!() };
        let labels: Vec<&str> = choices.iter().map(|(_, l)| l.as_str()).collect();
        assert_eq!(labels[..3], ["Automatic", "Windows Terminal (not found)", "Windows PowerShell"]);
        assert_eq!(choices[5].0, Val::S("gitbash"));
    }

    /// The skin drop-down lists the built-in skins, then the person's own (and a chosen one whose
    /// file is gone, by its name).
    #[test]
    fn the_skins_are_listed() {
        let lib = crate::skin::Library::new();
        let mut skins: Vec<(String, String, String)> = lib.entries().iter().map(|e| (e.id.clone(), e.name.clone(), e.description.clone())).collect();
        skins.push(("file:Moss".into(), "Moss".into(), String::new()));
        let mut values = Map::new();
        values.insert("Skin".into(), Value::String("file:Gone".into()));
        let f = Facts { skins: &skins, ..facts(&values) };
        let items = page(1, &f);
        let skin = rows(&items).find(|r| r.key == "Skin").unwrap();
        let Ctl::Choice(_, choices) = &skin.ctl else { panic!() };
        let labels: Vec<&str> = choices.iter().map(|(_, l)| l.as_str()).collect();
        assert_eq!(labels, ["Lilac", "Lilac (Light)", "Chrome", "Moss", "Gone (file missing)"]);
        assert_eq!((&choices[0].0, &choices[1].0), (&Val::S("lilac"), &Val::S("lilac-light")), "a pair, side by side");
        assert_eq!(choices[3].0, Val::S("file:Moss"));
    }

    /// The Keyboard shortcuts page: Backspace first, then every shortcut that can be changed in one
    /// box (Glint's own first), with its keys as they are now; the fixed ones last, as plain text.
    #[test]
    fn keyboard_shortcuts_page() {
        let with = |shortcuts: Value| {
            let mut v = values();
            v.insert("Shortcuts".into(), shortcuts);
            v
        };
        let plain = with(serde_json::json!({}));
        let items = page(KEYS, &facts(&plain));
        let order: Vec<&str> = rows(&items).filter(|r| matches!(r.ctl, Ctl::Shortcut(..))).map(|r| r.title.as_str()).collect();
        assert_eq!(order[..4], ["Command box", "Settings", "Exit Glint", "New tab"], "Glint's own first");
        assert_eq!(order.last(), Some(&"Light/dark mode"));
        assert_eq!(order.len(), crate::keymap::ALL.len());
        let shortcut = |items: &[Item], title: &str| rows(items).find(|r| r.title == title).map(|r| r.ctl.clone());
        for (title, keys, name) in [("New tab", "Ctrl+T", "NewTab"), ("Undo", "Ctrl+Z", "Undo"), ("Split view", "Ctrl+\\", "SplitView"), ("Disk space", "Ctrl+Shift+U", "DiskSpace"), ("Exit Glint", "Ctrl+Q", "ExitGlint"), ("Preview", "Space", "Preview")] {
            assert_eq!(shortcut(&items, title), Some(Ctl::Shortcut(name, keys.into(), false)), "{title}");
        }
        // The fixed ones: listed, not buttons.
        for (keys, what) in [("Shift+right-click", "Full right-click menu"), ("Ctrl+Shift+1 to 6", "Change view"), ("Ctrl+1 to 9", "Go to tab 1 to 9")] {
            assert!(rows(&items).any(|r| r.title == what && r.ctl == Ctl::Text(keys)), "{keys}");
        }
        // Changed: its new keys, marked changed; one a hand-edited file left without keys says so.
        let changed = with(serde_json::json!({"CloseTab": "Ctrl+T", "Rename": "Alt+Shift+R", "Redo": 5}));
        let items = page(KEYS, &facts(&changed));
        assert_eq!(shortcut(&items, "Close tab"), Some(Ctl::Shortcut("CloseTab", "Ctrl+T".into(), true)));
        assert_eq!(shortcut(&items, "Rename"), Some(Ctl::Shortcut("Rename", "Alt+Shift+R".into(), true)));
        assert_eq!(shortcut(&items, "New tab"), Some(Ctl::Shortcut("NewTab", "Not set".into(), true)));
        assert_eq!(shortcut(&items, "Redo"), Some(Ctl::Shortcut("Redo", "Ctrl+Y".into(), false)));
        // Removed with a right-click: "Not set", and RESET beside it.
        let removed = with(serde_json::json!({"Preview": "", "ExitGlint": ""}));
        let items = page(KEYS, &facts(&removed));
        assert_eq!(shortcut(&items, "Preview"), Some(Ctl::Shortcut("Preview", "Not set".into(), true)));
        assert_eq!(shortcut(&items, "Settings"), Some(Ctl::Shortcut("Settings", "Ctrl+,".into(), false)));
    }

    #[test]
    fn a_setting_goes_by_its_name_in_settings() {
        for (key, title) in [
            ("StayRunning", "Keep running in the background"),
            ("NewTab", "New tabs open"),
            ("ConfirmDelete", "Ask before deleting"),
            ("Columns", "Columns"),
            ("HideKnownExtensions", "File extensions"),
            ("StatusMemory", "Memory usage"),
            ("GitColumn", "Git status"),
            ("OptionStyle", "Option style"),
        ] {
            assert_eq!(title_of(key).as_deref(), Some(title));
        }
        assert_eq!(title_of("NoSuchSetting"), None);
    }

    /// Date format and Size format show an example next to each choice, in the person's own style.
    #[test]
    fn dates_and_sizes_have_examples() {
        let values = values();
        let items = page(2, &facts(&values));
        let labels = |key: &str| -> Vec<String> {
            let row = rows(&items).find(|r| r.key == key).unwrap_or_else(|| panic!("{key}"));
            let Ctl::Choice(_, choices) = &row.ctl else { panic!("{key}") };
            choices.iter().map(|(_, l)| l.clone()).collect()
        };
        let dates = labels("DateFormat");
        assert_eq!(dates.len(), 3);
        for (label, start) in dates.iter().zip(["System (", "Relative (", "Year first (20"]) {
            assert!(label.starts_with(start) && label.ends_with(')') && label.len() > start.len() + 4, "{label}");
        }
        let sizes = labels("SizeFormat");
        assert!(sizes[0].starts_with("Automatic (3") && sizes[0].ends_with(" MB)"), "{}", sizes[0]);
        assert!(sizes[1].starts_with("Always in KB (3") && sizes[1].ends_with(" KB)"), "{}", sizes[1]);
    }

    /// An (i) shows its words only while it's open, on the row it belongs to.
    #[test]
    fn the_i_rows_say_their_words_when_open() {
        let values = values();
        let mut seen = 0;
        for p in 0..PAGES.len() {
            for row in rows(&page(p, &facts(&values))).filter(|r| r.info) {
                seen += 1;
                assert_eq!(row.note, None, "{}", row.key);
                let open = page(p, &Facts { info_open: Some(row.key), ..facts(&values) });
                let words = rows(&open).find(|r| r.key == row.key).and_then(|r| r.note.clone()).unwrap_or_else(|| panic!("{}", row.key));
                assert_eq!(rows(&open).filter(|r| r.note.as_deref() == Some(&words)).count(), 1);
                assert!(words.ends_with('.') && !words.to_lowercase().contains("quit"), "{words}");
            }
        }
        assert_eq!(seen, 11);
        // What COPY said shows under it.
        let said = page(ABOUT, &Facts { info_open: Some("@BugInfo"), bug_said: Some("Copied.".into()), ..facts(&values) });
        assert_eq!(rows(&said).find(|r| r.key == "@BugInfo").unwrap().note, Some(format!("{SETUP_INFO}\nCopied.")));
    }

    /// The cache button says what it clears, keeps the size's unit, and asks to be pressed again.
    #[test]
    fn the_cache_button_says_what_it_clears() {
        let values = values();
        let label = |f: Facts| rows(&page(ABOUT, &f)).find(|r| r.key == "@Cache").map(|r| r.ctl.clone());
        let button = |text: &str| Some(Ctl::Button(text.into(), Act::ClearCache));
        assert_eq!(label(facts(&values)), button("CLEAR CACHE (0 B)"));
        assert_eq!(label(Facts { clear_asked: true, ..facts(&values) }), button("PRESS AGAIN"));
        assert_eq!(label(Facts { cache_size: None, ..facts(&values) }), button("CLEAR CACHE"));
        assert_eq!(crate::kit::sentence_case("CLEAR CACHE (5 GB)"), "Clear cache (5 GB)");
    }

    /// A row size picked in the window keeps the same rows on screen, as the column titles' menu
    /// does (the window has already put the new size in the settings when it asks).
    #[test]
    fn a_new_row_size_keeps_the_rows_on_screen() {
        let mut app = AppState::for_tests(Settings::default());
        let small = app.row_height();
        app.tab_mut().scroll = 10.0 * small;
        let before = app.settings.clone();
        app.settings.size = crate::settings::ListSize::Large;
        after_change("Size", &before, &mut app);
        assert_eq!(app.settings.size, crate::settings::ListSize::Large);
        assert!(app.row_height() > small);
        assert!((app.tab().scroll - 10.0 * app.row_height()).abs() < 0.01, "still ten rows down");
    }
}
