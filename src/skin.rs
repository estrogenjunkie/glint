//! Skins: how Glint looks, written as small text files.
//!
//! **The format.** One setting per line, `name: value` (or `name = value`). Lines starting with `//`,
//! `#` or `;` are notes, and so is anything after ` //` on a line. Names don't care about capitals,
//! spaces or underscores ("Title bar", "title_bar" and "title-bar" are the same). A `;` at the end
//! and quotes round a value are allowed (so a line copied from CSS works). For example:
//!
//! ```text
//! name: My skin
//! dark: true
//! accent: #76b900          // NVIDIA green
//! selection: accent 20%    // the accent, see-through
//! shape: straight
//! ```
//!
//! - Colours are `#rrggbb`, `#rgb` or `#rrggbbaa` (aa: how solid, 00 = clear, ff = solid), `none`,
//!   or another colour's name (`tab-line: accent`), optionally at a strength (`accent 16%`). The
//!   names are in [`COLOURS`].
//! - Any colour can also be a gradient: colours separated by commas, each with where it sits
//!   (`title-bar: #fdfdfd, #c3cddb 45%, #8d9db8 55%, #dfe6f0`). Colours without a % are spread
//!   evenly between their neighbours, as in CSS (a line copied from a CSS `linear-gradient(...)`
//!   works too; its direction is left out). A see-through colour in a gradient gives its strength
//!   first: `accent 50% 30%` is the accent at half strength, 30 % along. A gradient runs across the
//!   short side of what it fills: top to bottom on bars and buttons, left to right on a scrollbar's
//!   thumb (theme.rs `Paint`). Up to 8 colours.
//! - The rest is in [`OTHERS`]: the name, light or dark, the shapes (straight / slanted / rounded,
//!   how far things lean, how round corners are), the row height, the font and its size, a word for
//!   the logo (without one, the title bars show the chrome wordmark: logo.rs), and the styles of
//!   the buttons, caption buttons, tabs, sidebar and scrollbars.
//! - Whatever a skin leaves out comes from the base skin (`skins/base-dark.glint` for a dark skin,
//!   `skins/base-light.glint` for a light one: AMD Radeon's values, not listed as skins), so a skin can be three lines. Colours that came later than those two skins follow an
//!   older colour when left out ([`DERIVED`]), so a skin made before them looks as it always did.
//!   A line Glint doesn't understand is skipped with a note (the skin editor shows them); nothing in
//!   a skin can stop Glint from starting.
//!
//! **Where skins are.** The built-in ones (Lilac, Lilac (Light) and Chrome) are compiled into glint.exe from `skins/*.glint`, in the same format. A person's
//! own skins are `*.glint` files in the `skins` folder of the config folder (settings.rs), made by
//! the skin editor (skinwin.rs), imported with its IMPORT… (which brings the skin's picture and its
//! light or dark other half too, see `prepare_import`) or put there by hand. Newer looks (the
//! Windows 2000, 98, XP and 7 skins) are such files, shared on their own rather than built in; the
//! drawing they switch on (`era`, `icons` and the rest) is Glint's. Ids in settings.json:
//! `lilac`, `lilac-light`, `chrome`, and `file:<file name without .glint>`. AMD Radeon, NVIDIA
//! (each with its light version) and Gunmetal were built in until 26.12: they are files in
//! `more-skins` now, and their old ids read as Lilac (`id_or_default`).
//!
//! **Light and dark.** A skin's light version is the skin with the same name and " (Light)" after
//! it (and `dark: false`); the light/dark choice picks between the two (`Library::twin`). Two skins
//! whose names don't match name each other with `twin` (Chrome and the Gunmetal file).
//!
//! **Fast.** A skin is read into a `Theme` (plain colours and sizes) once, when it's picked or its
//! text changes; drawing never looks at the text.
//!
//! **Never waiting for the disk.** The folder is listed, written and watched on threads of its own:
//! - `Library::refresh` lists it in the background (the result comes back as WM_APP_SKINS);
//! - `Watch` sleeps in WaitForMultipleObjects until a file in the folder changes (a skin edited in
//!   Notepad), then asks for a new listing - a skin in use is applied again at once;
//! - one file worker (`queue`) writes, renames and deletes skin files in order, each write atomic.
//!
//! Only at start, when the skin in use is one of the person's own, is the folder read on the UI
//! thread (like settings.json, it's needed for the first frame).

pub mod logo;
pub mod parts;
pub mod waves;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WPARAM};
use windows::Win32::Globalization::{MultiByteToWideChar, MULTI_BYTE_TO_WIDE_CHAR_FLAGS};
use windows::Win32::Storage::FileSystem::{
    FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification, GetDriveTypeW, FILE_NOTIFY_CHANGE_FILE_NAME,
    FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects, INFINITE};
use windows::Win32::UI::Shell::{
    SHFileOperationW, SHQueryRecycleBinW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, FO_DELETE,
    SHFILEOPSTRUCTW, SHQUERYRBINFO,
};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use crate::fileops;
use crate::log;
use crate::settings;
use crate::shell;
use crate::sortwin::sortrecipe;
use crate::theme::{size, ButtonStyle, CaptionStyle, Color, Era, IconSet, Paint, Shape, SidebarStyle, Stop, TabStyle, Theme, WallpaperArea, WallpaperFit, MAX_STOPS};

/// The skin Glint starts with, and its light version.
pub const DEFAULT: &str = "lilac";
pub const DEFAULT_LIGHT: &str = "lilac-light";
/// Built-in skins that are no longer built in (AMD Radeon, NVIDIA and Gunmetal are files to
/// download now): settings.json naming one gets Lilac, light or dark as the old one was.
const RETIRED: [(&str, bool); 5] = [("amd-radeon", true), ("amd-radeon-light", false), ("nvidia", true), ("nvidia-light", false), ("gunmetal", true)];
/// What a dark or a light skin leaves out comes from these (AMD Radeon's values, which every skin
/// has always been made on). Not listed as skins.
const BASE_DARK: &str = include_str!("../skins/base-dark.glint");
const BASE_LIGHT: &str = include_str!("../skins/base-light.glint");
/// The folder in the config folder that holds a person's own skins, and their files' extension.
pub const FOLDER: &str = "skins";
pub const EXTENSION: &str = "glint";
/// Ids of a person's own skins start with this ("file:My skin").
pub const FILE_PREFIX: &str = "file:";

/// Wakes the main window about skins: wparam [`EVENT_CHANGED`] (a file in the folder changed),
/// [`EVENT_LISTED`] (a listing is ready) or [`EVENT_WRITTEN`] (the file worker finished something).
pub const WM_APP_SKINS: u32 = WM_APP + 80;
pub const EVENT_CHANGED: usize = 0;
pub const EVENT_LISTED: usize = 1;
pub const EVENT_WRITTEN: usize = 2;

/// The built-in skins, in the order they're listed (each light or dark pair together): id and text.
const BUILT_IN: [(&str, &str); 3] = [
    (DEFAULT, include_str!("../skins/lilac.glint")),
    (DEFAULT_LIGHT, include_str!("../skins/lilac-light.glint")),
    ("chrome", include_str!("../skins/chrome.glint")),
];

/// The skins that were built in until 26.12 and are files to download now (`more-skins`), by name:
/// tests check them as they check the built-in ones.
#[cfg(test)]
pub const MORE: [(&str, &str); 5] = [
    ("AMD Radeon", include_str!("../more-skins/AMD Radeon.glint")),
    ("AMD Radeon (Light)", include_str!("../more-skins/AMD Radeon (Light).glint")),
    ("NVIDIA", include_str!("../more-skins/NVIDIA.glint")),
    ("NVIDIA (Light)", include_str!("../more-skins/NVIDIA (Light).glint")),
    ("Gunmetal", include_str!("../more-skins/Gunmetal.glint")),
];

/// The look of one of [`MORE`], by name.
#[cfg(test)]
pub fn more_theme(name: &str) -> Theme {
    parse(MORE.iter().find(|(n, _)| *n == name).expect("one of MORE").1, name).theme
}

/// The base text for a dark or a light skin.
fn base_text(dark: bool) -> &'static str {
    if dark {
        BASE_DARK
    } else {
        BASE_LIGHT
    }
}

/// The base skin's own look, light or dark (what a skin of three lines is made on; tests).
#[cfg(test)]
pub fn base_theme(dark: bool) -> Theme {
    static THEMES: OnceLock<[Theme; 2]> = OnceLock::new();
    THEMES.get_or_init(|| [parse(BASE_LIGHT, "Base").theme, parse(BASE_DARK, "Base").theme])[dark as usize].clone()
}

/// The first line of every built-in skin, and of a new skin or a copy.
pub const HEADER: &str = "// A Glint skin. Open Skins in Glint to change it.";
/// A person's own skins: at most this many files are read, each at most this big.
const MAX_OWN: usize = 500;
const MAX_FILE_BYTES: u64 = 256 * 1024;
/// The word in the logo is at most this many letters.
pub const MAX_LOGO_TEXT: usize = 12;
/// The standard word in the logo's box.
pub const DEFAULT_LOGO_TEXT: &str = "GLINT";

/// Every colour a skin can set, with what it colours.
pub const COLOURS: &[(&str, &str)] = &[
    ("accent", "lines, selected rows' edge, switches"),
    ("accent-text", "text on the accent colour"),
    ("background", "the darkest layer, between the panels"),
    ("title-bar", "the bar with the logo and tabs"),
    ("toolbar", "the bar with the path, and the current tab"),
    ("panel", "file list and details panel"),
    ("sidebar", "sidebar"),
    ("status-bar", "status bar"),
    ("input", "path box and search bar"),
    ("button", "buttons, and the current folder in the path"),
    ("button-hover", "buttons under the mouse"),
    ("text", "text"),
    ("text-bright", "text on selected rows and buttons"),
    ("muted", "headings, dates, inactive tabs"),
    ("disabled", "buttons that can't be used"),
    ("selection", "selected rows"),
    ("selection-edge", "left edge of selected rows"),
    ("hover", "rows under the mouse"),
    ("tool-hover", "back, forward, up and refresh under the mouse"),
    ("tool-pressed", "those while clicked"),
    ("path-hover", "a step of the path under the mouse"),
    ("line", "thin lines"),
    ("scrollbar", "scroll bars"),
    ("scrollbar-hover", "scroll bars under the mouse"),
    ("usage-bar", "behind a drive's usage bar"),
    ("logo", "logo box"),
    ("logo-letters", "logo letters"),
    ("tab-line", "line on top of the current tab"),
    ("toolbar-line", "line under the toolbar"),
    ("caption-hover", "+, minimise and maximise under the mouse"),
    ("caption-pressed", "those while clicked"),
    ("close-hover", "close button under the mouse"),
    ("tab", "tabs other than the current one"),
    ("tab-active", "the current tab"),
    ("tab-text", "names of the other tabs"),
    ("tab-active-text", "name of the current tab"),
    ("tab-border", "edge of each tab (tabs: pills)"),
    ("highlight", "thin shine along the top of bars and tabs"),
    ("sidebar-panel", "sidebar panels (sidebar-style: panels)"),
    ("panel-header", "header bars of the sidebar panels"),
    ("panel-header-text", "sidebar headings"),
    ("sidebar-selection", "the place you're in, in the sidebar"),
    ("sidebar-selection-text", "its name"),
    ("sidebar-selection-edge", "edge on the left of the place you're in, in the sidebar"),
    ("list-header", "column titles' bar"),
    ("list-header-text", "column titles"),
    ("column-line", "lines between the column titles"),
    ("status-text", "status bar text"),
    ("status-line", "line along the top of the status bar"),
    ("selection-text", "text on selected rows"),
    ("input-border", "edge of the path box and search bar"),
    ("button-text", "words and signs on buttons"),
    ("marble", "minimise and maximise (caption-buttons: marbles)"),
    ("marble-close", "close (caption-buttons: marbles)"),
    ("usage-fill", "used part of a drive's usage bar"),
    ("scrollbar-track", "behind the scroll bars"),
    ("scrollbar-border", "edge of the scroll bars"),
    ("scrollbar-grip-lines", "lines on the scroll bars (scrollbar-grip)"),
    ("back-button", "back and forward as round glass buttons"),
    ("tool-border", "edge of toolbar buttons under the mouse"),
    ("selection-border", "edge of selected rows"),
    ("title-gloss", "shine over the top half of the title bar"),
    ("title-text", "window titles (Settings, Folder rules)"),
    ("title-text-inactive", "window titles while the window isn't active"),
    ("title-text-shadow", "shadow under window titles"),
    ("title-bar-inactive", "the title bar while the window isn't active"),
    ("bevel-highlight", "3D edges: the lit outer line (bevels)"),
    ("bevel-light", "3D edges: the lit inner line"),
    ("bevel-shadow", "3D edges: the shaded inner line"),
    ("bevel-dark", "3D edges: the shaded outer line"),
    ("menu", "menus drawn in the skin (none: Windows' own)"),
    ("menu-text", "words in menus"),
    ("menu-selection", "the menu item under the mouse"),
    ("menu-selection-text", "its words"),
    ("menu-border", "edge of menus"),
    ("panel-border", "thin edge round the file list and the details panel"),
    ("sidebar-text", "names of the places in the sidebar"),
    ("bin-icon", "the Recycle Bin's simple icon"),
    ("settings-icon", "the icon of Settings in the sidebar"),
    ("wave", "the waves' lines; its strength is the strongest a line gets (#bed2f0 13%)"),
    ("wave-glow", "the soft glow along the waves (#7896c8 10%)"),
];

/// Colours that came later than AMD Radeon and NVIDIA: each follows an older colour when a skin
/// leaves it out, so every skin made before them looks exactly as it did.
pub const DERIVED: &[(&str, &str)] = &[
    ("tab", "none"),
    ("tab-active", "toolbar"),
    ("tab-text", "muted"),
    ("tab-active-text", "text"),
    ("tab-border", "none"),
    ("highlight", "none"),
    ("sidebar-panel", "panel"),
    ("panel-header", "toolbar"),
    ("panel-header-text", "muted"),
    ("sidebar-selection", "selection"),
    ("sidebar-selection-text", "selection-text"),
    ("list-header", "panel"),
    ("list-header-text", "muted"),
    ("column-line", "none"),
    ("status-text", "muted"),
    ("status-line", "none"),
    ("selection-text", "text-bright"),
    ("input-border", "none"),
    ("button-text", "text"),
    ("marble", "muted"),
    ("marble-close", "close-hover"),
    ("usage-fill", "accent"),
    ("scrollbar-track", "none"),
    ("scrollbar-border", "none"),
    ("scrollbar-grip-lines", "muted"),
    ("back-button", "none"),
    ("tool-border", "none"),
    ("selection-border", "none"),
    ("title-gloss", "none"),
    ("title-text", "text"),
    ("title-text-inactive", "muted"),
    ("title-text-shadow", "none"),
    ("title-bar-inactive", "title-bar"),
    ("bevel-highlight", "none"),
    ("bevel-light", "none"),
    ("bevel-shadow", "none"),
    ("bevel-dark", "none"),
    ("menu", "none"),
    ("menu-text", "text"),
    ("menu-selection", "accent"),
    ("menu-selection-text", "accent-text"),
    ("menu-border", "line"),
    ("panel-border", "none"),
    ("sidebar-text", "text"),
    ("bin-icon", "accent"),
    ("settings-icon", "accent"),
    ("sidebar-selection-edge", "selection-edge"),
    // Soft white lines, and a fainter glow.
    ("wave", "#ffffff 16%"),
    ("wave-glow", "wave 60%"),
];

/// Everything else a skin can set, with what it does.
pub const OTHERS: &[(&str, &str)] = &[
    ("name", "name in Settings; its light version adds \" (Light)\""),
    ("description", "one line about it"),
    ("author", "who made it"),
    ("dark", "true or false"),
    ("twin", "its light or dark other half, by id or name (when the names don't pair up)"),
    ("menus", "right-click menus: dark or light"),
    ("shape", "slanted, straight or rounded"),
    ("slant", "how far buttons lean, 0 to 20"),
    ("path-slant", "how far the current folder's box leans, 0 to 20"),
    ("radius", "corner roundness, 0 to 16"),
    ("row-height", "file list row height, 20 to 48"),
    ("sidebar-row-height", "sidebar row height, 16 to 48"),
    ("tab-line-width", "current tab's line, 0 to 6"),
    ("toolbar-line-width", "toolbar's line, 0 to 6"),
    ("selection-edge-width", "selected rows' edge, 0 to 6 (0: none)"),
    ("sidebar-selection-edge-width", "the sidebar's selected place's edge, 0 to 6 (0: none)"),
    ("font", "fonts to try, best first"),
    ("font-size", "8pt to 14pt (or pixels: 12px)"),
    ("logo-text", "the word in the logo's box, at most 12 letters"),
    ("buttons", "flat, or liquid (glossy glass)"),
    ("caption-buttons", "symbols, marbles or tiles (minimise, maximise, close)"),
    ("tabs", "attached (the current one joins the toolbar), or pills"),
    ("sidebar-style", "plain, or panels (each group in a rounded panel)"),
    ("scrollbar-grip", "lines across the scroll bars: true or false"),
    ("scrollbar-width", "how thick the scroll bars are, 4 to 18"),
    ("bevels", "raised and sunken 3D edges, as in Windows 2000: true or false"),
    ("title-bar-across", "the title bar's gradient runs left to right: true or false"),
    ("see-through", "how much shows through the glass title bar (era 7, Windows 11): 0 solid to 90 almost clear"),
    ("wallpaper", "a picture behind the files: its file name (next to the skin, or in the skins folder), or a full path"),
    ("wallpaper-opacity", "how strongly the wallpaper shows: 0 to 100 (50 if not set)"),
    ("wallpaper-position", "which side of the wallpaper stays in view: left, middle or right, then top, middle or bottom if you like; or two percentages, across then down (30% 70%); the middle if not set"),
    ("wallpaper-zoom", "zoom the wallpaper: -9900 to 500 (0 is its usual size, 100 twice as big, -100 half as big)"),
    ("wallpaper-fit", "fill (fills the list), whole, stretch (to the list's shape), tile (repeated) or actual (its own size)"),
    ("wallpaper-size", "width compared to the file list: 1% to 400%"),
    ("wallpaper-offset", "moves the wallpaper across, then down: -2000 to 2000 each (20 -10)"),
    ("wallpaper-blur", "blurs the wallpaper: 0 to 50 (0 for none)"),
    ("wallpaper-fade", "fades the wallpaper out at the list's edges: 0 to 50 (0 for none), as a part of the list's size"),
    ("wallpaper-area", "where the wallpaper lies: middle (the list's room; the preview covers it), middle-shrinks (the preview squeezes it), window-sized (the whole window's size, seen in the list) or window (behind everything)"),
    ("waves", "silk waves across the window, with or without a wallpaper: none, still or moving (moving drifts slowly while Glint is in front)"),
    ("wallpaper-panels", "with waves, or with wallpaper-area: window, how much shows through the bars and panels: 0 to 100 (50 if not set)"),
    ("era", "older Windows to look like: none, 98, 2000, xp or 7"),
    ("icons", "icons: windows (today's), classic, xp or aero (follows the era)"),
    ("logo-style", "what the title bars show at the left: box (logo-text in a box), chrome (the chrome letters), caps (GLiNT) or none"),
    ("title-font", "font of window titles (empty: the skin's font)"),
];

/// The settings that are a number, with the smallest and biggest they can be (font-size in points:
/// the skin writes "9pt"). A number past either end is noted and the nearest end used.
const NUMBERS: &[(&str, f32, f32, bool)] = &[
    ("slant", 0.0, 20.0, false),
    ("path-slant", 0.0, 20.0, false),
    ("radius", 0.0, 16.0, false),
    ("row-height", 20.0, 48.0, false),
    ("sidebar-row-height", 16.0, 48.0, false),
    ("tab-line-width", 0.0, 6.0, false),
    ("toolbar-line-width", 0.0, 6.0, false),
    ("selection-edge-width", 0.0, 6.0, false),
    ("sidebar-selection-edge-width", 0.0, 6.0, false),
    ("font-size", 8.0, 14.0, true),
    ("see-through", 0.0, 90.0, false),
    ("wallpaper-opacity", 0.0, 100.0, false),
    ("wallpaper-zoom", -9900.0, 500.0, false),
    ("wallpaper-size", 1.0, 400.0, false),
    ("wallpaper-blur", 0.0, 50.0, false),
    ("wallpaper-fade", 0.0, 50.0, false),
    ("wallpaper-panels", 0.0, 100.0, false),
    ("scrollbar-width", 4.0, 18.0, false),
];

/// The smallest and biggest the number `key` can be (font-size in points).
pub fn number_range(key: &str) -> Option<(f32, f32)> {
    NUMBERS.iter().find(|n| n.0 == key).map(|n| (n.1, n.2))
}

/// Other names people may write for a setting (CSS habits, the code's names).
const ALIASES: &[(&str, &str)] = &[
    ("window", "background"),
    ("titlebar", "title-bar"),
    ("statusbar", "status-bar"),
    ("accent-tint", "selection"),
    ("selected", "selection"),
    ("on-accent", "accent-text"),
    ("chip", "button"),
    ("chip-hover", "button-hover"),
    ("font-family", "font"),
    ("mode", "dark"),
    ("field", "input"),
    ("field-border", "input-border"),
    ("scrollbar-thumb", "scrollbar"),
    ("scrollbar-thumb-hover", "scrollbar-hover"),
    ("selected-text", "selection-text"),
    ("caption", "caption-buttons"),
    ("button-style", "buttons"),
    ("tab-style", "tabs"),
];

// ---------------------------------------------------------------- reading a skin

/// Something about a skin's text worth telling: line `line` (0: the skin as a whole) and what.
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub line: usize,
    pub text: String,
}

/// A skin read from its text.
#[derive(Clone, Debug)]
pub struct Parsed {
    pub theme: Theme,
    pub name: String,
    pub description: String,
    /// The skin's light or dark other half as its `twin` line names it (an id or a name; "" for
    /// none: then names pair up, see `Library::twin`).
    pub twin: String,
    pub notes: Vec<Note>,
}

/// One "name: value" line.
#[derive(Clone, Debug)]
struct Line {
    key: String,
    value: String,
    /// 1-based; 0 for lines of the base skin.
    number: usize,
}

/// A setting's name as Glint knows it: lower case, words joined with "-", aliases resolved.
pub fn normalize_key(key: &str) -> String {
    let k = normalize_word(key);
    ALIASES.iter().find(|(a, _)| *a == k).map_or(k, |(_, real)| real.to_string())
}

/// A value's word as `normalize_key` writes a key, but without the keys' old names: "Window" is
/// "window" here (as a key, it would be "background").
pub fn normalize_word(word: &str) -> String {
    let mut k = String::new();
    for part in word.trim().split(|c: char| c.is_whitespace() || c == '_' || c == '-').filter(|w| !w.is_empty()) {
        if !k.is_empty() {
            k.push('-');
        }
        k.push_str(&part.to_lowercase());
    }
    k
}

/// Whether Glint knows setting `key` (as [`normalize_key`] makes it).
pub fn known_key(key: &str) -> bool {
    COLOURS.iter().any(|(k, _)| *k == key) || OTHERS.iter().any(|(k, _)| *k == key) || parts::spec(key).is_some()
}

/// Every setting's name with what it does: the colours, the others, then the parts' (parts.rs).
pub fn all_settings() -> impl Iterator<Item = (&'static str, &'static str)> {
    COLOURS.iter().chain(OTHERS.iter()).copied().chain(parts::SPECS.iter().map(|s| (s.key, s.about)))
}

/// The text of a line without its note (" // ..."), or None for a line that is only a note.
fn without_note(line: &str) -> Option<&str> {
    let t = line.trim();
    if t.is_empty() || t.starts_with("//") || t.starts_with('#') || t.starts_with(';') {
        return None;
    }
    let end = note_start(t).unwrap_or(t.len());
    Some(t[..end].trim())
}

/// Where a line's note (" // ...") starts, if it has one. A " //" inside a quoted value isn't a
/// note ("Night // Day"), nor is a value that starts with "//" and goes on (`//server/share/a.png`).
fn note_start(t: &str) -> Option<usize> {
    let bytes = t.as_bytes();
    let value = t.find([':', '=']).map_or(0, |at| at + 1);
    let value = value + (t[value..].len() - t[value..].trim_start().len());
    let rest = &t[value..];
    let mut from = value;
    if let Some(q) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') {
        // The quote that ends the value: the one followed by nothing, a note, or a ";" or ",".
        let close = rest.char_indices().skip(1).filter(|(_, c)| *c == q).map(|(i, _)| value + i).find(|&j| {
            let after = t[j + 1..].trim_start();
            after.is_empty() || after.starts_with("//") || after.starts_with([';', ','])
        });
        if let Some(j) = close {
            from = j + 1;
        }
    } else if rest.starts_with("//") && rest[2..].starts_with(|c: char| !c.is_whitespace()) {
        from = value + 2;
    }
    (from.max(1)..bytes.len().saturating_sub(1)).find(|&i| bytes[i] == b'/' && bytes[i + 1] == b'/' && bytes[i - 1].is_ascii_whitespace())
}

/// `value` as a skin's line can hold it: in quotes when it would change on the way back in (spaces
/// round it, quotes round it, a ";" or "," at its end, a " //" in it that would be a note).
pub fn quoted(value: &str) -> String {
    if clean_value(value) != value || note_start(&format!("x: {value}")).is_some() {
        format!("\"{value}\"")
    } else {
        value.to_string()
    }
}

/// Splits a line into its name and value, or None when it has neither ":" nor "=".
fn split_line(t: &str) -> Option<(&str, &str)> {
    let at = t.find([':', '='])?;
    Some((&t[..at], &t[at + 1..]))
}

/// A value without the frills: the spaces, a ";" or "," at the end, quotes round it.
fn clean_value(v: &str) -> String {
    unquoted(v.trim().trim_end_matches([';', ','])).to_string()
}

/// `v` without the spaces round it, and without one pair of quotes round it ("a" or 'a'): what's
/// inside the quotes stays as it is (" sea.png" keeps its space, "'90s.png" its quote).
pub fn unquoted(v: &str) -> &str {
    let v = v.trim();
    if v.len() >= 2 && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\''))) { &v[1..v.len() - 1] } else { v }
}

/// What a note says about a name Glint doesn't know ("“hello” doesn't exist."), with the closest
/// of `names` when one is near ("Did you mean accent?").
fn doesnt_exist<'a>(name: &str, names: impl IntoIterator<Item = &'a str>) -> String {
    let mut said = format!("\u{201c}{name}\u{201d} doesn't exist.");
    if let Some(near) = sortrecipe::closest(name, names) {
        said.push_str(&format!(" Did you mean {near}?"));
    }
    said
}

/// A setting's name Glint doesn't know (or a line it can't read).
fn unknown(name: &str) -> String {
    doesnt_exist(name, all_settings().map(|(k, _)| k))
}

/// A colour's name Glint doesn't know.
fn unknown_colour(name: &str) -> String {
    doesnt_exist(name, COLOURS.iter().map(|(k, _)| *k))
}

/// `why` ready for more words after it: with a full stop and a space ("… doesn't exist. ").
fn with_stop(why: &str) -> String {
    if why.ends_with(['.', '?']) { format!("{why} ") } else { format!("{why}. ") }
}

/// The settings in `text`, in order, and notes about lines that aren't settings.
fn read_lines(text: &str, notes: &mut Vec<Note>) -> Vec<Line> {
    let mut lines = Vec::new();
    for (i, raw) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let number = i + 1;
        let Some(t) = without_note(raw) else { continue };
        // Bits of CSS that carry nothing here ("window {", "}").
        if t == "{" || t == "}" || (t.ends_with('{') && !t.contains(':')) {
            continue;
        }
        let Some((key, value)) = split_line(t) else {
            notes.push(Note { line: number, text: unknown(t) });
            continue;
        };
        let key = normalize_key(key.trim_start_matches('{'));
        if key.is_empty() {
            notes.push(Note { line: number, text: "This line has no name.".into() });
            continue;
        }
        lines.push(Line { key, value: clean_value(value), number });
    }
    lines
}

/// A yes/no value.
fn yes_no(v: &str) -> Option<bool> {
    match v.trim().to_lowercase().as_str() {
        "true" | "yes" | "on" | "1" | "dark" => Some(true),
        "false" | "no" | "off" | "0" | "light" => Some(false),
        _ => None,
    }
}

/// A colour written as hex: #rgb, #rrggbb or #rrggbbaa.
pub fn parse_hex(v: &str) -> Option<Color> {
    let h = v.trim().strip_prefix('#')?;
    if !h.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    match h.len() {
        3 => {
            let d = |i: usize| u8::from_str_radix(&h[i..i + 1], 16).ok().map(|n| n * 17);
            Some(Color::rgba(d(0)?, d(1)?, d(2)?, 1.0))
        }
        6 => Some(Color::rgba(byte(0)?, byte(2)?, byte(4)?, 1.0)),
        8 => Some(Color::rgba(byte(0)?, byte(2)?, byte(4)?, byte(6)? as f32 / 255.0)),
        _ => None,
    }
}

/// A colour as a skin writes it: #rrggbb, or #rrggbbaa when it's see-through.
pub fn hex_of(c: Color) -> String {
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    if c.a >= 0.999 {
        format!("#{:02x}{:02x}{:02x}", b(c.r), b(c.g), b(c.b))
    } else {
        format!("#{:02x}{:02x}{:02x}{:02x}", b(c.r), b(c.g), b(c.b), b(c.a))
    }
}

/// "rgb(1, 2, 3)" or "rgba(1, 2, 3, 0.5)".
fn parse_rgb(v: &str) -> Option<Color> {
    let v = v.trim().to_lowercase();
    let inner = v.strip_prefix("rgba(").or_else(|| v.strip_prefix("rgb("))?.strip_suffix(')')?;
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    let n = |s: &str| s.parse::<f32>().ok().filter(|x| x.is_finite()).map(|x| x.clamp(0.0, 255.0) as u8);
    match parts.as_slice() {
        [r, g, b] => Some(Color::rgba(n(r)?, n(g)?, n(b)?, 1.0)),
        [r, g, b, a] => Some(Color::rgba(n(r)?, n(g)?, n(b)?, a.parse::<f32>().ok().filter(|x| x.is_finite())?.clamp(0.0, 1.0))),
        _ => None,
    }
}

/// A number with an optional unit: "8", "8px", "9pt" (pt only where `pt` says how many DIPs a
/// point is).
fn parse_number(v: &str, pt: Option<f32>) -> Option<f32> {
    let v = v.trim().to_lowercase();
    let (num, factor) = if let Some(n) = v.strip_suffix("pt") {
        (n, pt?)
    } else if let Some(n) = v.strip_suffix("px").or_else(|| v.strip_suffix('%')) {
        (n, 1.0)
    } else {
        (v.as_str(), 1.0)
    };
    num.trim().parse::<f32>().ok().filter(|x| x.is_finite()).map(|x| x * factor)
}

/// Works out the colours, following names to other colours, with every problem noted once.
struct Resolver<'a> {
    /// The base skin's lines, then the skin's own (later ones win).
    base: HashMap<String, String>,
    own: HashMap<String, (String, usize)>,
    done: HashMap<String, Paint>,
    busy: HashSet<String>,
    notes: &'a mut Vec<Note>,
}

/// Why a colour couldn't be read, and - for a gradient with a bad colour or position - what is
/// used instead (and how to say so). Without that, the standard colour is used.
struct Bad {
    why: String,
    instead: Option<Box<(Paint, String)>>,
}

impl From<String> for Bad {
    fn from(why: String) -> Bad {
        Bad { why, instead: None }
    }
}

/// `v` cut at the commas that aren't inside brackets: "rgb(1, 2, 3), #fff" is two parts.
fn split_commas(v: &str) -> Vec<&str> {
    let (mut parts, mut depth, mut start) = (Vec::new(), 0i32, 0);
    for (i, ch) in v.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth <= 0 => {
                parts.push(&v[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&v[start..]);
    parts
}

/// A gradient's colours without a CSS `linear-gradient( ... )` round them and its direction ("to
/// bottom", "180deg"): Glint runs a gradient across the short side of what it fills.
fn without_css_wrapper(v: &str) -> &str {
    let t = v.trim();
    let lower = t.to_ascii_lowercase();
    let Some(inner) = lower.strip_prefix("linear-gradient(").and_then(|_| t.get("linear-gradient(".len()..)).and_then(|s| s.strip_suffix(')')) else { return t };
    let first = split_commas(inner)[0].trim().to_ascii_lowercase();
    let direction = first.starts_with("to ") || ["deg", "turn", "rad", "grad"].iter().any(|u| first.ends_with(u) && first[..first.len() - u.len()].trim().parse::<f32>().is_ok());
    match (direction, inner.find(',')) {
        (true, Some(at)) if split_commas(inner).len() > 1 => inner[at + 1..].trim(),
        _ => inner.trim(),
    }
}

/// Fills in the positions a gradient's colours left out, as CSS does: the first at the start, the
/// last at the end, the ones between spread evenly between their neighbours. A position before an
/// earlier one moves up to it.
fn fill_positions(at: &mut [Option<f32>]) -> Vec<f32> {
    let n = at.len();
    if n == 0 {
        return Vec::new();
    }
    if at[0].is_none() {
        at[0] = Some(0.0);
    }
    if at[n - 1].is_none() {
        at[n - 1] = Some(1.0);
    }
    let mut out: Vec<f32> = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        match at[i] {
            Some(p) => {
                out.push(p.max(out.last().copied().unwrap_or(0.0)));
                i += 1;
            }
            None => {
                // A run of missing ones, between the one before (known) and the next known one.
                let from = out.last().copied().unwrap_or(0.0);
                let end = (i..n).find(|&j| at[j].is_some()).unwrap_or(n - 1);
                let to = at[end].unwrap_or(1.0).max(from);
                let steps = (end - i + 1) as f32;
                for k in i..end {
                    out.push(from + (to - from) * (k - i + 1) as f32 / steps);
                }
                i = end;
            }
        }
    }
    out
}

impl Resolver<'_> {
    /// A colour expression: "#hex", "none", "rgb(..)", a colour's name, each maybe with "NN%"; or
    /// a gradient of those, separated by commas.
    fn expression(&mut self, v: &str) -> Result<Paint, Bad> {
        let inner = without_css_wrapper(v);
        let parts = split_commas(inner);
        if parts.len() == 1 {
            return self.single(parts[0]).map_err(Bad::from);
        }
        self.gradient(&parts)
    }

    /// One colour, maybe at a strength ("accent 16%"). A name can stand for a gradient.
    fn single(&mut self, v: &str) -> Result<Paint, String> {
        let v = v.trim();
        let (term, strength) = match v.rsplit_once(char::is_whitespace) {
            Some((t, pct)) if pct.ends_with('%') => {
                let p = pct.trim_end_matches('%').trim().parse::<f32>().ok().filter(|p| p.is_finite()).ok_or_else(|| format!("\u{201c}{pct}\u{201d} isn't a percentage like 16%"))?;
                (t.trim(), Some((p / 100.0).clamp(0.0, 1.0)))
            }
            _ => (v, None),
        };
        let lower = term.to_lowercase();
        let paint = if lower == "none" || lower == "transparent" {
            Paint::CLEAR
        } else if let Some(c) = parse_hex(term).or_else(|| parse_rgb(term)) {
            Paint::Flat(c)
        } else {
            let name = normalize_key(term);
            if !COLOURS.iter().any(|(k, _)| *k == name) {
                return Err(if term.is_empty() {
                    "A colour is missing (two commas in a row?)".to_string()
                } else {
                    unknown_colour(term)
                });
            }
            self.colour(&name).ok_or_else(|| format!("\u{201c}{name}\u{201d} can't use itself as its colour"))?
        };
        Ok(match strength {
            Some(s) => paint.with_strength(s),
            None => paint,
        })
    }

    /// A gradient: each part a colour with an optional position ("#c3cddb 45%"). A part that
    /// can't be read makes the whole a flat colour (its first good one), with a note.
    fn gradient(&mut self, parts: &[&str]) -> Result<Paint, Bad> {
        let mut colours: Vec<Color> = Vec::new();
        let mut at: Vec<Option<f32>> = Vec::new();
        let mut problem: Option<String> = None;
        for part in parts {
            let part = part.trim();
            // A last word with % is the position (a strength, if any, comes before it).
            let (colour_text, position) = match part.rsplit_once(char::is_whitespace) {
                Some((c, pct)) if pct.ends_with('%') => match pct.trim_end_matches('%').trim().parse::<f32>().ok().filter(|p| p.is_finite()) {
                    Some(p) => (c.trim(), Some((p / 100.0).clamp(0.0, 1.0))),
                    None => {
                        problem.get_or_insert(format!("\u{201c}{pct}\u{201d} isn't a position like 45%"));
                        continue;
                    }
                },
                _ => (part, None),
            };
            match self.single(colour_text) {
                // A name that is a gradient itself gives its one colour here.
                Ok(p) => {
                    colours.push(p.base());
                    at.push(position);
                }
                Err(why) => {
                    problem.get_or_insert(why);
                }
            }
        }
        let first_good = colours.first().copied();
        if let Some(why) = problem {
            let instead = first_good.map(|c| Box::new((Paint::Flat(c), format!("Using {}, its first colour, without the gradient.", hex_of(c)))));
            return Err(Bad { why, instead });
        }
        if colours.len() > MAX_STOPS {
            colours.truncate(MAX_STOPS);
            at.truncate(MAX_STOPS);
            let kept = Paint::from_stops(&stops_of(&colours, &mut at));
            return Err(Bad { why: format!("A gradient has at most {MAX_STOPS} colours"), instead: Some(Box::new((kept, "The rest are left out.".into()))) });
        }
        Ok(Paint::from_stops(&stops_of(&colours, &mut at)))
    }

    /// The paint called `key` (None while it's being worked out: a circle).
    fn colour(&mut self, key: &str) -> Option<Paint> {
        if let Some(c) = self.done.get(key) {
            return Some(*c);
        }
        if !self.busy.insert(key.to_string()) {
            return None;
        }
        let mut result = None;
        if let Some((v, line)) = self.own.get(key).cloned() {
            match self.expression(&v) {
                Ok(c) => result = Some(c),
                Err(Bad { why, instead: Some(instead) }) => {
                    let (paint, said) = *instead;
                    self.notes.push(Note { line, text: format!("{}{said}", with_stop(&why)) });
                    result = Some(paint);
                }
                Err(Bad { why, instead: None }) => self.notes.push(Note { line, text: format!("{}Using the standard {key} instead.", with_stop(&why)) }),
            }
        }
        if result.is_none() {
            if let Some(v) = self.base.get(key).cloned() {
                result = self.expression(&v).ok();
            }
        }
        if result.is_none() {
            if let Some((_, v)) = DERIVED.iter().find(|(k, _)| *k == key) {
                result = self.expression(v).ok();
            }
        }
        self.busy.remove(key);
        // (Never reached with the built-in base skins and DERIVED, which name every colour; the
        // tests check.)
        let c = result.unwrap_or(Paint::Flat(Color::hex(0x808080)));
        self.done.insert(key.to_string(), c);
        Some(c)
    }
}

/// Stops from colours and their positions as written (the missing ones filled in).
fn stops_of(colours: &[Color], at: &mut [Option<f32>]) -> Vec<Stop> {
    fill_positions(at).into_iter().zip(colours).map(|(at, color)| Stop { at, color: *color }).collect()
}

/// Reads a skin. Never fails: what can't be understood is noted and taken from the base skin.
/// `fallback_name` is the name when the text has none (the file's name).
pub fn parse(text: &str, fallback_name: &str) -> Parsed {
    parse_in(text, fallback_name, None)
}

/// `parse` for a skin whose file is in `dir`: a wallpaper named by its file name is looked for
/// there first (a skin in a folder of its own, with its pictures).
fn parse_in(text: &str, fallback_name: &str, dir: Option<&Path>) -> Parsed {
    let mut notes = Vec::new();
    let lines = read_lines(text, &mut notes);
    let mut own: HashMap<String, (String, usize)> = HashMap::new();
    for l in &lines {
        if !known_key(&l.key) {
            notes.push(Note { line: l.number, text: unknown(&l.key) });
            continue;
        }
        // The same setting twice (or under another of its names): the later line wins, and says so.
        if let Some((_, earlier)) = own.insert(l.key.clone(), (l.value.clone(), l.number)) {
            notes.push(Note { line: l.number, text: format!("{} is already set on line {earlier} (this one wins).", l.key) });
        }
    }
    // Light or dark decides the base skin: as written, or guessed from the background.
    let dark = match own.get("dark") {
        Some((v, line)) => yes_no(v).unwrap_or_else(|| {
            notes.push(Note { line: *line, text: format!("dark is true or false (not \u{201c}{v}\u{201d}). Guessing from the background.") });
            guess_dark(&own)
        }),
        None => guess_dark(&own),
    };
    // Called "X (Light)" but dark: it never pairs up with X (a light version is the light one).
    if let Some((name, line)) = own.get("name").filter(|(n, _)| dark && base_name(n) != n.trim()) {
        notes.push(Note {
            line: *line,
            text: format!("A dark skin called \u{201c}{}\u{201d} isn't {}'s light version: set dark: false, or take \u{201c}(Light)\u{201d} off its name.", name.trim(), base_name(name)),
        });
    }
    let base_text = base_text(dark);
    let base: HashMap<String, String> = read_lines(base_text, &mut Vec::new()).into_iter().map(|l| (l.key, l.value)).collect();

    let mut r = Resolver { base: base.clone(), own: own.clone(), done: HashMap::new(), busy: HashSet::new(), notes: &mut notes };
    let mut p = |key: &str| r.colour(key).unwrap_or(Paint::Flat(Color::hex(0x808080)));
    // Each surface's paint, and the one colour that stands for it.
    let window_paint = p("background");
    let titlebar_paint = p("title-bar");
    let toolbar_paint = p("toolbar");
    let panel_paint = p("panel");
    let sidebar_paint = p("sidebar");
    let statusbar_paint = p("status-bar");
    let input_paint = p("input");
    let chip_paint = p("button");
    let chip_hover_paint = p("button-hover");
    let accent_paint = p("accent");
    let accent_tint_paint = p("selection");
    let hover_paint = p("hover");
    let scroll_thumb_paint = p("scrollbar");
    let scroll_thumb_hover_paint = p("scrollbar-hover");
    let bar_track_paint = p("usage-bar");
    let logo_paint = p("logo");
    let text = p("text").base();
    let selection_text = p("selection-text").base();
    let (wave_line, wave_glow) = (p("wave").base(), p("wave-glow").base());
    let mut theme = Theme {
        dark,
        window: window_paint.base(),
        titlebar: titlebar_paint.base(),
        toolbar: toolbar_paint.base(),
        panel: panel_paint.base(),
        sidebar: sidebar_paint.base(),
        statusbar: statusbar_paint.base(),
        input: input_paint.base(),
        chip: chip_paint.base(),
        chip_hover: chip_hover_paint.base(),
        text,
        text_strong: p("text-bright").base(),
        muted: p("muted").base(),
        disabled: p("disabled").base(),
        accent: accent_paint.base(),
        accent_tint: accent_tint_paint.base(),
        select_edge: p("selection-edge").base(),
        sidebar_select_edge: p("sidebar-selection-edge").base(),
        on_accent: p("accent-text").base(),
        hover: hover_paint.base(),
        button_hover: p("tool-hover").base(),
        button_pressed: p("tool-pressed").base(),
        crumb_hover: p("path-hover").base(),
        line: p("line").base(),
        scroll_thumb: scroll_thumb_paint.base(),
        scroll_thumb_hover: scroll_thumb_hover_paint.base(),
        bar_track: bar_track_paint.base(),
        logo: logo_paint.base(),
        logo_ink: p("logo-letters").base(),
        tab_line: p("tab-line").base(),
        toolbar_line: p("toolbar-line").base(),
        caption_hover: p("caption-hover").base(),
        caption_pressed: p("caption-pressed").base(),
        close_hover: p("close-hover").base(),
        menus_dark: dark,
        shape: Shape::Slanted,
        slant: 8.0,
        path_slant: 6.0,
        radius: 6.0,
        row_h: size::ROW_H,
        sidebar_row_h: size::ROW_H,
        tab_line_w: 3.0,
        toolbar_line_w: 2.0,
        select_edge_w: size::SELECT_EDGE,
        sidebar_select_edge_w: size::SELECT_EDGE,
        font: String::new(),
        font_size: size::FONT,
        logo_text: DEFAULT_LOGO_TEXT.into(),
        logo_style: crate::settings::LogoStyle::Box,
        logo_own: None,
        window_paint,
        titlebar_paint,
        toolbar_paint,
        panel_paint,
        sidebar_paint,
        statusbar_paint,
        input_paint,
        chip_paint,
        chip_hover_paint,
        accent_paint,
        accent_tint_paint,
        hover_paint,
        scroll_thumb_paint,
        scroll_thumb_hover_paint,
        bar_track_paint,
        logo_paint,
        tab: p("tab"),
        tab_active: p("tab-active"),
        tab_text: p("tab-text").base(),
        tab_active_text: p("tab-active-text").base(),
        tab_border: p("tab-border").base(),
        highlight: p("highlight").base(),
        sidebar_panel: p("sidebar-panel"),
        panel_header: p("panel-header"),
        panel_header_text: p("panel-header-text").base(),
        sidebar_selection: p("sidebar-selection"),
        sidebar_selection_text: p("sidebar-selection-text").base(),
        list_header: p("list-header"),
        list_header_text: p("list-header-text").base(),
        column_line: p("column-line").base(),
        status_text: p("status-text").base(),
        status_line: p("status-line").base(),
        selection_text,
        // A selected row's other columns stay in the normal text colour unless the skin says
        // otherwise (as before `selection-text` existed).
        selection_details: if own.contains_key("selection-text") { selection_text } else { text },
        input_border: p("input-border").base(),
        button_text: p("button-text").base(),
        marble: p("marble"),
        marble_close: p("marble-close"),
        usage_fill: p("usage-fill"),
        scrollbar_track: p("scrollbar-track"),
        scrollbar_border: p("scrollbar-border").base(),
        scrollbar_grip_lines: p("scrollbar-grip-lines").base(),
        buttons: ButtonStyle::Flat,
        caption_buttons: CaptionStyle::Symbols,
        tabs: TabStyle::Attached,
        sidebar_style: SidebarStyle::Plain,
        scrollbar_grip: false,
        scrollbar_w: size::SCROLLBAR_W,
        bevels: false,
        back_button: p("back-button"),
        tool_border: p("tool-border").base(),
        selection_border: p("selection-border").base(),
        title_gloss: p("title-gloss").base(),
        title_across: false,
        see_through: 0.0,
        wallpaper: String::new(),
        wallpaper_opacity: 0.5,
        wallpaper_at: 0.5,
        wallpaper_fit: WallpaperFit::Fill,
        wallpaper_at_y: None,
        wallpaper_zoom: 1.0,
        wallpaper_size: None,
        wallpaper_offset: (0.0, 0.0),
        wallpaper_blur: 0,
        wallpaper_fade: 0.0,
        wallpaper_area: WallpaperArea::Middle,
        wallpaper_panels: 0.5,
        waves: crate::theme::Waves { mode: crate::theme::WaveMode::None, line: wave_line, glow: wave_glow },
        place: Default::default(),
        era: Era::None,
        icons: IconSet::Windows,
        title_text: p("title-text").base(),
        title_text_inactive: p("title-text-inactive").base(),
        title_shadow: p("title-text-shadow").base(),
        titlebar_inactive_paint: p("title-bar-inactive"),
        title_font: String::new(),
        bevel_highlight: p("bevel-highlight").base(),
        bevel_light: p("bevel-light").base(),
        bevel_shadow: p("bevel-shadow").base(),
        bevel_dark: p("bevel-dark").base(),
        menu: p("menu").base(),
        menu_text: p("menu-text").base(),
        menu_selection: p("menu-selection").base(),
        menu_selection_text: p("menu-selection-text").base(),
        menu_border: p("menu-border").base(),
        panel_border: p("panel-border").base(),
        sidebar_text: p("sidebar-text").base(),
        bin_icon: p("bin-icon").base(),
        settings_icon: p("settings-icon").base(),
        parts: parts::Parts::default(),
    };

    // The rest: as the skin says, else as the base says.
    let value = |key: &str| -> (Option<(String, usize)>, Option<String>) { (own.get(key).cloned(), base.get(key).cloned()) };
    let number = |key: &str, notes: &mut Vec<Note>| -> Option<f32> {
        let &(_, min, max, in_pt) = NUMBERS.iter().find(|n| n.0 == key)?;
        let pt = in_pt.then_some(PT);
        let (min, max) = (min * pt.unwrap_or(1.0), max * pt.unwrap_or(1.0));
        let (mine, theirs) = value(key);
        if let Some((v, line)) = mine {
            match parse_number(&v, pt) {
                Some(x) if (min..=max).contains(&x) => return Some(x),
                Some(x) => {
                    notes.push(Note { line, text: format!("{key} goes from {} to {}. Using {}.", show(min, pt), show(max, pt), show(x.clamp(min, max), pt)) });
                    return Some(x.clamp(min, max));
                }
                None => notes.push(Note { line, text: format!("{key} is a number (not \u{201c}{v}\u{201d}). Using the standard one.") }),
            }
        }
        theirs.and_then(|v| parse_number(&v, pt)).map(|x| x.clamp(min, max))
    };
    if let Some(x) = number("slant", &mut notes) {
        theme.slant = x;
    }
    // A skin that sets only "slant" gets a path box in proportion (AMD Radeon's 8 and 6).
    let path_default = if own.contains_key("slant") && !own.contains_key("path-slant") { Some(theme.slant * 0.75) } else { None };
    match path_default {
        Some(x) => theme.path_slant = x,
        None => {
            if let Some(x) = number("path-slant", &mut notes) {
                theme.path_slant = x;
            }
        }
    }
    if let Some(x) = number("radius", &mut notes) {
        theme.radius = x;
    }
    if let Some(x) = number("row-height", &mut notes) {
        theme.row_h = x.round();
    }
    if let Some(x) = number("sidebar-row-height", &mut notes) {
        theme.sidebar_row_h = x.round();
    }
    if let Some(x) = number("tab-line-width", &mut notes) {
        theme.tab_line_w = x;
    }
    if let Some(x) = number("toolbar-line-width", &mut notes) {
        theme.toolbar_line_w = x;
    }
    if let Some(x) = number("selection-edge-width", &mut notes) {
        theme.select_edge_w = x;
    }
    if let Some(x) = number("sidebar-selection-edge-width", &mut notes) {
        theme.sidebar_select_edge_w = x;
    }
    if let Some(x) = number("font-size", &mut notes) {
        theme.font_size = x;
    }
    let (mine, theirs) = value("shape");
    theme.shape = match mine.as_ref().map(|(v, line)| (parse_shape(v), v, *line)) {
        Some((Some(s), _, _)) => s,
        Some((None, v, line)) => {
            notes.push(Note { line, text: format!("shape is slanted, straight or rounded (not \u{201c}{v}\u{201d}).") });
            theirs.as_deref().and_then(parse_shape).unwrap_or_default()
        }
        None => theirs.as_deref().and_then(parse_shape).unwrap_or_default(),
    };
    // Menus follow the skin's darkness unless it says otherwise.
    theme.menus_dark = match own.get("menus") {
        Some((v, line)) => yes_no(v).unwrap_or_else(|| {
            notes.push(Note { line: *line, text: format!("menus is dark or light (not \u{201c}{v}\u{201d}).") });
            dark
        }),
        None => dark,
    };
    let (mine, theirs) = value("font");
    theme.font = font_list(&mine.map(|(v, _)| v).or(theirs).unwrap_or_default());
    let (mine, theirs) = value("logo-text");
    // Not set anywhere, or set to nothing: the standard word (GLINT in the slanted box).
    let logo: String = mine.map(|(v, _)| v).or(theirs).unwrap_or_else(|| DEFAULT_LOGO_TEXT.into());
    if logo.trim().chars().count() > MAX_LOGO_TEXT {
        notes.push(Note { line: own.get("logo-text").map_or(0, |(_, l)| *l), text: format!("The logo fits {MAX_LOGO_TEXT} letters; the rest is left out.") });
    }
    theme.logo_text = logo_word(&logo);

    // The styles: one of a few words each (as the skin says, else as the base says, else the
    // first word, which is how Glint looked before the style existed).
    let mut style = |key: &str, words: &[(&str, bool)], choices: &str| -> bool {
        let read = |v: &str| {
            let v = normalize_key(v);
            words.iter().find(|(w, _)| *w == v).map(|(_, second)| *second)
        };
        let (mine, theirs) = value(key);
        if let Some((v, line)) = mine {
            match read(&v) {
                Some(second) => return second,
                None => notes.push(Note { line, text: format!("{key} is {choices} (not \u{201c}{v}\u{201d}).") }),
            }
        }
        theirs.as_deref().and_then(read).unwrap_or(false)
    };
    if style("buttons", &[("flat", false), ("plain", false), ("liquid", true), ("glass", true)], "flat or liquid") {
        theme.buttons = ButtonStyle::Liquid;
    }
    let tiles = |v: &str| v.trim().eq_ignore_ascii_case("tiles");
    if own.get("caption-buttons").map_or_else(|| base.get("caption-buttons").is_some_and(|v| tiles(v)), |(v, _)| tiles(v)) {
        theme.caption_buttons = CaptionStyle::Tiles;
    } else if style("caption-buttons", &[("symbols", false), ("signs", false), ("marbles", true), ("marble", true)], "symbols, marbles or tiles") {
        theme.caption_buttons = CaptionStyle::Marbles;
    }
    if style("tabs", &[("attached", false), ("pills", true), ("pill", true)], "attached or pills") {
        theme.tabs = TabStyle::Pills;
    }
    if style("sidebar-style", &[("plain", false), ("panels", true), ("panel", true)], "plain or panels") {
        theme.sidebar_style = SidebarStyle::Panels;
    }
    theme.scrollbar_grip = match own.get("scrollbar-grip") {
        Some((v, line)) => yes_no(v).unwrap_or_else(|| {
            notes.push(Note { line: *line, text: format!("scrollbar-grip is true or false (not \u{201c}{v}\u{201d}).") });
            false
        }),
        None => base.get("scrollbar-grip").and_then(|v| yes_no(v)).unwrap_or(false),
    };
    let mut flag = |key: &str| match own.get(key) {
        Some((v, line)) => yes_no(v).unwrap_or_else(|| {
            notes.push(Note { line: *line, text: format!("{key} is true or false (not \u{201c}{v}\u{201d}).") });
            false
        }),
        None => base.get(key).and_then(|v| yes_no(v)).unwrap_or(false),
    };
    theme.bevels = flag("bevels");
    theme.title_across = flag("title-bar-across");
    if let Some(x) = number("see-through", &mut notes) {
        theme.see_through = x / 100.0;
    }
    let (mine, theirs) = value("wallpaper");
    let written = mine.as_ref().map(|(v, _)| v.clone()).or(theirs).unwrap_or_default();
    let written = written.as_str();
    theme.wallpaper = wallpaper_path(written, dir);
    // A picture the skin names that isn't there: noted (the skin still loads, without it). A
    // network path isn't looked for (nor one on a drive that is a network share): a server that's
    // away would hold up the window.
    if let Some((_, line)) = mine {
        let path = theme.wallpaper.as_str();
        if !path.is_empty() && !on_network(path) && !Path::new(path).is_file() {
            let text = if Path::new(path).is_dir() {
                format!("\u{201c}{written}\u{201d} is a folder, not a picture. Showing none.")
            } else if Path::new(written).is_absolute() || written.starts_with('\\') {
                format!("{WALLPAPER_MISSING} \u{201c}{written}\u{201d}. Showing none.")
            } else {
                format!("{WALLPAPER_MISSING} \u{201c}{written}\u{201d}: put it next to the skin, or in the skins folder. Showing none.")
            };
            notes.push(Note { line, text });
        }
    }
    if let Some(x) = number("wallpaper-opacity", &mut notes) {
        theme.wallpaper_opacity = x / 100.0;
    }
    let fit = |v: &str| match normalize_key(v).as_str() {
        "fill" => Some(WallpaperFit::Fill),
        "whole" => Some(WallpaperFit::Whole),
        "stretch" => Some(WallpaperFit::Stretch),
        "tile" => Some(WallpaperFit::Tile),
        "actual" => Some(WallpaperFit::Actual),
        _ => None,
    };
    let (mine, theirs) = value("wallpaper-fit");
    let standard_fit = theirs.as_deref().and_then(fit).unwrap_or_default();
    theme.wallpaper_fit = match mine {
        Some((v, line)) => fit(&v).unwrap_or_else(|| {
            notes.push(Note { line, text: format!("wallpaper-fit is fill, whole, stretch, tile or actual (not \u{201c}{v}\u{201d}).") });
            standard_fit
        }),
        None => standard_fit,
    };
    let (mine, theirs) = value("wallpaper-position");
    let standard_at = theirs.as_deref().and_then(wallpaper_position).unwrap_or((None, None));
    let (across, down) = match mine {
        Some((v, line)) => wallpaper_position(&v).unwrap_or_else(|| {
            notes.push(Note { line, text: format!("wallpaper-position is left, middle or right, then top, middle or bottom, or two percentages like 30% 70% (not \u{201c}{v}\u{201d}).") });
            standard_at
        }),
        None => standard_at,
    };
    if let Some(x) = across {
        theme.wallpaper_at = x;
    }
    theme.wallpaper_at_y = down;
    // 0 its usual size; 100 twice as big and -100 half as big, from -9900 (1%) to 500 (6 times).
    if let Some(x) = number("wallpaper-zoom", &mut notes) {
        theme.wallpaper_zoom = if x >= 0.0 { 1.0 + x / 100.0 } else { 1.0 / (1.0 - x / 100.0) };
    }
    theme.wallpaper_size = number("wallpaper-size", &mut notes).map(|x| x / 100.0);
    if let Some(x) = number("wallpaper-blur", &mut notes) {
        theme.wallpaper_blur = x.round() as u32;
    }
    if let Some(x) = number("wallpaper-fade", &mut notes) {
        theme.wallpaper_fade = x / 100.0;
    }
    let (mine, theirs) = value("wallpaper-area");
    let standard_area = theirs.as_deref().and_then(wallpaper_area).unwrap_or_default();
    theme.wallpaper_area = match mine {
        Some((v, line)) => wallpaper_area(&v).unwrap_or_else(|| {
            notes.push(Note { line, text: format!("wallpaper-area is middle, middle-shrinks, window-sized or window (not \u{201c}{v}\u{201d}).") });
            standard_area
        }),
        None => standard_area,
    };
    if let Some(x) = number("wallpaper-panels", &mut notes) {
        theme.wallpaper_panels = x / 100.0;
    }
    {
        use crate::theme::WaveMode;
        let read = |v: &str| match normalize_key(v).as_str() {
            "none" | "off" | "false" => Some(WaveMode::None),
            "still" => Some(WaveMode::Still),
            "moving" | "on" | "true" => Some(WaveMode::Moving),
            _ => None,
        };
        let (mine, theirs) = value("waves");
        let standard = theirs.as_deref().and_then(read).unwrap_or_default();
        theme.waves.mode = match mine {
            Some((v, line)) => read(&v).unwrap_or_else(|| {
                notes.push(Note { line, text: format!("waves is none, still or moving (not \u{201c}{v}\u{201d}).") });
                standard
            }),
            None => standard,
        };
    }
    // Two numbers, across then down; each past -2000 or 2000 is that end.
    let (mine, theirs) = value("wallpaper-offset");
    let standard_offset = theirs.as_deref().and_then(two_numbers).map_or((0.0, 0.0), |(x, y)| (x.clamp(-MAX_OFFSET, MAX_OFFSET), y.clamp(-MAX_OFFSET, MAX_OFFSET)));
    theme.wallpaper_offset = match mine {
        Some((v, line)) => match two_numbers(&v) {
            Some((x, y)) => {
                let kept = (x.clamp(-MAX_OFFSET, MAX_OFFSET), y.clamp(-MAX_OFFSET, MAX_OFFSET));
                if kept != (x, y) {
                    notes.push(Note { line, text: format!("wallpaper-offset goes from -{MAX_OFFSET} to {MAX_OFFSET} each way. Using {} {}.", show(kept.0, None), show(kept.1, None)) });
                }
                kept
            }
            None => {
                notes.push(Note { line, text: format!("wallpaper-offset is two numbers, across then down, like 20 -10 (not \u{201c}{v}\u{201d}).") });
                standard_offset
            }
        },
        None => standard_offset,
    };
    if let Some(x) = number("scrollbar-width", &mut notes) {
        theme.scrollbar_w = x;
    }
    // The older Windows the skin looks like, and its icons (the era's unless it says).
    let era_of = |v: &str| match normalize_key(v).trim_start_matches("windows-").trim_start_matches("win") {
        "none" | "" => Some(Era::None),
        "98" | "95" | "me" => Some(Era::Win98),
        "2000" | "2k" | "classic" => Some(Era::Win2000),
        "xp" => Some(Era::Xp),
        "7" | "vista" | "aero" => Some(Era::Win7),
        _ => None,
    };
    let (mine, theirs) = value("era");
    theme.era = match mine {
        Some((v, line)) => era_of(&v).unwrap_or_else(|| {
            notes.push(Note { line, text: format!("era is none, 98, 2000, xp or 7 (not \u{201c}{v}\u{201d}).") });
            Era::None
        }),
        None => theirs.as_deref().and_then(era_of).unwrap_or_default(),
    };
    let icons_of = |v: &str| match normalize_key(v).as_str() {
        "windows" | "shell" | "today" | "modern" | "none" => Some(IconSet::Windows),
        "classic" | "98" | "2000" => Some(IconSet::Classic),
        "xp" | "luna" => Some(IconSet::Xp),
        "aero" | "7" | "vista" => Some(IconSet::Aero),
        _ => None,
    };
    let by_era = match theme.era {
        Era::None => IconSet::Windows,
        Era::Win98 | Era::Win2000 => IconSet::Classic,
        Era::Xp => IconSet::Xp,
        Era::Win7 => IconSet::Aero,
    };
    let (mine, theirs) = value("icons");
    theme.icons = match mine {
        Some((v, line)) => icons_of(&v).unwrap_or_else(|| {
            notes.push(Note { line, text: format!("icons is windows, classic, xp or aero (not \u{201c}{v}\u{201d}).") });
            by_era
        }),
        None => theirs.as_deref().and_then(icons_of).unwrap_or(by_era),
    };
    let logo_of = |v: &str| match v.trim().to_ascii_lowercase().replace([' ', '-', '_'], "").as_str() {
        "box" | "inabox" => Some(crate::settings::LogoStyle::Box),
        "chrome" | "chromeletters" => Some(crate::settings::LogoStyle::Chrome),
        "caps" | "glint" => Some(crate::settings::LogoStyle::Caps),
        "none" | "no" | "off" => Some(crate::settings::LogoStyle::None),
        _ => None,
    };
    // Only the skin's own line counts: the built-in skins hide the logo, and a skin of the
    // person's that doesn't say still follows the "Logo" setting.
    theme.logo_own = match own.get("logo-style").cloned() {
        Some((v, line)) => logo_of(&v).or_else(|| {
            notes.push(Note { line, text: format!("logo-style is box, chrome, caps or none (not \u{201c}{v}\u{201d}).") });
            None
        }),
        None => None,
    };
    if let Some(own) = theme.logo_own {
        theme.logo_style = own;
    }
    theme.parts = parts::read(&own, &base, &mut notes);
    if theme.era.old() {
        theme.parts.old_menus();
    }
    let (mine, theirs) = value("title-font");
    theme.title_font = font_list(&mine.map(|(v, _)| v).or(theirs).unwrap_or_default());

    let text_of = |key: &str, max: usize| own.get(key).map(|(v, _)| take_letters(v.trim(), max).trim().to_string()).filter(|v| !v.is_empty());
    let name = text_of("name", MAX_NAME).unwrap_or_else(|| fallback_name.chars().take(MAX_NAME).collect());
    let description = text_of("description", MAX_DESCRIPTION).unwrap_or_default();
    let twin = text_of("twin", MAX_NAME).unwrap_or_default();
    notes.sort_by_key(|n| n.line);
    notes.dedup();
    Parsed { theme, name, description, twin, notes }
}

/// The word a skin's `logo-text` puts in the logo's box: at most MAX_LOGO_TEXT letters. GLINT for
/// nothing.
pub fn logo_word(written: &str) -> String {
    let word = take_letters(written.trim(), MAX_LOGO_TEXT);
    let word = word.trim_end();
    if word.is_empty() {
        DEFAULT_LOGO_TEXT.to_string()
    } else {
        word.to_string()
    }
}

/// The first `max` letters of `s`, a letter being what shows as one: a letter with its accents
/// typed after it, an emoji with its skin tone, joined people (a family), a flag, a keycap. So a
/// cut never splits one into a broken box or a stray accent.
pub fn take_letters(s: &str, max: usize) -> String {
    let joins = |c: char| {
        let n = c as u32;
        matches!(n,
            0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F // accents
            | 0xFE00..=0xFE0F | 0xE0100..=0xE01EF // variation selectors
            | 0x1F3FB..=0x1F3FF // skin tones
            | 0xE0020..=0xE007F // tags (flags of regions)
            | 0x200D // the joiner itself
        )
    };
    let regional = |c: char| (0x1F1E6..=0x1F1FF).contains(&(c as u32));
    let mut out = String::new();
    let mut letters = 0;
    let mut after_joiner = false;
    // Regional indicators in the letter being read (two make one flag).
    let mut flag_half = false;
    for c in s.chars() {
        let continues = !out.is_empty() && (joins(c) || after_joiner || (regional(c) && flag_half));
        if !continues {
            if letters == max {
                break;
            }
            letters += 1;
            flag_half = regional(c);
        } else if regional(c) {
            flag_half = false;
        }
        after_joiner = c == '\u{200D}';
        out.push(c);
    }
    out
}

/// DIPs in a point (9 pt = 12 DIPs).
const PT: f32 = 96.0 / 72.0;

/// A size as the skin would write it (in points for font sizes).
fn show(x: f32, pt: Option<f32>) -> String {
    match pt {
        Some(p) => format!("{}pt", (x / p * 2.0).round() / 2.0),
        None => format!("{}", (x * 10.0).round() / 10.0),
    }
}

/// How far `wallpaper-offset` moves a wallpaper at most, each way (DIPs).
const MAX_OFFSET: f32 = 2000.0;

/// Two numbers ("20 -10", "20px, -10px"); None for anything else.
fn two_numbers(v: &str) -> Option<(f32, f32)> {
    let words: Vec<&str> = v.split([' ', ',']).filter(|w| !w.is_empty()).collect();
    match words.as_slice() {
        [x, y] => Some((parse_number(x, None)?, parse_number(y, None)?)),
        _ => None,
    }
}

/// Where a wallpaper sits, from `wallpaper-position`: across (0 its left, 1 its right) and up and
/// down (0 its top, 1 its bottom), each None when it isn't said. "right", "left bottom", "middle
/// top"...: across, then up and down - or the other way round ("top right" is "right top"). Or
/// two percentages, across then down ("30% 70%": 0% the left or top, 100% the right or bottom).
/// None when it isn't understood (a word it doesn't know, more than two, two the same way, or a
/// percentage past 0% to 100%).
fn wallpaper_position(v: &str) -> Option<(Option<f32>, Option<f32>)> {
    let words: Vec<String> = v.to_ascii_lowercase().split([' ', ',']).filter(|w| !w.is_empty()).map(str::to_string).collect();
    if words.len() > 2 {
        return None;
    }
    if words.iter().any(|w| w.ends_with('%')) {
        let part = |w: &str| w.strip_suffix('%')?.trim().parse::<f32>().ok().filter(|x| (0.0..=100.0).contains(x)).map(|x| x / 100.0);
        return match words.as_slice() {
            [x, y] => Some((Some(part(x)?), Some(part(y)?))),
            _ => None,
        };
    }
    let (mut across, mut down, mut either) = (None, None, 0);
    for w in &words {
        match w.as_str() {
            "left" | "right" if across.is_none() => across = Some(if w == "left" { 0.0 } else { 1.0 }),
            "top" | "bottom" if down.is_none() => down = Some(if w == "top" { 0.0 } else { 1.0 }),
            "middle" | "center" | "centre" => either += 1,
            _ => return None,
        }
    }
    // "middle" is whichever way isn't said yet (across first: "middle" alone is the middle across).
    if either > 0 && across.is_none() {
        across = Some(0.5);
        either -= 1;
    }
    if either > 0 && down.is_none() {
        down = Some(0.5);
    }
    Some((across, down))
}

fn parse_shape(v: &str) -> Option<Shape> {
    match normalize_key(v).as_str() {
        "slanted" | "slant" | "slanted-buttons" | "angled" => Some(Shape::Slanted),
        "straight" | "square" | "rect" | "flat" | "none" => Some(Shape::Straight),
        "rounded" | "round" => Some(Shape::Rounded),
        _ => None,
    }
}

/// Dark unless the background the skin gives is light (only when it doesn't say). A gradient
/// counts by its first colour.
fn guess_dark(own: &HashMap<String, (String, usize)>) -> bool {
    let first = |v: &str| {
        let part = split_commas(without_css_wrapper(v))[0].trim().to_string();
        // Without its position ("#f4f7fb 0%").
        let colour = match part.rsplit_once(char::is_whitespace) {
            Some((c, pct)) if pct.ends_with('%') => c.trim().to_string(),
            _ => part,
        };
        parse_hex(&colour).or_else(|| parse_rgb(&colour))
    };
    own.get("background").and_then(|(v, _)| first(v)).is_none_or(|c| c.lightness() < 0.5)
}

/// How the note about a wallpaper that isn't there starts.
const WALLPAPER_MISSING: &str = "Can't find the wallpaper";

/// A wallpaper's full path: a bare file name is looked for next to the skin (in `dir`, its file's
/// folder), then in the skins folder.
/// A `wallpaper-area` word.
pub(crate) fn wallpaper_area(v: &str) -> Option<WallpaperArea> {
    match normalize_word(v).as_str() {
        "middle" => Some(WallpaperArea::Middle),
        "middle-shrinks" => Some(WallpaperArea::Shrinks),
        "window-sized" => Some(WallpaperArea::WindowSized),
        "window" => Some(WallpaperArea::Window),
        _ => None,
    }
}

fn wallpaper_path(v: &str, dir: Option<&Path>) -> String {
    wallpaper_path_in(v, dir, &folder())
}

/// Where the skins' bare wallpaper names were found: the skin is read again at every change in the
/// skin editor (each slider step), and looking on disk each time would make it stutter on a slow
/// USB stick or network share. Forgotten when anything in the skins folder changes
/// ([`Library::refresh`]).
static WALLPAPERS_FOUND: Mutex<Option<HashMap<(String, Option<PathBuf>, PathBuf), String>>> = Mutex::new(None);

/// Forgets where wallpapers were found (the skins folder changed).
fn forget_wallpapers_found() {
    *WALLPAPERS_FOUND.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

/// [`wallpaper_path`] with the skins folder being `skins`.
fn wallpaper_path_in(v: &str, dir: Option<&Path>, skins: &Path) -> String {
    if v.is_empty() {
        return String::new();
    }
    let p = std::path::Path::new(v);
    if p.is_absolute() || v.starts_with('\\') {
        return v.to_string();
    }
    let key = (v.to_lowercase(), dir.map(Path::to_path_buf), skins.to_path_buf());
    if let Some(found) = WALLPAPERS_FOUND.lock().unwrap_or_else(PoisonError::into_inner).as_ref().and_then(|m| m.get(&key)) {
        return found.clone();
    }
    let found = look_for_wallpaper(v, dir, skins);
    let mut cache = WALLPAPERS_FOUND.lock().unwrap_or_else(PoisonError::into_inner);
    let map = cache.get_or_insert_with(HashMap::new);
    if map.len() >= 256 {
        map.clear();
    }
    map.insert(key, found.clone());
    found
}

/// The disk lookup of [`wallpaper_path_in`] for a bare name.
fn look_for_wallpaper(v: &str, dir: Option<&Path>, skins: &Path) -> String {
    // Next to the skin: another skin's folder may have a picture of the same name.
    if let Some(next_to) = dir.map(|d| d.join(v)).filter(|p| p.is_file()) {
        return next_to.to_string_lossy().into_owned();
    }
    // Else in the skins folder itself, or in one of its folders (a skin kept in a folder of its
    // own, with its pictures).
    let here = skins.join(v);
    if here.is_file() {
        return here.to_string_lossy().into_owned();
    }
    let inside = std::fs::read_dir(skins).into_iter().flatten().flatten().filter(|i| i.file_type().is_ok_and(|t| t.is_dir())).map(|i| i.path().join(v)).find(|p| p.is_file());
    inside.unwrap_or(here).to_string_lossy().into_owned()
}

/// A list of fonts tidied: "\"A\", 'B',C" is "A, B, C" (at most MAX_FONTS, each name at most
/// MAX_FONT_NAME characters: every one is looked up when the skin is applied).
fn font_list(v: &str) -> String {
    v.split(',')
        .map(|f| f.trim().trim_matches(['"', '\'']).trim())
        .filter(|f| !f.is_empty() && f.chars().count() <= MAX_FONT_NAME)
        .take(MAX_FONTS)
        .collect::<Vec<_>>()
        .join(", ")
}

/// A skin's font list: at most this many fonts, each name at most this long.
const MAX_FONTS: usize = 8;
const MAX_FONT_NAME: usize = 64;
/// A skin's name and description are cut at this many characters (they show in lists and menus).
const MAX_NAME: usize = 80;
const MAX_DESCRIPTION: usize = 400;

/// The theme of a built-in skin (read once, then kept).
pub fn built_in_theme(id: &str) -> Theme {
    static THEMES: OnceLock<Vec<(&'static str, Theme)>> = OnceLock::new();
    let all = THEMES.get_or_init(|| BUILT_IN.iter().map(|(id, text)| (*id, parse(text, id).theme)).collect());
    all.iter().find(|(i, _)| *i == id).or_else(|| all.first()).map(|(_, t)| t.clone()).unwrap_or_else(|| parse("", DEFAULT).theme)
}

/// Every colour in [`COLOURS`], in that order, as the skin with `text` makes it (as `parse` does:
/// names followed, what it leaves out from its base skin or from [`DERIVED`]). With each, what it
/// is written as when that is another colour's name ("accent", "accent 16%"), else None. For the
/// skin editor, which shows every colour, including those that follow another one.
pub fn colours_of(text: &str) -> Vec<(Paint, Option<String>)> {
    let mut notes = Vec::new();
    let mut own: HashMap<String, (String, usize)> = HashMap::new();
    for l in read_lines(text, &mut notes) {
        if known_key(&l.key) {
            own.insert(l.key, (l.value, l.number));
        }
    }
    let dark = own.get("dark").and_then(|(v, _)| yes_no(v)).unwrap_or_else(|| guess_dark(&own));
    let base_text = base_text(dark);
    let base: HashMap<String, String> = read_lines(base_text, &mut Vec::new()).into_iter().map(|l| (l.key, l.value)).collect();
    let written: Vec<Option<String>> = COLOURS
        .iter()
        .map(|(key, _)| {
            let v = own.get(*key).map(|(v, _)| v.clone()).or_else(|| base.get(*key).cloned()).or_else(|| DERIVED.iter().find(|(k, _)| k == key).map(|(_, v)| v.to_string()))?;
            let v = v.trim();
            // One name, maybe at a strength: "accent", "accent 16%".
            let name = match v.rsplit_once(char::is_whitespace) {
                Some((name, pct)) if pct.ends_with('%') && !v.contains(',') => name.trim(),
                _ => v,
            };
            let name = normalize_key(name);
            (name != *key && COLOURS.iter().any(|(k, _)| *k == name)).then(|| v.to_lowercase())
        })
        .collect();
    let mut r = Resolver { base, own, done: HashMap::new(), busy: HashSet::new(), notes: &mut notes };
    COLOURS.iter().zip(written).map(|((key, _), w)| (r.colour(key).unwrap_or(Paint::Flat(Color::hex(0x808080))), w)).collect()
}

// ---------------------------------------------------------------- changing a skin's text

/// The value of `key` in a skin's text (the line that wins, as written), if it sets it.
pub fn value_in(text: &str, key: &str) -> Option<String> {
    let key = normalize_key(key);
    read_lines(text, &mut Vec::new()).into_iter().rev().find(|l| l.key == key).map(|l| l.value)
}

/// `text` with `key` set to `value`. The line that sets it is changed in place (its note and every
/// other line stay as they are); a skin that doesn't set it yet gets a new line at the end.
pub fn with_value(text: &str, key: &str, value: &str) -> String {
    let key = normalize_key(key);
    let value = quoted(value);
    let mut lines: Vec<String> = text.trim_start_matches('\u{feff}').lines().map(str::to_string).collect();
    let target = lines.iter().rposition(|l| without_note(l).and_then(split_line).is_some_and(|(k, _)| normalize_key(k) == key));
    let new_line = |old: &str| {
        let indent: String = old.chars().take_while(|c| c.is_whitespace()).collect();
        // The note at the end, with the spaces before it.
        let note = note_start(old).map(|i| old[old[..i].trim_end().len()..].to_string()).unwrap_or_default();
        format!("{indent}{key}: {value}{note}")
    };
    match target {
        Some(i) => lines[i] = new_line(&lines[i]),
        None => {
            while lines.last().is_some_and(|l| l.trim().is_empty()) {
                lines.pop();
            }
            lines.push(format!("{key}: {value}"));
        }
    }
    let mut out = lines.join("\r\n");
    out.push_str("\r\n");
    out
}

/// `text` without the lines that set `key` (every other line stays as it is).
pub fn without_value(text: &str, key: &str) -> String {
    let key = normalize_key(key);
    let lines: Vec<&str> =
        text.trim_start_matches('\u{feff}').lines().filter(|l| without_note(l).and_then(split_line).is_none_or(|(k, _)| normalize_key(k) != key)).collect();
    let mut out = lines.join("\r\n");
    out.push_str("\r\n");
    out
}

/// The text of a new skin called `name`, made from `from` (another skin's text): its opening notes
/// are replaced by the line every skin starts with, and its description says where it came from.
pub fn copy_text(from: &str, name: &str, came_from: &str) -> String {
    let body: Vec<&str> = from.trim_start_matches('\u{feff}').lines().skip_while(|l| l.trim().is_empty() || l.trim_start().starts_with("//")).collect();
    // The same first line as every built-in skin (where it came from is in its description).
    let header = format!("{HEADER}\r\n\r\n");
    // A copy is a skin of its own: the original's other half isn't the copy's.
    let body: Vec<&str> = body.into_iter().filter(|l| without_note(l).and_then(split_line).is_none_or(|(k, _)| normalize_key(k) != "twin")).collect();
    let text = format!("{header}{}\r\n", body.join("\r\n"));
    let text = with_value(&text, "name", name);
    // (The line about the skin it came from would say the wrong thing now.)
    with_value(&text, "description", &format!("Made from {came_from}"))
}

// ---------------------------------------------------------------- the list of skins

/// One skin in the list: built in, or a file of the person's.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub description: String,
    pub dark: bool,
    /// Its light or dark other half as its `twin` line names it ("" for none).
    pub twin: String,
    pub text: String,
    /// The file (a person's own skin); None for a built-in one.
    pub file: Option<PathBuf>,
}

impl Entry {
    fn new(id: String, text: String, file: Option<PathBuf>, fallback_name: &str) -> Entry {
        let p = parse(&text, fallback_name);
        Entry { id, name: p.name, description: p.description, dark: p.theme.dark, twin: p.twin, text, file }
    }

    pub fn built_in(&self) -> bool {
        self.file.is_none()
    }
}

/// The skins folder (in the config folder in use now).
pub fn folder() -> PathBuf {
    settings::config_now().join(FOLDER)
}

/// A skin id as settings.json has it, with "" meaning the default skin.
pub fn id_or_default(id: &str) -> String {
    let t = id.trim();
    if t.is_empty() {
        DEFAULT.to_string()
    } else if let Some((_, dark)) = RETIRED.iter().find(|(r, _)| *r == t) {
        (if *dark { DEFAULT } else { DEFAULT_LIGHT }).to_string()
    } else {
        t.to_string()
    }
}

/// A skin's name as twins are paired by it: its spaces tidied (two in a row are one), in small
/// letters of any kind ("Élan" and "élan (Light)" pair up).
fn pair_key(name: &str) -> String {
    name.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// The [`pair_key`] of the light (`dark` false) or dark version of the skin called `name`.
fn twin_name(name: &str, dark: bool) -> String {
    let key = pair_key(name);
    let base = base_name(&key);
    if dark { base.to_string() } else { format!("{base} (light)") }
}

/// The name a light version has: "X (Light)" for "X".
fn base_name(name: &str) -> &str {
    let t = name.trim();
    match t.len().checked_sub(" (light)".len()) {
        Some(cut) if t.is_char_boundary(cut) && t[cut..].eq_ignore_ascii_case(" (light)") => t[..cut].trim_end(),
        _ => t,
    }
}

/// Every skin there is: the built-in ones, then the person's own (as last read from the folder,
/// with the skin editor's changes that aren't on disk yet).
pub struct Library {
    entries: Vec<Entry>,
    /// Bumped whenever the list or a skin's text changes (the Settings window and the skin editor
    /// lay themselves out again).
    pub generation: u64,
    /// Edited, not handed to the file worker yet (the skin editor's save comes a moment later):
    /// their text in memory wins over a listing.
    dirty: HashSet<String>,
    /// File jobs asked for and finished. A listing read while one was waiting may be out of date: it
    /// is dropped, and the folder is listed again once the worker is done.
    ops_queued: u64,
    ops_done: u64,
    list_again: bool,
    /// The listing asked for last: its number, and how many file jobs had been queued then.
    asked: u64,
    asked_at_ops: (u64, u64),
    hwnd: isize,
    watch: Option<Watch>,
    /// Hidden in the background: nothing is watched.
    paused: bool,
    /// What the file worker said last, for the skin editor.
    said: Option<Result<String, String>>,
    /// The file name (lower case, without .glint) of every skin file the last listing saw - also
    /// those it left out (too big, too many): a new or renamed skin never takes one of their names.
    stems: HashSet<String>,
}

/// Results of background work, for the window to take (the listing; file jobs' outcomes).
static LISTED: Mutex<Option<(u64, Listing)>> = Mutex::new(None);
static WRITTEN: Mutex<Vec<Result<String, String>>> = Mutex::new(Vec::new());
/// Files the worker wouldn't write over (a skin file Glint didn't know was there), for the library
/// to move its skin away from (`take_written`), with the skin's own file when it was a rename.
static REFUSED: Mutex<Vec<(PathBuf, Option<PathBuf>)>> = Mutex::new(Vec::new());
/// Skin files the worker couldn't write (read-only, a full disk): their skins keep the
/// skin editor's text as not saved, so a listing of the folder doesn't put the old file's text back.
static UNWRITTEN: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
/// Every such file, lower case, for as long as Glint runs: a later save to one is refused too, until
/// Glint itself makes or renames a file there.
static NOT_OURS: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// A skin file the worker was to delete is still there (the person said no at Windows' question,
/// or Windows couldn't): the folder is listed again, so the skin is back in the list.
static KEPT: AtomicBool = AtomicBool::new(false);

impl Library {
    /// The built-in skins only (a person's own are added by `read_now` or a listing).
    pub fn new() -> Library {
        let entries = BUILT_IN.iter().map(|(id, text)| Entry::new(id.to_string(), text.to_string(), None, id)).collect();
        Library {
            entries,
            generation: 1,
            dirty: HashSet::new(),
            ops_queued: 0,
            ops_done: 0,
            list_again: false,
            asked: 0,
            asked_at_ops: (0, 0),
            hwnd: 0,
            watch: None,
            paused: false,
            said: None,
            stems: HashSet::new(),
        }
    }

    /// The name the lists show for `e`: its name - with its file's name after it when another skin
    /// has the same name ("My skin 2 (copy.glint)"), so the two can be told apart.
    pub fn shown_name(&self, e: &Entry) -> String {
        let twin = self.entries.iter().any(|o| o.id != e.id && o.name.trim().to_lowercase() == e.name.trim().to_lowercase());
        match e.file.as_ref().and_then(|f| f.file_name()) {
            Some(file) if twin => format!("{} ({})", e.name, file.to_string_lossy()),
            _ => e.name.clone(),
        }
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The skin with id `id` (capitals don't matter, as in file names). A skin in a folder of its
    /// own is also found by the id Glint 1 gave it, "file:" and its file's name without the folder
    /// ("file:dark" for Pack\dark.glint) - the first such, as Glint 1 gave that id to the first.
    pub fn find(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| same_text(&e.id, id)).or_else(|| {
            let stem = id.get(FILE_PREFIX.len()..).filter(|s| id[..FILE_PREFIX.len()].eq_ignore_ascii_case(FILE_PREFIX) && !s.contains('\\'))?;
            self.entries
                .iter()
                .filter(|e| pack_of(&e.id).is_some() && stem_of(&e.id).is_some_and(|s| same_text(s, stem)))
                .min_by_key(|e| pack_of(&e.id).map(str::to_lowercase))
        })
    }

    /// Ids and names, built-in first.
    #[cfg(test)]
    pub fn names(&self) -> Vec<(String, String)> {
        self.entries.iter().map(|e| (e.id.clone(), e.name.clone())).collect()
    }

    /// At start, when the skin in use is one of the person's own: reads the folder now (it is
    /// needed for the first frame, and its light or dark version may be another file).
    pub fn read_now(&mut self, id: &str) {
        if id.starts_with(FILE_PREFIX) {
            let listing = read_folder(&folder());
            self.stems = listing.stems;
            self.take_own(listing.own);
        }
    }

    /// For tests: one of the person's skins, as if it had been listed.
    #[cfg(test)]
    pub fn add_for_tests(&mut self, id: &str, text: &str) {
        let mut own: Vec<Entry> = self.entries.iter().filter(|e| !e.built_in()).cloned().collect();
        own.push(Entry::new(id.to_string(), text.to_string(), Some(PathBuf::from(format!("C:\\skins\\{id}.glint"))), id));
        self.take_own(own);
    }

    /// The person's own skins from a listing, keeping what the skin editor changed but hasn't saved.
    fn take_own(&mut self, listed: Vec<Entry>) {
        let mut own: Vec<Entry> = listed.into_iter().filter(|e| !self.dirty.contains(&e.id)).collect();
        for e in self.entries.iter().filter(|e| !e.built_in() && self.dirty.contains(&e.id)) {
            own.push(e.clone());
        }
        own.sort_by_key(|e| e.name.to_lowercase());
        let mut entries: Vec<Entry> = self.entries.iter().filter(|e| e.built_in()).cloned().collect();
        entries.extend(own);
        if entries != self.entries {
            self.entries = entries;
            self.generation += 1;
        }
    }

    /// The id of `id`'s light (`dark` false) or dark version: the skin its `twin` line names (by id
    /// or by name), or one whose `twin` line names it; else the skin of the same kind (built in, or
    /// the person's) called the same with or without " (Light)". `id` itself when there's none.
    pub fn twin(&self, id: &str, dark: bool) -> String {
        let Some(e) = self.find(id) else { return id.to_string() };
        if e.dark == dark {
            return e.id.clone();
        }
        let named = |o: &Entry, by: &str| !by.is_empty() && (self.find(by).is_some_and(|f| f.id == o.id) || same_text(o.name.trim(), by));
        if let Some(o) = self.entries.iter().find(|o| o.dark == dark && named(o, &e.twin)) {
            return o.id.clone();
        }
        // Its other half by name ("X" and "X (Light)") comes before another skin whose `twin` line
        // names it: a skin of the person's can't take NVIDIA's light side from NVIDIA (Light).
        let want = twin_name(&e.name, dark);
        if let Some(o) = self.entries.iter().find(|o| o.built_in() == e.built_in() && o.dark == dark && pair_key(&o.name) == want) {
            return o.id.clone();
        }
        self.entries.iter().find(|o| o.dark == dark && named(e, &o.twin)).map_or_else(|| e.id.clone(), |o| o.id.clone())
    }

    /// The look of skin `id`; a skin that isn't there (its file was deleted) looks like Lilac,
    /// light or dark as `dark` says.
    pub fn theme(&self, id: &str, dark: bool) -> Theme {
        match self.find(id) {
            Some(e) if e.built_in() => built_in_theme(&e.id),
            Some(e) => parse_in(&e.text, &e.name, e.file.as_deref().and_then(Path::parent)).theme,
            None => built_in_theme(if dark { DEFAULT } else { DEFAULT_LIGHT }),
        }
    }

    /// The notes about skin `id`'s text (for the skin editor). Read as [`Library::theme`] reads it,
    /// so a wallpaper next to the skin's file is found.
    pub fn notes(&self, id: &str) -> Vec<Note> {
        self.find(id).map(|e| parse_in(&e.text, &e.name, e.file.as_deref().and_then(Path::parent)).notes).unwrap_or_default()
    }

    // ------------------------------------------------------------ the person's own, changed

    /// A free name for a new skin, starting from `wanted` ("My skin", "My skin 2"...), whose file
    /// name is free too. A long name is cut to make room for its number: a file name keeps only
    /// MAX_STEM characters, so "... 2", "... 3" cut there would all be the same file.
    pub fn free_name(&self, wanted: &str) -> String {
        self.free_name_besides(wanted, &[])
    }

    /// [`Library::free_name`], keeping clear of the names in `also` too (skins about to be added).
    fn free_name_besides(&self, wanted: &str, also: &[String]) -> String {
        let wanted = wanted.trim();
        let wanted = if wanted.is_empty() { "My skin" } else { wanted };
        let taken = |name: &str| {
            let id = id_for(name);
            self.entries.iter().any(|e| same_text(e.name.trim(), name) || same_text(&e.id, &id))
                || self.stems.contains(&file_stem(name).to_lowercase())
                || also.iter().any(|a| same_text(a.trim(), name) || same_text(&id_for(a), &id))
        };
        if !taken(wanted) {
            return wanted.to_string();
        }
        let numbered = |n: usize| {
            let room = MAX_STEM.saturating_sub(n.to_string().len() + 1);
            format!("{} {n}", wanted.chars().take(room).collect::<String>().trim_end())
        };
        (2..).map(numbered).find(|n| !taken(n)).unwrap_or_else(|| wanted.to_string())
    }

    /// Adds a skin of the person's with this text (called `name`, a free one) and saves it.
    /// Returns its id.
    pub fn add(&mut self, name: &str, text: &str) -> String {
        self.add_in(&folder(), None, name, text)
    }

    /// A copy of skin `from` (DUPLICATE), called `name` (a free one): next to it, in its folder
    /// when it has one of its own, so a picture it names by file name is still its picture (not
    /// another folder's of the same name). Returns its id.
    pub fn add_copy_of(&mut self, from: &str, name: &str, text: &str) -> String {
        let place = self.find(from).filter(|e| !e.built_in()).and_then(|e| {
            let pack = pack_of(&e.id)?.to_string();
            Some((e.file.as_deref()?.parent()?.to_path_buf(), pack))
        });
        match place {
            Some((dir, pack)) => self.add_in(&dir, Some(&pack), name, text),
            None => self.add(name, text),
        }
    }

    /// [`Library::add`], its file in `dir`: the skins folder (`pack` None), or its folder `pack`.
    fn add_in(&mut self, dir: &Path, pack: Option<&str>, name: &str, text: &str) -> String {
        let id = id_in(pack, &file_stem(name));
        let file = dir.join(format!("{}.{EXTENSION}", file_stem(name)));
        let entry = Entry::new(id.clone(), text.to_string(), Some(file.clone()), name);
        let at = self.entries.iter().position(|e| !e.built_in() && e.name.to_lowercase() > entry.name.to_lowercase()).unwrap_or(self.entries.len());
        self.entries.insert(at, entry);
        self.generation += 1;
        self.stems.insert(file_stem(name).to_lowercase());
        // Written as a new file: if one of that name turned up meanwhile, it isn't replaced.
        if let Some(e) = self.entries.iter().find(|e| e.id == id) {
            let job = FileJob::Write { file, text: e.text.clone(), name: e.name.clone(), new: true };
            self.queue(job);
        }
        id
    }

    /// A new text for one of the person's skins (saved a moment later with `save`).
    pub fn set_text(&mut self, id: &str, text: &str) {
        let Some(e) = self.entries.iter_mut().find(|e| e.id == id && !e.built_in()) else { return };
        if e.text == text {
            return;
        }
        let p = parse(text, &e.name);
        e.text = text.to_string();
        e.name = p.name;
        e.description = p.description;
        e.dark = p.theme.dark;
        e.twin = p.twin;
        self.dirty.insert(id.to_string());
        self.generation += 1;
    }

    /// Whether the skin editor has changes to this skin that aren't saved yet.
    pub fn unsaved(&self, id: &str) -> bool {
        self.dirty.contains(id)
    }

    /// Writes one of the person's skins to its file (on the file worker).
    pub fn save(&mut self, id: &str) {
        self.dirty.remove(id);
        let Some(e) = self.entries.iter().find(|e| e.id == id) else { return };
        let Some(file) = e.file.clone() else { return };
        self.queue(FileJob::Write { file, text: e.text.clone(), name: e.name.clone(), new: false });
    }

    /// Saves everything not saved yet (the skin editor closing).
    pub fn save_all(&mut self) {
        for id in self.dirty.clone() {
            self.save(&id);
        }
    }

    /// Renames one of the person's skins: its name in the text and its file. Returns the new id.
    pub fn rename(&mut self, id: &str, new_name: &str) -> Option<String> {
        let new_name = new_name.trim();
        let at = self.entries.iter().position(|e| e.id == id && !e.built_in())?;
        if new_name.is_empty() || self.entries[at].name == new_name {
            return None;
        }
        let new_id = id_in(pack_of(id), &file_stem(new_name));
        let old_file = self.entries[at].file.clone()?;
        if !self.free_for(at, new_name) {
            return None; // the skin editor picks free names, and says so
        }
        // (In the folder it's in: a skin in a folder of its own stays next to its pictures.)
        let new_file = old_file.with_file_name(format!("{}.{EXTENSION}", file_stem(new_name)));
        let old_name = self.entries[at].name.clone();
        let was_dark = self.entries[at].dark;
        // Its other half before the rename (light or dark), to keep the pair.
        let partner = Some(self.twin(id, !was_dark)).filter(|t| t != id);
        let mut text = with_value(&self.entries[at].text, "name", new_name);
        // Called "X (Light)", it's X's light version: a dark copy renamed so (as Ctrl+Shift+L's
        // hint says to make one) says it's light, or it stays dark and never pairs up with X.
        let light_name = base_name(new_name) != new_name;
        if light_name && self.entries[at].dark {
            text = with_value(&text, "dark", "false");
        }
        self.dirty.remove(id);
        let e = &mut self.entries[at];
        if light_name {
            e.dark = false;
        }
        e.text = text.clone();
        e.name = new_name.to_string();
        e.id = new_id.clone();
        e.file = Some(new_file.clone());
        // Built-in ones first in their own order, then the person's by name.
        self.entries.sort_by_key(|e| (!e.built_in(), BUILT_IN.iter().position(|(b, _)| *b == e.id).unwrap_or(0), e.name.to_lowercase()));
        // It was one half of a light/dark pair (and still is light or dark as before): the two
        // name each other now, so the new name doesn't split them.
        if let Some(partner) = partner.filter(|_| !light_name || !was_dark) {
            if self.twin(&new_id, !was_dark) != partner {
                let partner_name = self.find(&partner).map(|p| p.name.clone()).unwrap_or_default();
                text = with_value(&text, "twin", &partner_name);
                if let Some(e) = self.entries.iter_mut().find(|e| e.id == new_id) {
                    e.text = text.clone();
                    e.twin = partner_name;
                }
            }
            // The other half's `twin` line named the old name or id: it names the new one.
            let stale = self.find(&partner).filter(|p| !p.built_in() && (same_text(p.twin.trim(), &old_name) || same_text(p.twin.trim(), id))).map(|p| p.id.clone());
            if let Some(pid) = stale {
                if let Some(p) = self.entries.iter_mut().find(|e| e.id == pid) {
                    p.text = with_value(&p.text, "twin", new_name);
                    p.twin = new_name.to_string();
                }
                self.save(&pid);
            }
        }
        self.generation += 1;
        self.stems.insert(file_stem(new_name).to_lowercase());
        // One job: the file is renamed and written - or, when the new name turned out to be taken,
        // left as it was (nothing is written over the other file).
        self.queue(FileJob::Rename { from: old_file, to: new_file, text, name: new_name.to_string() });
        Some(new_id)
    }

    /// Whether the skin at `at` may be called `new_name`: no other skin has that file name (a change
    /// of capitals only is fine), nor a file the listing left out.
    fn free_for(&self, at: usize, new_name: &str) -> bool {
        let stem = file_stem(new_name);
        let new_id = id_in(pack_of(&self.entries[at].id), &stem);
        let same_stem = self.entries[at].file.as_ref().and_then(|f| f.file_stem()).is_some_and(|s| same_text(&s.to_string_lossy(), &stem));
        let other = self.entries.iter().enumerate().any(|(i, e)| i != at && same_text(&e.id, &new_id));
        !other && (same_stem || !self.stems.contains(&stem.to_lowercase()))
    }

    /// Whether one of the person's skins, `id`, may be called `new_name`: no other skin is called
    /// that, and its file name is free ([`Library::rename`]'s check). A change of capitals only is
    /// fine.
    pub fn may_rename(&self, id: &str, new_name: &str) -> bool {
        let new_name = new_name.trim();
        let Some(at) = self.entries.iter().position(|e| e.id == id && !e.built_in()) else { return false };
        let named = self.entries.iter().enumerate().any(|(i, e)| i != at && same_text(e.name.trim(), new_name));
        !named && self.free_for(at, new_name)
    }

    /// Whether deleting skin `id` puts its file in the Recycle Bin. A USB stick or a network drive
    /// has none: there the file is deleted for good.
    pub fn recycles(&self, id: &str) -> bool {
        self.find(id).and_then(|e| e.file.as_ref()).is_some_and(|f| fileops::has_recycle_bin(&f.to_string_lossy()))
    }

    /// Deletes one of the person's skins: its file goes to the Recycle Bin. Returns whether it does
    /// (`recycles`): false where there's none, the file being deleted for good.
    pub fn delete(&mut self, id: &str) -> bool {
        let recycled = self.recycles(id);
        let Some(at) = self.entries.iter().position(|e| e.id == id && !e.built_in()) else { return false };
        let e = self.entries.remove(at);
        self.dirty.remove(id);
        self.generation += 1;
        if let Some(file) = e.file {
            self.queue(FileJob::Delete { file, name: e.name });
        }
        recycled
    }

    /// Exports a skin's text to `to` (any file the person picked). To a `.zip` it goes with its
    /// picture ([`pack_skin`]), wherever that is.
    pub fn export(&mut self, id: &str, to: PathBuf) {
        if let Some(e) = self.find(id) {
            let (text, name) = (e.text.clone(), e.name.clone());
            if is_zip(&to) {
                let dir = e.file.as_deref().and_then(Path::parent).map(Path::to_path_buf);
                self.queue(FileJob::ExportZip { file: to, text, name, dir, skins: folder() });
            } else {
                self.queue(FileJob::Export { file: to, text, name });
            }
        }
    }

    /// Adds what IMPORT… brought in ([`prepare_import`]): the skin, and its other half when that
    /// came too, each with a free name (a number after it when the name is taken, as for a new
    /// skin), the two naming each other with `twin` when their names don't pair up by themselves.
    /// Returns the skin's id, what to say (what was imported, and what it needs that didn't come),
    /// and whether that is a problem.
    pub fn take_import(&mut self, import: Import) -> (String, String, bool) {
        let pair = import.skins.len() == 2;
        // (Light, dark) when the two are a pair.
        let light_dark = |names: &[String]| if import.skins[0].dark { (names[1].clone(), names[0].clone()) } else { (names[0].clone(), names[1].clone()) };
        let by_name = |(light, dark): (String, String)| {
            pair_key(&light) == twin_name(&dark, false) && pair_key(&dark) == twin_name(&light, true)
        };
        let wanted: Vec<String> = import.skins.iter().map(|s| s.name.clone()).collect();
        let mut names: Vec<String> = Vec::new();
        if pair && import.skins[0].dark != import.skins[1].dark && by_name(light_dark(&wanted)) {
            // "X" and "X (Light)": the dark one's name first, and the light one's from it ("X 2"
            // and "X 2 (Light)" when "X" is taken), so they still pair up by name.
            let (light, dark) = light_dark(&wanted);
            let dark_name = self.free_name(&dark);
            let light_wanted = if dark_name == dark { light } else { format!("{dark_name} (Light)") };
            let light_name = self.free_name_besides(&light_wanted, std::slice::from_ref(&dark_name));
            names = if import.skins[0].dark { vec![dark_name, light_name] } else { vec![light_name, dark_name] };
        } else {
            for w in &wanted {
                let name = self.free_name_besides(w, &names);
                names.push(name);
            }
        }
        let pairs_by_name = pair && import.skins[0].dark != import.skins[1].dark && by_name(light_dark(&names));
        let mut ids = Vec::new();
        for (i, s) in import.skins.iter().enumerate() {
            let name = &names[i];
            let mut text = if *name == s.name && value_in(&s.text, "name").is_some() { s.text.clone() } else { with_value(&s.text, "name", name) };
            if pair {
                // Its other half by the name it has now (with a number, or under a file name the old
                // `twin` line didn't say).
                let other = &names[1 - i];
                let names_it = value_in(&text, "twin").map(|t| t.trim().eq_ignore_ascii_case(other));
                if names_it == Some(false) || (names_it.is_none() && !pairs_by_name) {
                    text = with_value(&text, "twin", other);
                }
            }
            ids.push(self.add_in(&import.dir, import.pack.as_deref(), name, &text));
        }
        let (Some(first), Some(id)) = (import.skins.first(), ids.first().cloned()) else { return (String::new(), "There was no skin to import.".into(), true) };
        let mut said = format!("Imported {}", names[0]);
        if pair {
            said.push_str(&format!(" and {}", names[1]));
        }
        let mut problems = Vec::new();
        for (i, s) in import.skins.iter().enumerate() {
            let whose = |file: &str| if i == 0 { format!("its picture {file}") } else { format!("the picture {file} of {}", names[i]) };
            problems.extend(s.problems.iter().map(|m| match m {
                Missing::NotFound(file) => format!("{} wasn't found", whose(file)),
                Missing::NotCopied(file, why) => format!("copying {} failed ({why})", whose(file)),
            }));
        }
        // An other half its `twin` line names that wasn't next to it - and isn't one of the skins
        // already (a built-in one, or one imported before).
        let twin = import.twin_missing.trim();
        let named = |o: &Entry| o.id.eq_ignore_ascii_case(twin) || o.name.trim().eq_ignore_ascii_case(twin);
        if !twin.is_empty() && !self.entries.iter().any(|o| o.dark != first.dark && named(o)) {
            let version = if first.dark { "light" } else { "dark" };
            problems.push(format!("its {version} version \u{201c}{twin}\u{201d} wasn't found"));
        }
        if !problems.is_empty() {
            said.push_str(&format!(", but {}", problems.join(", and ")));
        }
        // Lines skipped (a picture said to be missing already isn't said again).
        let skipped: usize = ids
            .iter()
            .zip(&import.skins)
            .map(|(id, s)| self.notes(id).iter().filter(|n| s.problems.is_empty() || !n.text.starts_with(WALLPAPER_MISSING)).count())
            .sum();
        if skipped > 0 {
            let lines = if skipped == 1 { "1 line has a mistake".to_string() } else { format!("{skipped} lines have mistakes") };
            said.push_str(&format!(". {lines}: see Show as text"));
        }
        if !said.ends_with(['.', '!', '?']) {
            said.push('.');
        }
        (id, said, !problems.is_empty() || skipped > 0)
    }

    fn queue(&mut self, job: FileJob) {
        self.ops_queued += 1;
        if !queue(self.hwnd, job) {
            // No thread could be made: it's as good as done (and said so).
            self.ops_done += 1;
            WRITTEN.lock().unwrap_or_else(PoisonError::into_inner).push(Err("Failed to save the skin. Try again.".into()));
            post(self.hwnd, EVENT_WRITTEN);
        }
    }

    // ------------------------------------------------------------ the folder

    /// The window exists: watch the folder and list it in the background.
    pub fn window_ready(&mut self, hwnd: HWND) {
        self.hwnd = hwnd.0 as isize;
        self.resume();
    }

    /// Hidden in the background: nothing is watched.
    pub fn pause(&mut self) {
        self.paused = true;
        self.watch = None;
    }

    /// Back from the background (or the window is new): watch the folder again and list it, in case
    /// something changed meanwhile.
    pub fn resume(&mut self) {
        self.paused = false;
        self.watch_folder();
        self.refresh();
    }

    /// What the file worker said last ("Saved My skin.", or a problem), once.
    pub fn take_said(&mut self) -> Option<Result<String, String>> {
        self.said.take()
    }

    /// Watches the folder if it isn't watched (it may not have existed before).
    pub fn watch_folder(&mut self) {
        if self.paused || self.hwnd == 0 || self.watch.as_ref().is_some_and(Watch::alive) {
            return;
        }
        self.watch = Watch::start(folder(), self.hwnd);
    }

    /// Glint's files moved (Settings > About > Portable): the skins folder at the new place is
    /// watched and listed instead.
    pub fn folder_moved(&mut self) {
        self.watch = None;
        self.watch_folder();
        self.refresh();
    }

    /// Lists the folder in the background; the result comes back as WM_APP_SKINS.
    pub fn refresh(&mut self) {
        // Something in the folder changed: bare wallpaper names are looked up on disk again.
        forget_wallpapers_found();
        if self.hwnd == 0 {
            return;
        }
        self.asked += 1;
        self.asked_at_ops = (self.ops_queued, self.ops_done);
        let (n, hwnd, dir) = (self.asked, self.hwnd, folder());
        let started = shell::background("skins: list", move || {
            let listing = read_folder(&dir);
            *LISTED.lock().unwrap_or_else(PoisonError::into_inner) = Some((n, listing));
            post(hwnd, EVENT_LISTED);
        });
        if !started {
            log::line("skins: no thread for listing the skins folder");
        }
    }

    /// Takes in a listing (WM_APP_SKINS, EVENT_LISTED). Returns whether anything changed.
    pub fn take_listing(&mut self) -> bool {
        let Some((n, listing)) = LISTED.lock().unwrap_or_else(PoisonError::into_inner).take() else { return false };
        if n != self.asked {
            return false; // an older listing; a newer one is on its way
        }
        // Read while a file job was waiting or running: may be out of date.
        let (queued, done) = self.asked_at_ops;
        if queued != done || self.ops_queued != queued {
            self.list_again = true;
            return false;
        }
        let before = self.generation;
        self.stems = listing.stems;
        self.take_own(listing.own);
        self.generation != before
    }

    /// Takes in what the file worker finished (WM_APP_SKINS, EVENT_WRITTEN): problems to tell, and
    /// skins that moved to a new name (old id, new id) because the file their name needed turned out
    /// to be another one's. The last thing the worker said is kept for the skin editor (`take_said`).
    pub fn take_written(&mut self) -> (Vec<String>, Vec<(String, String)>) {
        let refused: Vec<(PathBuf, Option<PathBuf>)> = std::mem::take(&mut *REFUSED.lock().unwrap_or_else(PoisonError::into_inner));
        let moved = refused.iter().flat_map(|(file, from)| self.move_off(file, from.as_deref())).collect();
        let results: Vec<Result<String, String>> = std::mem::take(&mut *WRITTEN.lock().unwrap_or_else(PoisonError::into_inner));
        // A skin whose file couldn't be written keeps its changes (not saved yet), as on screen.
        for file in std::mem::take(&mut *UNWRITTEN.lock().unwrap_or_else(PoisonError::into_inner)) {
            let key = file.to_string_lossy().to_lowercase();
            if let Some(e) = self.entries.iter().find(|e| e.file.as_ref().is_some_and(|f| f.to_string_lossy().to_lowercase() == key)) {
                self.dirty.insert(e.id.clone());
            }
        }
        let mut problems = Vec::new();
        for r in results {
            self.ops_done += 1;
            match &r {
                Err(e) => problems.push(e.clone()),
                Ok(s) if s.is_empty() => continue,
                Ok(_) => {}
            }
            self.said = Some(r);
        }
        if KEPT.swap(false, Ordering::SeqCst) {
            self.list_again = true;
        }
        if self.ops_done >= self.ops_queued {
            self.ops_done = self.ops_queued;
            // The folder may have been made just now.
            self.watch_folder();
            if std::mem::take(&mut self.list_again) {
                self.refresh();
            }
        }
        (problems, moved)
    }

    /// The person's skins whose file is `file` - one Glint wouldn't write over - get a free name and
    /// a file of their own: `from` (the skin's file before a rename that was refused) renamed to it,
    /// or a new one. Returns (old id, new id) for each.
    fn move_off(&mut self, file: &Path, from: Option<&Path>) -> Vec<(String, String)> {
        if let Some(stem) = file.file_stem() {
            self.stems.insert(stem.to_string_lossy().to_lowercase());
        }
        let same = |e: &Entry| e.file.as_ref().is_some_and(|f| f.as_os_str().eq_ignore_ascii_case(file.as_os_str()));
        let mut moved = Vec::new();
        while let Some(at) = self.entries.iter().position(|e| !e.built_in() && same(e)) {
            let (old_id, old_name) = (self.entries[at].id.clone(), self.entries[at].name.clone());
            let name = self.free_name(&old_name);
            let (new_id, new_file) = (id_in(pack_of(&old_id), &file_stem(&name)), file.with_file_name(format!("{}.{EXTENSION}", file_stem(&name))));
            let text = with_value(&self.entries[at].text, "name", &name);
            let e = &mut self.entries[at];
            (e.id, e.name, e.text, e.file) = (new_id.clone(), name.clone(), text.clone(), Some(new_file.clone()));
            self.stems.insert(file_stem(&name).to_lowercase());
            if self.dirty.remove(&old_id) {
                self.dirty.insert(new_id.clone());
            }
            self.generation += 1;
            match from {
                Some(from) => self.queue(FileJob::Rename { from: from.to_path_buf(), to: new_file, text, name }),
                None => self.queue(FileJob::Write { file: new_file, text, name, new: true }),
            }
            moved.push((old_id, new_id));
        }
        moved
    }
}

/// The id of a person's skin called `name` (by the name its file gets) in the skins folder itself.
pub fn id_for(name: &str) -> String {
    id_in(None, &file_stem(name))
}

/// The id of the person's skin in file `stem`.glint: "file:stem" in the skins folder itself,
/// "file:Pack\stem" in its folder Pack - always, whatever other files there are, so the id saved
/// in settings stays the skin's.
fn id_in(pack: Option<&str>, stem: &str) -> String {
    match pack {
        Some(pack) => format!("{FILE_PREFIX}{pack}\\{stem}"),
        None => format!("{FILE_PREFIX}{stem}"),
    }
}

/// The folder a person's skin is in, from its id ("Pack" of "file:Pack\dark"); None in the skins
/// folder itself (and for a built-in one).
fn pack_of(id: &str) -> Option<&str> {
    id.strip_prefix(FILE_PREFIX)?.rsplit_once('\\').map(|(pack, _)| pack)
}

/// The file name (without .glint) in a person's skin's id ("dark" of "file:Pack\dark").
fn stem_of(id: &str) -> Option<&str> {
    let rest = id.strip_prefix(FILE_PREFIX)?;
    Some(rest.rsplit_once('\\').map_or(rest, |(_, stem)| stem))
}

/// Whether two names are the same but for capitals - in any letters, as Windows' file names are
/// ("Élan" is "élan").
fn same_text(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || a.to_lowercase() == b.to_lowercase()
}

/// The longest a skin's file name gets (without .glint), in characters.
const MAX_STEM: usize = 60;

/// A file name (without .glint) for a skin's name: the characters Windows doesn't allow in names
/// left out, not empty, not one of Windows' device names.
pub fn file_stem(name: &str) -> String {
    let cleaned: String = name.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { ' ' } else { c }).collect();
    let mut stem: String = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    stem = stem.trim_matches(['.', ' ']).chars().take(MAX_STEM).collect::<String>().trim_end_matches(['.', ' ']).to_string();
    if stem.is_empty() {
        stem = "My skin".into();
    }
    // Windows takes a device's name with anything after a dot as the device too ("NUL.dark",
    // "Con.Light"): " skin" goes right after the device's name.
    let head_len = stem.find('.').unwrap_or(stem.len());
    let head = stem[..head_len].trim_end().to_uppercase();
    let numbered = |p: &str| head.strip_prefix(p).is_some_and(|n| matches!(n, "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "\u{b9}" | "\u{b2}" | "\u{b3}"));
    let device = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&head.as_str()) || numbered("COM") || numbered("LPT");
    if device {
        let at = stem[..head_len].trim_end().len();
        stem.insert_str(at, " skin");
    }
    stem
}

/// Text from a file's bytes: UTF-8 (with or without its mark), UTF-16 (Notepad's "Unicode", and
/// "Unicode big endian"), or else the PC's own old code page (Notepad's "ANSI", what it saved before
/// Windows 10: an é in it isn't UTF-8).
pub fn decode(bytes: &[u8]) -> String {
    let utf16 = |rest: &[u8], unit: fn([u8; 2]) -> u16| String::from_utf16_lossy(&rest.chunks_exact(2).map(|c| unit([c[0], c[1]])).collect::<Vec<u16>>());
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(rest, u16::from_le_bytes);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(rest, u16::from_be_bytes);
    }
    if std::str::from_utf8(bytes).is_err() && !bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        // The PC's own code page: Glint's own (CP_ACP) is UTF-8, from its manifest.
        let page = crate::search::ansi_code_page();
        // SAFETY: both buffers are slices the call only reads and writes within.
        let len = unsafe { MultiByteToWideChar(page, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, None) };
        let mut wide = vec![0u16; len.max(0) as usize];
        // SAFETY: as above.
        let len = unsafe { MultiByteToWideChar(page, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, Some(&mut wide)) };
        if len > 0 {
            wide.truncate(len as usize);
            return String::from_utf16_lossy(&wide);
        }
    }
    String::from_utf8_lossy(bytes).trim_start_matches('\u{feff}').to_string()
}

/// Whether `path` is somewhere on the network: a \\server\share path, or one on a drive letter
/// that is a network share (asking Windows about the drive doesn't reach the server).
pub fn on_network(path: &str) -> bool {
    if path.starts_with(r"\\") || path.starts_with("//") || path.starts_with(r"\/") || path.starts_with(r"/\") {
        return true;
    }
    let b = path.as_bytes();
    if !(b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':') {
        return false;
    }
    let root: Vec<u16> = format!("{}:\\", b[0] as char).encode_utf16().chain(Some(0)).collect();
    // SAFETY: a NUL-terminated root path that outlives the call.
    unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) == 4 } // DRIVE_REMOTE
}

/// What a listing of the skins folder found.
struct Listing {
    /// The person's skins, by name.
    own: Vec<Entry>,
    /// Every *.glint file's name (lower case, without .glint), also those left out of `own`.
    stems: HashSet<String>,
}

/// The person's skins in `dir`: every *.glint file (not too many, not too big), by name - also
/// those in its folders, one level down (a skin in a folder of its own, with its pictures).
/// A skin's id is "file:" and its file's name, with its folder's name for one in a folder
/// ("file:Pack\dark"): each stays a skin of its own (a dark.glint in two folders), and keeps its
/// id when other files come or go.
fn read_folder(dir: &Path) -> Listing {
    let mut found = Listing { own: Vec::new(), stems: HashSet::new() };
    let Ok(listing) = std::fs::read_dir(dir) else { return found };
    // Each with the name of the folder it's in (None: `dir` itself).
    let mut items: Vec<(Option<String>, std::fs::DirEntry)> = Vec::new();
    for item in listing.flatten() {
        if item.file_type().is_ok_and(|t| t.is_dir()) {
            let pack = item.file_name().to_string_lossy().into_owned();
            items.extend(std::fs::read_dir(item.path()).into_iter().flatten().flatten().map(|i| (Some(pack.clone()), i)));
        } else {
            items.push((None, item));
        }
    }
    items.sort_by_cached_key(|(pack, item)| (pack.as_ref().map(|p| p.to_lowercase()), item.file_name().to_string_lossy().to_lowercase()));
    for (pack, item) in items {
        let path = item.path();
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION)) {
            continue;
        }
        let Some(stem) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else { continue };
        found.stems.insert(stem.to_lowercase());
        if found.own.len() >= MAX_OWN || !item.file_type().is_ok_and(|t| t.is_file()) || item.metadata().is_ok_and(|m| m.len() > MAX_FILE_BYTES) {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else { continue };
        let id = id_in(pack.as_deref(), &stem);
        found.own.push(Entry::new(id, decode(&bytes), Some(path), &stem));
    }
    found.own.sort_by_key(|e| e.name.to_lowercase());
    found
}

/// Wakes the main window about skins (safe from any thread; a stale handle just fails).
fn post(hwnd: isize, event: usize) {
    if hwnd == 0 {
        return;
    }
    // SAFETY: posting to a window by handle; if it's gone the message is simply dropped.
    unsafe {
        let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_APP_SKINS, WPARAM(event), LPARAM(0));
    }
}

// ---------------------------------------------------------------- importing

/// A skin file read for IMPORT…, with what it needs brought into the skins folder
/// ([`prepare_import`]); the library adds it ([`Library::take_import`]).
#[derive(Debug)]
pub struct Import {
    /// The folder its file goes in: the skins folder, a folder of its own made there (it came in
    /// one, with its pictures), or the folder it was picked in when that's in the skins folder.
    pub dir: PathBuf,
    /// `dir`'s name when it's one of the skins folder's folders (None: the skins folder itself).
    pub pack: Option<String>,
    /// The skin, then its light or dark other half when that was next to it.
    pub skins: Vec<Incoming>,
    /// The other half its `twin` line names when that wasn't next to it ("" otherwise): the
    /// library says so, unless it's one of the skins already.
    pub twin_missing: String,
}

/// One skin file of an [`Import`].
#[derive(Debug)]
pub struct Incoming {
    /// Its name (from its text, else its file's).
    pub name: String,
    pub dark: bool,
    /// Its text, its `wallpaper` line naming the picture brought in (under a new name when one of
    /// the old name was there already).
    pub text: String,
    pub problems: Vec<Missing>,
}

/// A picture a skin names that didn't come with it.
#[derive(Debug, PartialEq)]
pub enum Missing {
    /// Neither next to the skin nor in the skins folder (its file name).
    NotFound(String),
    /// There, but copying it failed (its file name, and why).
    NotCopied(String, String),
}

/// What a picture's file name ends with, for telling a skin's own folder (one with nothing but its
/// skins and pictures in it) from any other.
const PICTURES: [&str; 12] = ["jpg", "jpeg", "jfif", "png", "bmp", "gif", "webp", "tif", "tiff", "heic", "avif", "ico"];
/// Files a skin's own folder may have besides (a note to read, and what Windows leaves there).
const ALSO_IN_A_SKIN_FOLDER: [&str; 5] = ["txt", "md", "url", "ini", "db"];
/// A skin's own folder has at most this many files; at most this many skin files next to the one
/// picked are read when looking for its other half.
const MAX_SKIN_FOLDER_FILES: usize = 32;
const MAX_TWIN_CANDIDATES: usize = 64;

/// A skin file next to the one picked (or that one).
struct Neighbour {
    file: PathBuf,
    stem: String,
    name: String,
    dark: bool,
    twin: String,
    text: String,
}

impl Neighbour {
    fn read(file: &Path) -> Result<Neighbour, String> {
        let too_big = std::fs::metadata(file).is_ok_and(|m| m.len() > MAX_FILE_BYTES);
        if too_big {
            return Err(format!("{} is too big for a skin (256 KB at most)", file.file_name().map_or_else(|| file.display().to_string(), |n| n.to_string_lossy().into_owned())));
        }
        let bytes = std::fs::read(file).map_err(|e| format!("Failed to read {}: {e}", file.display()))?;
        let text = decode(&bytes);
        let stem = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Imported skin".into());
        let p = parse(&text, &stem);
        Ok(Neighbour { file: file.to_path_buf(), stem, name: p.name, dark: p.theme.dark, twin: p.twin, text })
    }

    /// Whether `by` (a `twin` line) names this one: by name or by id, as the library would.
    fn named(&self, by: &str) -> bool {
        let by = by.trim();
        !by.is_empty() && (self.name.trim().eq_ignore_ascii_case(by) || format!("{FILE_PREFIX}{}", self.stem).eq_ignore_ascii_case(by))
    }
}

/// Whether two paths are the same folder (or file).
fn same_place(a: &Path, b: &Path) -> bool {
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()).to_string_lossy().to_lowercase();
    real(a) == real(b)
}

/// Reads the skin file `file` for IMPORT… and brings what it needs into `skins` (the skins folder).
/// A `.zip` (what EXPORT… makes of a skin with a wallpaper) is taken apart first.
/// - the picture its `wallpaper` line names, when that's a file name (or a path from the skin's
///   folder) and the picture is next to it: copied in next to where the skin goes. A full path is
///   left as it is.
/// - its light or dark other half, when that's next to it (with that one's picture).
/// - when it's in a folder of its own (nothing there but it, its other half, pictures and a note),
///   a folder of that name is made in the skins folder for them (one level down, as skins are read).
///
/// Nothing is written over: a folder or picture of that name that is there already makes the new
/// one "name 2" (as a skin of a taken name gets a number) - unless the picture there is the very
/// same one, which then serves both. Picked in the skins folder (or one of its folders) already, the
/// skin's copy goes next to it and uses the pictures there. Touches the disk: call it on a
/// background thread. Err: the skin itself couldn't be read.
pub fn prepare_import(file: &Path, skins: &Path) -> Result<Import, String> {
    if is_zip(file) {
        return prepare_import_zip(file, skins);
    }
    let me = Neighbour::read(file)?;
    let from = file.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")).to_path_buf();
    let twin = find_twin(&me, &from);
    let twin_missing = if twin.is_none() { me.twin.trim().to_string() } else { String::new() };
    let mine: Vec<PathBuf> = std::iter::once(&me).chain(twin.as_ref()).map(|n| n.file.clone()).collect();
    let inside = same_place(&from, skins) || from.parent().is_some_and(|p| same_place(p, skins));
    let _ = std::fs::create_dir_all(skins);
    let dir = if inside {
        from.clone()
    } else if own_folder(&from, &mine, [&me].into_iter().chain(twin.as_ref())) {
        let name = from.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        make_folder(skins, &name).unwrap_or_else(|| skins.to_path_buf())
    } else {
        skins.to_path_buf()
    };
    // Pictures brought in so far (where from, and the name each has now): the two halves may share
    // one.
    let mut brought: Vec<(PathBuf, String)> = Vec::new();
    let mut incoming = Vec::new();
    for n in std::iter::once(me).chain(twin) {
        let mut problems = Vec::new();
        let text = bring_picture(&n.text, &from, &dir, skins, &mut brought, &mut problems);
        incoming.push(Incoming { name: n.name, dark: n.dark, text, problems });
    }
    let pack = (!same_place(&dir, skins)).then(|| dir.file_name().map(|n| n.to_string_lossy().into_owned())).flatten();
    Ok(Import { dir, pack, skins: incoming, twin_missing })
}

/// The skin's `wallpaper` line as written, without its quotes ("" for none).
fn wallpaper_written(text: &str) -> String {
    value_in(text, "wallpaper").unwrap_or_default()
}

/// The picture a skin's text names next to it (in `from`), when it names one by a file name or a
/// path from there and it's there.
fn picture_next_to(text: &str, from: &Path) -> Option<PathBuf> {
    let v = wallpaper_written(text);
    let relative = !v.is_empty() && !Path::new(&v).is_absolute() && !v.starts_with('\\');
    Some(from.join(&v)).filter(|p| relative && p.is_file())
}

/// The skin's light or dark other half next to it in `from`: the skin file its `twin` line names,
/// or one whose `twin` line names it, or else the one called the same with or without " (Light)"
/// (as `Library::twin` pairs them).
fn find_twin(me: &Neighbour, from: &Path) -> Option<Neighbour> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(from)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|i| i.file_type().is_ok_and(|t| t.is_file()))
        .map(|i| i.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION)) && !same_place(p, &me.file))
        .collect();
    files.sort_by_cached_key(|p| p.to_string_lossy().to_lowercase());
    let others: Vec<Neighbour> = files.iter().take(MAX_TWIN_CANDIDATES).filter_map(|f| Neighbour::read(f).ok()).filter(|o| o.dark != me.dark).collect();
    let want = twin_name(&me.name, !me.dark);
    let at = others
        .iter()
        .position(|o| o.named(&me.twin))
        .or_else(|| others.iter().position(|o| pair_key(&o.name) == want))
        .or_else(|| others.iter().position(|o| me.named(&o.twin)))?;
    others.into_iter().nth(at)
}

/// Whether `from` is a skin's own folder: in it, nothing but `mine` (the skin and its other half),
/// pictures - one of them a skin's - and a note or two; not too many files; not a drive.
fn own_folder<'a>(from: &Path, mine: &[PathBuf], skins: impl Iterator<Item = &'a Neighbour>) -> bool {
    if from.parent().is_none() || from.file_name().is_none() {
        return false;
    }
    let Ok(listing) = std::fs::read_dir(from) else { return false };
    let mut files = 0;
    for item in listing.flatten() {
        if item.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        files += 1;
        let path = item.path();
        let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let fine = if ext == EXTENSION { mine.iter().any(|m| same_place(m, &path)) } else { PICTURES.contains(&ext.as_str()) || ALSO_IN_A_SKIN_FOLDER.contains(&ext.as_str()) };
        if !fine || files > MAX_SKIN_FOLDER_FILES {
            return false;
        }
    }
    let mut skins = skins;
    files > 0 && skins.any(|n| picture_next_to(&n.text, from).is_some_and(|p| p.parent().is_some_and(|d| same_place(d, from))))
}

/// `name` with a number after it, cut so a long one still has room for it ("name 2").
fn numbered(name: &str, n: usize) -> String {
    let room = MAX_STEM.saturating_sub(n.to_string().len() + 1);
    format!("{} {n}", name.chars().take(room).collect::<String>().trim_end())
}

/// Makes a new folder in `skins` called `name` - or "name 2", "name 3"... when that's taken.
/// None if it couldn't be made.
fn make_folder(skins: &Path, name: &str) -> Option<PathBuf> {
    let name = file_stem(name);
    for n in 1..1000 {
        let try_name = if n == 1 { name.clone() } else { numbered(&name, n) };
        let dir = skins.join(&try_name);
        match std::fs::create_dir(&dir) {
            Ok(()) => return Some(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {} // taken: the next number
            Err(e) => {
                log::line(&format!("skins: couldn't make the folder {}: {e}", dir.display()));
                return None;
            }
        }
    }
    None
}

/// `text` with the picture its `wallpaper` line names next to it (in `from`) copied into `dir`, the
/// line naming the copy. A picture that's there and isn't found, or can't be copied, is put in
/// `problems` (the line is left as it is).
fn bring_picture(text: &str, from: &Path, dir: &Path, skins: &Path, brought: &mut Vec<(PathBuf, String)>, problems: &mut Vec<Missing>) -> String {
    let v = wallpaper_written(text);
    if v.is_empty() {
        return text.to_string();
    }
    let file_name = |p: &Path| p.file_name().map_or_else(|| v.clone(), |n| n.to_string_lossy().into_owned());
    let written = Path::new(&v);
    if written.is_absolute() || v.starts_with('\\') {
        // A full path is left as it is (a network one isn't looked for: the server may be away).
        if !v.starts_with(r"\\") && !written.exists() {
            problems.push(Missing::NotFound(file_name(written)));
        }
        return text.to_string();
    }
    let Some(picture) = picture_next_to(text, from) else {
        // Not next to it: maybe in the skins folder already (where a skin looks too).
        if !Path::new(&wallpaper_path_in(&v, Some(dir), skins)).exists() {
            problems.push(Missing::NotFound(file_name(written)));
        }
        return text.to_string();
    };
    if same_place(from, dir) {
        return text.to_string(); // the copy is next to the skin it's made from: so is the picture
    }
    let name = match brought.iter().find(|(p, _)| same_place(p, &picture)) {
        Some((_, name)) => name.clone(),
        None => match copy_picture(&picture, dir) {
            Ok(name) => {
                brought.push((picture.clone(), name.clone()));
                name
            }
            Err(e) => {
                problems.push(Missing::NotCopied(file_name(&picture), e.to_string()));
                return text.to_string();
            }
        },
    };
    if name == v {
        text.to_string()
    } else {
        with_value(text, "wallpaper", &name)
    }
}

/// Copies `picture` into `dir` under its own name - or "name 2.jpg"... when a different file has
/// that name (nothing is written over; the very same picture there already is used as it is).
/// Returns the name it has there.
fn copy_picture(picture: &Path, dir: &Path) -> std::io::Result<String> {
    let name = picture.file_name().map(|n| n.to_string_lossy().into_owned()).ok_or_else(|| std::io::Error::other("it has no file name"))?;
    let (stem, ext) = match picture.extension() {
        Some(e) => (picture.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(), format!(".{}", e.to_string_lossy())),
        None => (name.clone(), String::new()),
    };
    for n in 1..1000 {
        let try_name = if n == 1 { name.clone() } else { format!("{}{ext}", numbered(&stem, n)) };
        let to = dir.join(&try_name);
        if to.exists() {
            if same_bytes(picture, &to) {
                return Ok(try_name);
            }
            continue;
        }
        match copy_new(picture, &to) {
            Ok(()) => return Ok(try_name),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {} // taken: the next number
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("every name for it is taken"))
}

/// Copies `from` to `to`, a file that mustn't be there yet; a copy that fails is taken away again.
fn copy_new(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut source = std::fs::File::open(from)?;
    let len = source.metadata()?.len();
    let mut copy = std::fs::OpenOptions::new().write(true).create_new(true).open(to)?;
    // (What a copy says it copied isn't reliable everywhere - under Wine it's 0 - so the copy itself
    // is measured.)
    let done = std::io::copy(&mut source, &mut copy).and_then(|_| copy.sync_all()).and_then(|()| {
        if std::fs::metadata(to)?.len() == len {
            Ok(())
        } else {
            Err(std::io::Error::other("it wasn't copied whole"))
        }
    });
    drop(copy);
    if done.is_err() {
        let _ = std::fs::remove_file(to);
    }
    done
}

/// Whether two files hold the same bytes.
fn same_bytes(a: &Path, b: &Path) -> bool {
    use std::io::Read;
    if same_place(a, b) {
        return true;
    }
    let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) else { return false };
    if ma.len() != mb.len() || !mb.is_file() {
        return false;
    }
    let (Ok(fa), Ok(fb)) = (std::fs::File::open(a), std::fs::File::open(b)) else { return false };
    let (mut ra, mut rb) = (std::io::BufReader::new(fa), std::io::BufReader::new(fb));
    let (mut ba, mut bb) = (vec![0u8; 64 * 1024], vec![0u8; 64 * 1024]);
    loop {
        let Ok(n) = ra.read(&mut ba) else { return false };
        if n == 0 {
            return true;
        }
        if rb.read_exact(&mut bb[..n]).is_err() || ba[..n] != bb[..n] {
            return false;
        }
    }
}

// ---------------------------------------------------------------- the file worker

/// Something done to a skin file.
enum FileJob {
    /// Write the text (atomically: a new file, then renamed over the old one). `new`: a skin just
    /// made - a file already there (one Glint didn't know about) is never written over.
    Write { file: PathBuf, text: String, name: String, new: bool },
    /// A renamed skin: its file follows and gets the new text - unless the new name is taken.
    Rename { from: PathBuf, to: PathBuf, text: String, name: String },
    /// To the Recycle Bin.
    Delete { file: PathBuf, name: String },
    /// A copy somewhere else (Export…).
    Export { file: PathBuf, text: String, name: String },
    /// Export as a zip with the skin's picture: `dir` is the skin file's folder, `skins` the skins
    /// folder (where a bare picture name is looked for).
    ExportZip { file: PathBuf, text: String, name: String, dir: Option<PathBuf>, skins: PathBuf },
}

/// The worker's queue, while its thread runs.
static WORKER: Mutex<Option<Sender<(isize, FileJob)>>> = Mutex::new(None);
/// The worker ends after this long without work (and starts again when there is some).
const WORKER_IDLE: Duration = Duration::from_secs(10);

/// Jobs handed to the worker and not finished yet (`wait_for_writes`).
static PENDING: AtomicU64 = AtomicU64::new(0);

/// Hands a job to the file worker (starting it if needed). False if no thread could be made.
fn queue(hwnd: isize, job: FileJob) -> bool {
    let mut worker = WORKER.lock().unwrap_or_else(PoisonError::into_inner);
    PENDING.fetch_add(1, Ordering::SeqCst);
    let mut job = (hwnd, job);
    if let Some(tx) = worker.as_ref() {
        match tx.send(job) {
            Ok(()) => return true,
            Err(e) => job = e.0, // its thread has ended: start a new one
        }
    }
    let (tx, rx) = channel::<(isize, FileJob)>();
    let _ = tx.send(job);
    let started = shell::background("skins: files", move || {
        let _com = shell::ComGuard::init();
        let finish = |(hwnd, job): (isize, FileJob)| {
            let result = run_job(job);
            if let Err(e) = &result {
                log::error(e);
            }
            WRITTEN.lock().unwrap_or_else(PoisonError::into_inner).push(result);
            PENDING.fetch_sub(1, Ordering::SeqCst);
            post(hwnd, EVENT_WRITTEN);
        };
        loop {
            match rx.recv_timeout(WORKER_IDLE) {
                Ok(job) => finish(job),
                Err(RecvTimeoutError::Timeout) => {
                    // Nothing for a while: end - unless a job slipped in meanwhile. (Senders hold
                    // the same lock, so none can send to this thread once it has let go.)
                    let mut w = WORKER.lock().unwrap_or_else(PoisonError::into_inner);
                    match rx.try_recv() {
                        Ok(job) => {
                            drop(w);
                            finish(job);
                        }
                        Err(_) => {
                            *w = None;
                            return;
                        }
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    });
    if started {
        *worker = Some(tx);
    } else {
        PENDING.fetch_sub(1, Ordering::SeqCst);
    }
    started
}

/// Waits (at most `max`) for skin files still being written: called when Glint ends, after its
/// window is gone, so a change made just before quitting isn't lost.
pub fn wait_for_writes(max: Duration) {
    let until = Instant::now() + max;
    while PENDING.load(Ordering::SeqCst) > 0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// Does one file job. Ok: what was done; Err: what went wrong, in plain words.
fn run_job(job: FileJob) -> Result<String, String> {
    match job {
        FileJob::Write { file, text, name, new } => {
            if (new && file.exists()) || (!new && not_ours(&file)) {
                refuse(&file, None);
                return Err(format!("Failed to save the skin \u{201c}{name}\u{201d}: {} is another file (it was left as it is)", file.display()));
            }
            write_atomic(&file, &text).map_err(|e| unwritten(&file, format!("Failed to save the skin \u{201c}{name}\u{201d}: {e}")))?;
            ours_now(&file);
            Ok(format!("Saved {name}."))
        }
        FileJob::Export { file, text, name } => {
            write_atomic(&file, &text).map(|()| format!("Exported {name}")).map_err(|e| format!("Failed to export \u{201c}{name}\u{201d}: {e}"))
        }
        FileJob::ExportZip { file, text, name, dir, skins } => match pack_skin(&file, &text, &name, dir.as_deref(), &skins) {
            Ok(None) => Ok(format!("Exported {name}")),
            Ok(Some(picture)) if picture.is_empty() => Ok(format!("Exported {name} with its wallpaper")),
            Ok(Some(picture)) => Ok(format!("Exported {name}, without its wallpaper: \u{201c}{picture}\u{201d} wasn't found")),
            Err(e) => Err(format!("Failed to export \u{201c}{name}\u{201d}: {e}")),
        },
        FileJob::Rename { from, to, text, name } => {
            // (Any letters: Windows takes "élan" and "Élan" as one file, so that's a change of capitals.)
            let same_file = from.to_string_lossy().to_lowercase() == to.to_string_lossy().to_lowercase();
            if to.exists() && !same_file {
                refuse(&to, Some(&from));
                return Err(format!("Failed to rename the skin to \u{201c}{name}\u{201d}: {} is another file (it was left as it is)", to.display()));
            }
            // (A skin never saved yet has no file to rename: writing makes it.)
            if from.exists() && from != to {
                std::fs::rename(&from, &to).map_err(|e| format!("Failed to rename the skin's file: {e}"))?;
            }
            write_atomic(&to, &text).map_err(|e| unwritten(&to, format!("Failed to save the skin \u{201c}{name}\u{201d}: {e}")))?;
            ours_now(&to);
            Ok(format!("Saved {name}."))
        }
        FileJob::Delete { file, name } => {
            if !file.exists() {
                return Ok(String::new());
            }
            // (Where there's no Recycle Bin, Windows deletes it for good: Glint says so.)
            let bin = fileops::has_recycle_bin(&file.to_string_lossy());
            let before = if bin { bin_items(&file) } else { None };
            let problem = match recycle(&file, bin) {
                // Where the Recycle Bin is switched off for the drive, Windows asked and deleted it
                // for good: the Recycle Bin holds no more than before.
                Ok(true) if bin && before.is_some_and(|n| bin_items(&file).is_some_and(|now| now <= n)) => return Ok(format!("Deleted {name}.")),
                Ok(true) => return Ok(if bin { format!("Moved {name} to the Recycle Bin.") } else { format!("Deleted {name}.") }),
                Ok(false) => format!("{name} wasn't deleted"),
                Err(e) => format!("Failed to delete the skin \u{201c}{name}\u{201d}: {e}"),
            };
            // (Still there: listed again, the skin is back in the list.)
            KEPT.store(true, Ordering::SeqCst);
            Err(problem)
        }
    }
}

/// A file Glint won't write over: the library moves its skin away from it (`REFUSED`), and later
/// saves to it are refused too (`NOT_OURS`).
/// `problem`, with `file` noted as not written (see UNWRITTEN).
fn unwritten(file: &Path, problem: String) -> String {
    UNWRITTEN.lock().unwrap_or_else(PoisonError::into_inner).push(file.to_path_buf());
    problem
}

fn refuse(file: &Path, from: Option<&Path>) {
    REFUSED.lock().unwrap_or_else(PoisonError::into_inner).push((file.to_path_buf(), from.map(Path::to_path_buf)));
    let key = file.to_string_lossy().to_lowercase();
    let mut not_ours = NOT_OURS.lock().unwrap_or_else(PoisonError::into_inner);
    if !not_ours.contains(&key) {
        not_ours.push(key);
    }
}

/// Whether `file` is one Glint refused to write over (and hasn't made its own since).
fn not_ours(file: &Path) -> bool {
    let key = file.to_string_lossy().to_lowercase();
    NOT_OURS.lock().unwrap_or_else(PoisonError::into_inner).contains(&key)
}

/// Glint made or renamed a skin file at `file` itself: saving there is fine from now on.
fn ours_now(file: &Path) {
    let key = file.to_string_lossy().to_lowercase();
    NOT_OURS.lock().unwrap_or_else(PoisonError::into_inner).retain(|k| *k != key);
}

/// Writes `text` to `file` atomically: a new file next to it, flushed, then renamed over it.
/// Whether `file` is a .zip.
pub fn is_zip(file: &Path) -> bool {
    file.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"))
}

/// Whether a skin's text names a wallpaper (EXPORT… then makes a zip with the picture in it).
pub fn has_wallpaper(text: &str) -> bool {
    !wallpaper_written(text).is_empty()
}

/// Writes skin `name` (its `text`) to the zip `file`, with its picture: a folder named after the
/// skin holding the skin's file and the picture, the `wallpaper` line naming the picture by its file
/// name - so IMPORT… of the zip puts both in a folder of their own in the skins folder, ready. The
/// picture is found as the skin finds it: next to the skin (in `dir`), in the skins folder, or at
/// its full path. Ok(None): the skin has no wallpaper; Ok(Some("")): the picture went in;
/// Ok(Some(name)): it wasn't found, and the zip has just the skin.
fn pack_skin(file: &Path, text: &str, name: &str, dir: Option<&Path>, skins: &Path) -> std::io::Result<Option<String>> {
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    let written = wallpaper_written(text);
    let picture = Some(PathBuf::from(wallpaper_path_in(&written, dir, skins))).filter(|p| !written.is_empty() && p.is_file());
    let picture_name = picture.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());
    let text = match &picture_name {
        Some(n) if *n != written => with_value(text, "wallpaper", n),
        _ => text.to_string(),
    };
    let stem = file_stem(name);
    if let Some(d) = file.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut tmp = file.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let zip_err = |e: zip::result::ZipError| match e {
        zip::result::ZipError::Io(e) => e,
        e => std::io::Error::other(e.to_string()),
    };
    let packed = (|| -> std::io::Result<()> {
        let mut z = zip::ZipWriter::new(std::io::BufWriter::new(std::fs::File::create(&tmp)?));
        let squeezed = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        z.start_file(format!("{stem}/{stem}.{EXTENSION}"), squeezed).map_err(zip_err)?;
        z.write_all(text.as_bytes())?;
        if let (Some(p), Some(n)) = (&picture, &picture_name) {
            // (A picture is packed already: stored as it is.)
            let big = std::fs::metadata(p).is_ok_and(|m| m.len() >= u32::MAX as u64);
            let kept = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored).large_file(big);
            z.start_file(format!("{stem}/{n}"), kept).map_err(zip_err)?;
            std::io::copy(&mut std::fs::File::open(p)?, &mut z)?;
        }
        let mut w = z.finish().map_err(zip_err)?;
        w.flush()?;
        w.get_ref().sync_all()
    })();
    match packed.and_then(|()| std::fs::rename(&tmp, file)) {
        Ok(()) => Ok((!written.is_empty()).then(|| if picture.is_some() { String::new() } else { written.clone() })),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// Whether Windows takes a file name as a device (CON, PRN, AUX, NUL, COM1-9, LPT1-9, with any
/// extension, any capitals, and spaces or dots after them): Windows 10 opens the device instead.
fn is_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end_matches([' ', '.']).to_ascii_uppercase();
    let numbered = |p: &str| stem.strip_prefix(p).is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "\u{b9}" | "\u{b2}" | "\u{b3}"));
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") || numbered("COM") || numbered("LPT")
}

/// At most this many files are taken out of a skin's zip, each picture at most this big.
const MAX_ZIP_FILES: usize = 64;
const MAX_ZIP_PICTURE: u64 = 200 * 1024 * 1024;

/// Takes a skin's zip (what EXPORT… makes, or one like it) apart into a new folder in `temp`: its
/// skins and pictures (and a note), into one folder named after the zip's own folder (or the zip).
/// Returns that folder and the skin to import (the one named like the folder, else the first).
fn unpack_skin(file: &Path, temp: &Path) -> Result<PathBuf, String> {
    use std::io::Read;
    let bad = |e: &dyn std::fmt::Display| format!("Failed to read {}: {e}", file.display());
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(std::fs::File::open(file).map_err(|e| bad(&e))?)).map_err(|e| bad(&e))?;
    let zip_stem = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Imported skin".into());
    // The zip's own folder: the first folder its skin is in.
    let mut folder = None;
    for i in 0..zip.len() {
        let Ok(f) = zip.by_index(i) else { continue };
        if let Some(p) = f.enclosed_name().filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION))) {
            folder = p.parent().and_then(|d| d.components().next()).map(|c| c.as_os_str().to_string_lossy().into_owned());
            break;
        }
    }
    let folder = file_stem(&folder.filter(|f| !f.trim().is_empty()).unwrap_or(zip_stem));
    let into = temp.join(&folder);
    std::fs::create_dir_all(&into).map_err(|e| bad(&e))?;
    let mut skins: Vec<PathBuf> = Vec::new();
    let mut taken = 0;
    // First the skins (and their notes), then only the pictures they name: a zip full of other
    // pictures isn't written out (each could be 200 MB of zeros packed small).
    let mut wanted: HashSet<String> = HashSet::new();
    for pictures in [false, true] {
        for i in 0..zip.len() {
            let Ok(mut f) = zip.by_index(i) else { continue };
            if f.is_dir() {
                continue;
            }
            let Some(name) = f.enclosed_name().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())) else { continue };
            // A name Windows takes as a device ("NUL.glint", "COM1.png") is no file: left out.
            if is_device_name(&name) {
                continue;
            }
            let ext = Path::new(&name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            let picture = PICTURES.contains(&ext.as_str());
            if picture != pictures || (picture && !wanted.contains(&name.to_lowercase())) {
                continue;
            }
            let limit = if ext == EXTENSION {
                MAX_FILE_BYTES
            } else if picture {
                MAX_ZIP_PICTURE
            } else if ALSO_IN_A_SKIN_FOLDER.contains(&ext.as_str()) {
                MAX_FILE_BYTES
            } else {
                continue;
            };
            let out = into.join(&name);
            if f.size() > limit || out.exists() {
                continue;
            }
            taken += 1;
            if taken > MAX_ZIP_FILES {
                break;
            }
            let mut bytes = Vec::new();
            f.by_ref().take(limit + 1).read_to_end(&mut bytes).map_err(|e| bad(&e))?;
            if bytes.len() as u64 > limit {
                continue;
            }
            std::fs::write(&out, &bytes).map_err(|e| bad(&e))?;
            if ext == EXTENSION {
                // The picture it names (by file name: the zip is taken apart into one folder).
                let v = wallpaper_written(&String::from_utf8_lossy(&bytes));
                if let Some(n) = Path::new(&v).file_name().filter(|_| !Path::new(&v).is_absolute() && !v.starts_with('\\')) {
                    wanted.insert(n.to_string_lossy().to_lowercase());
                }
                skins.push(out);
            }
        }
    }
    let want = format!("{folder}.{EXTENSION}").to_lowercase();
    let at = skins.iter().position(|s| s.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase() == want)).unwrap_or(0);
    skins.into_iter().nth(at).ok_or_else(|| format!("{} has no skin in it (a .glint file).", file.display()))
}

/// [`prepare_import`] for a skin's zip: taken apart in a new folder under the temporary folder,
/// imported from there (into a folder of its own in the skins folder, with its picture), and the
/// temporary folder removed.
fn prepare_import_zip(file: &Path, skins: &Path) -> Result<Import, String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let temp = std::env::temp_dir().join(format!("glint-skin-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let result = unpack_skin(file, &temp).and_then(|skin| prepare_import(&skin, skins));
    let _ = std::fs::remove_dir_all(&temp);
    result
}

fn write_atomic(file: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = file.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let written = std::fs::File::create(&tmp).and_then(|mut f| {
        f.write_all(text.as_bytes())?;
        f.sync_all()
    });
    match written.and_then(|()| std::fs::rename(&tmp, file)) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// Sends a file to the Recycle Bin (Windows' own way, without asking: Glint asked already). On a
/// drive without one (a USB stick, a network drive) Windows deletes it for good. `bin`: Glint said
/// it goes to the Recycle Bin, so where it can't after all (the Recycle Bin is switched off for that
/// drive) Windows asks before it deletes it for good. Ok(false): the person said no there.
fn recycle(file: &Path, bin: bool) -> Result<bool, String> {
    let mut from: Vec<u16> = std::os::windows::ffi::OsStrExt::encode_wide(file.as_os_str()).collect();
    from.extend([0, 0]);
    let flags = FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI;
    let mut op = SHFILEOPSTRUCTW {
        hwnd: HWND::default(),
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (if bin { flags | FOF_WANTNUKEWARNING } else { flags }).0 as u16,
        ..Default::default()
    };
    // SAFETY: the struct and the double-NUL-terminated list live across the call.
    let code = unsafe { SHFileOperationW(&mut op) };
    match code {
        // Stopped at Windows' question (ERROR_CANCELLED, DE_OPCANCELLED).
        _ if op.fAnyOperationsAborted.as_bool() || matches!(code, 1223 | 0x75) => Ok(false),
        0 => Ok(true),
        _ => Err(format!("Windows said {code:#x}")),
    }
}

/// How many things the Recycle Bin of `file`'s drive holds (None when Windows doesn't say).
fn bin_items(file: &Path) -> Option<i64> {
    let root: Vec<u16> = file.to_string_lossy().chars().take(3).collect::<String>().encode_utf16().chain([0]).collect();
    let mut info = SHQUERYRBINFO { cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
    // SAFETY: a NUL-terminated root path and a struct with its size set, both alive for the call.
    unsafe { SHQueryRecycleBinW(PCWSTR(root.as_ptr()), &mut info) }.ok().map(|_| info.i64NumItems)
}

// ---------------------------------------------------------------- watching the folder

/// A Windows event object, closed when the last one holding it lets go.
struct Signal(HANDLE);

// SAFETY: an event handle may be used and closed from any thread.
unsafe impl Send for Signal {}
// SAFETY: as above; setting and waiting are thread-safe operations on the kernel object.
unsafe impl Sync for Signal {}

impl Drop for Signal {
    fn drop(&mut self) {
        // SAFETY: closes the event we created; nobody uses it after this (both holders are done).
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Watches the skins folder on a thread of its own, which sleeps until a file in it changes (a skin
/// edited in Notepad, copied in, deleted) and then tells the window (WM_APP_SKINS,
/// EVENT_CHANGED). Stops when dropped.
pub struct Watch {
    stop: Arc<Signal>,
    alive: Arc<AtomicBool>,
}

impl Watch {
    /// Starts watching `dir`. If it isn't there (no skin was saved yet) the thread ends at once
    /// and `alive` says so; the library starts a new watch after it saves something.
    fn start(dir: PathBuf, hwnd: isize) -> Option<Watch> {
        // SAFETY: a plain unnamed manual-reset event; the handle is owned by the Signal.
        let stop = Arc::new(Signal(unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.ok()?));
        let alive = Arc::new(AtomicBool::new(true));
        let (thread_stop, thread_alive) = (stop.clone(), alive.clone());
        let started = shell::background("skins: watch", move || {
            watch_thread(&dir, hwnd, &thread_stop);
            thread_alive.store(false, Ordering::SeqCst);
        });
        started.then_some(Watch { stop, alive })
    }

    /// Whether the folder is being watched (false once its thread ended).
    fn alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: our own event, still open (the thread holds it too).
        unsafe {
            let _ = SetEvent(self.stop.0);
        }
    }
}

/// How long the folder must be quiet before a change is reported (an editor saving writes a
/// file, renames and deletes in a burst), and the longest a burst is waited out.
const QUIET: u32 = 150;
const LONGEST_BURST: Duration = Duration::from_secs(1);

fn watch_thread(dir: &Path, hwnd: isize, stop: &Signal) {
    let path = HSTRING::from(dir.as_os_str());
    // The subfolders too: a skin can sit in a folder of its own.
    // SAFETY: `path` lives across the call; the handle is closed below.
    let Ok(change) = (unsafe { FindFirstChangeNotificationW(&path, true, FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE) })
    else {
        return;
    };
    let handles = [change, stop.0];
    // SAFETY: both handles stay open for the whole loop (the change handle is closed after it, the
    // event by its last holder).
    unsafe {
        'watching: loop {
            if WaitForMultipleObjects(&handles, false, INFINITE) != WAIT_OBJECT_0 {
                break;
            }
            let first = Instant::now();
            loop {
                if FindNextChangeNotification(change).is_err() {
                    break 'watching;
                }
                let w = WaitForMultipleObjects(&handles, false, QUIET);
                if w.0 == WAIT_OBJECT_0.0 + 1 {
                    break 'watching;
                }
                if w != WAIT_OBJECT_0 || first.elapsed() >= LONGEST_BURST {
                    break;
                }
            }
            post(hwnd, EVENT_CHANGED);
        }
        let _ = FindCloseChangeNotification(change);
    }
}

#[cfg(test)]
mod tests;
