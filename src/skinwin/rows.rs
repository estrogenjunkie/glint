//! Everything the skin editor can change: the parts of Glint's window in the order they're listed, and
//! each part's settings with their names. This is the one place the names are in.

use crate::menu::lucide;

/// How a setting is changed.
#[derive(Clone, Copy, Debug)]
pub enum Kind {
    /// One or more colours: each one's name in the skin, its short name here ("" when the row has only
    /// one), and what it was called before.
    Colours(&'static [(&'static str, &'static str, &'static str)]),
    /// A slider from the first number to the second, in steps of the third.
    Slider(f32, f32, f32),
    /// A few choices: how the skin writes each one, its name here, and what it was called before.
    Choice(&'static [(&'static str, &'static str, &'static str)]),
    /// The same, always as a list that opens.
    List(&'static [(&'static str, &'static str, &'static str)]),
    Switch,
    Font,
    /// The light skin of a dark one, or the other way round.
    Partner,
    /// A word to type.
    Text,
    /// The wallpaper: the pictures next to the skin, and a button to pick another.
    Picture,
    /// Where the wallpaper lies: a small picture to drag and nine squares.
    Place,
}

/// One setting.
#[derive(Clone, Copy, Debug)]
pub struct Row {
    pub name: &'static str,
    /// How the skin writes it. The made-up ones (`across`, `down`, `move-across`, `move-down`,
    /// `where`, `side-panel`) are halves of one line in the skin: see values.rs.
    pub key: &'static str,
    pub kind: Kind,
    /// What it was called before, for the search.
    pub was: &'static str,
    pub note: &'static str,
    /// Shows only while this setting is this ("!x": isn't x). `see-through-parts` is "true" while
    /// something lies behind the whole window: a wallpaper or waves.
    pub when: Option<(&'static str, &'static str)>,
}

impl Row {
    const fn note(self, note: &'static str) -> Row {
        Row { note, ..self }
    }
    const fn when(self, key: &'static str, is: &'static str) -> Row {
        Row { when: Some((key, is)), ..self }
    }
}

const fn row(name: &'static str, key: &'static str, kind: Kind, was: &'static str) -> Row {
    Row { name, key, kind, was, note: "", when: None }
}
/// A row of colours (its key is the first colour's).
const fn col(name: &'static str, colours: &'static [(&'static str, &'static str, &'static str)]) -> Row {
    row(name, colours[0].0, Kind::Colours(colours), "")
}
const fn sl(name: &'static str, key: &'static str, min: f32, max: f32, was: &'static str) -> Row {
    row(name, key, Kind::Slider(min, max, 1.0), was)
}
const fn ch(name: &'static str, key: &'static str, choices: &'static [(&'static str, &'static str, &'static str)], was: &'static str) -> Row {
    row(name, key, Kind::Choice(choices), was)
}
const fn sw(name: &'static str, key: &'static str, was: &'static str) -> Row {
    row(name, key, Kind::Switch, was)
}

/// A part of Glint's window.
pub struct Part {
    pub id: &'static str,
    pub name: &'static str,
    pub icon: lucide::Icon,
    pub rows: &'static [Row],
}

const SHOW: &[(&str, &str, &str)] = &[("always", "Always", ""), ("using", "While scrolling", "While you use them"), ("never", "Never", "")];

pub const PARTS: [Part; 12] = [
    Part {
        id: "window",
        name: "Whole window",
        icon: lucide::MONITOR,
        rows: &[
            ch("Light or dark", "dark", &[("true", "Dark", ""), ("false", "Light", "")], "Dark skin"),
            row("Matching light skin", "twin", Kind::Partner, "Light or dark partner").note("Used when Windows turns light"),
            col("Accent colour", &[("accent", "Colour", "Accent"), ("accent-text", "Text on it", "Text on accent")]).note("Icons, bars, the main button"),
            col("Window background", &[("background", "", "Background, behind the panels")]),
            col(
                "Text colour",
                &[
                    ("text", "Normal", "Text, everywhere"),
                    ("text-bright", "Headings", "Strong text"),
                    ("muted", "Quiet", "Faint text"),
                    ("disabled", "Can\u{2019}t be clicked", "Greyed-out text"),
                ],
            ),
            col("Thin lines", &[("line", "", "")]),
            ch("Corners", "shape", &[("straight", "Square", "Straight"), ("rounded", "Rounded", ""), ("slanted", "Slanted", "")], "Shape"),
            sl("Corner roundness", "radius", 0.0, 16.0, "").when("shape", "rounded"),
            sl("Slant", "slant", 0.0, 16.0, "Slant amount").when("shape", "slanted"),
            row("Font", "font", Kind::Font, ""),
            row("Text size", "font-size", Kind::Slider(8.0, 14.0, 0.5), ""),
            row(
                "Icons",
                "icons",
                Kind::List(&[("windows", "Windows", ""), ("classic", "Classic", ""), ("xp", "Windows XP", ""), ("aero", "Windows 7", "Aero")]),
                "Icon set",
            ),
            sl("Space between panels", "panel-gap", 0.0, 16.0, ""),
            sl("Panel corners", "panel-radius", 0.0, 16.0, ""),
            col("Panel border", &[("panel-border", "", "Panel edges")]).note("Round the file list and details panel"),
        ],
    },
    Part {
        id: "wallpaper",
        name: "Wallpaper",
        icon: lucide::IMAGE,
        rows: &[
            row("Picture", "wallpaper", Kind::Picture, "Same folder"),
            ch("Where it shows", "where", &[("window", "Whole window", ""), ("middle", "Behind the files", "Middle, stays put")], "Picture covers"),
            ch(
                "When a side panel opens",
                "side-panel",
                &[("middle", "Covers the picture", "Middle, stays put"), ("middle-shrinks", "Shrinks the picture", "Middle, shrinks"), ("window-sized", "Keeps window size", "Window size, in middle")],
                "Picture covers",
            )
            .when("where", "middle"),
            ch(
                "How it fits",
                "wallpaper-fit",
                &[("fill", "Fill", ""), ("whole", "Show all", "Whole picture"), ("stretch", "Stretch", ""), ("tile", "Repeat", "Tile"), ("actual", "Real size", "Actual size")],
                "Fit",
            ),
            row("Position", "wallpaper-position", Kind::Place, "").note("Drag the picture"),
            sl("Left or right", "across", 0.0, 100.0, "Left / right"),
            sl("Up or down", "down", 0.0, 100.0, "Up / down"),
            row("Zoom", "wallpaper-zoom", Kind::Slider(1.0, 600.0, 1.0), ""),
            sl("Move sideways", "move-across", -400.0, 400.0, "Move across"),
            sl("Move up or down", "move-down", -400.0, 400.0, "Move down"),
            sl("Picture strength", "wallpaper-opacity", 0.0, 100.0, ""),
            sl("Blur", "wallpaper-blur", 0.0, 50.0, ""),
            sl("Faded edges", "wallpaper-fade", 0.0, 50.0, "Soft edges"),
            ch("Waves", "waves", &[("none", "None", ""), ("still", "Still", ""), ("moving", "Moving", "")], ""),
            col("Wave colour", &[("wave", "Lines", "Wave"), ("wave-glow", "Glow", "Wave glow")]).when("waves", "!none"),
            sl("See-through window", "wallpaper-panels", 0.0, 100.0, "See-through panels").when("see-through-parts", "true").note("0 is solid, 100 is clear"),
            sl("See-through title bar and tabs", "see-through-title-bar", 0.0, 100.0, "").when("see-through-parts", "true"),
            sl("See-through toolbar", "see-through-toolbar", 0.0, 100.0, "").when("see-through-parts", "true"),
            sl("See-through sidebar", "see-through-sidebar", 0.0, 100.0, "").when("see-through-parts", "true"),
            sl("See-through file list", "see-through-file-list", 0.0, 100.0, "").when("see-through-parts", "true"),
            sl("See-through details panel", "see-through-details", 0.0, 100.0, "").when("see-through-parts", "true"),
            sl("See-through status bar", "see-through-status-bar", 0.0, 100.0, "").when("see-through-parts", "true"),
        ],
    },
    Part {
        id: "title",
        name: "Title bar",
        icon: lucide::APP_WINDOW,
        rows: &[
            sl("Title bar height", "title-bar-height", 28.0, 64.0, ""),
            col("Title bar colour", &[("title-bar", "Window in use", "Title bar"), ("title-bar-inactive", "Other windows", "Title bar, inactive")]),
            ch("Gradient direction", "title-bar-across", &[("false", "Top to bottom", ""), ("true", "Left to right", "")], "Title bar colour runs").note("For two or more colours"),
            ch(
                "Logo",
                "logo-style",
                &[("none", "None", ""), ("caps", "GLiNT", ""), ("chrome", "Chrome", "Chrome letters"), ("box", "Custom text", "In a box")],
                "Logo style",
            ),
            row("Custom logo text", "logo-text", Kind::Text, "Logo text").when("logo-style", "box"),
            col("Custom logo colour", &[("logo", "Behind the text", "Logo box"), ("logo-letters", "Text", "Logo box text")]).when("logo-style", "box"),
            col(
                "Window name",
                &[
                    ("title-text", "Window in use", "Other windows' title text"),
                    ("title-text-inactive", "Other windows", "Window title, inactive"),
                    ("title-text-shadow", "Shadow", "Window title shadow"),
                ],
            )
            .note("In small windows, like Folder rules"),
            row("Window name font", "title-font", Kind::Font, "Title font"),
            ch(
                "Minimise, maximise, close",
                "caption-buttons",
                &[("symbols", "Simple", "Symbols"), ("marbles", "Round", "Marbles"), ("tiles", "Tiles", "")],
                "Window button style",
            ),
            col("Minimise and maximise", &[("caption-hover", "Mouse over", "Window buttons, under the mouse"), ("caption-pressed", "Pressed", "Window buttons, pressed")]),
            col("Close button", &[("close-hover", "Mouse over", "Close X, under the mouse")]),
            col("Round button colour", &[("marble", "Round buttons", "Minimise and maximise marbles"), ("marble-close", "Close", "Close marble")]).when("caption-buttons", "marbles"),
        ],
    },
    Part {
        id: "tabs",
        name: "Tabs",
        icon: lucide::LAYERS,
        rows: &[
            ch("Tab shape", "tabs", &[("attached", "Joined to the toolbar", "Joined"), ("pills", "Separate", "Pills")], "Tab style"),
            col("Open tab", &[("tab-active", "Background", "Current tab"), ("tab-active-text", "Text", "Current tab text")]),
            col("Other tabs", &[("tab", "Background", "Other tabs"), ("tab-text", "Text", "Other tab names")]),
            col("Tab border", &[("tab-border", "", "Tab edges")]),
            col("Line on the open tab", &[("tab-line", "", "Current tab line")]),
            sl("Line thickness", "tab-line-width", 0.0, 6.0, "Current tab line width"),
            // (Separate tabs always have it.)
            sw("Open tab in bold", "tab-bold", "Current tab in bold").when("tabs", "attached"),
            sl("Tab text size", "tab-text-size", -2.0, 4.0, ""),
            sl("Smallest tab width", "tab-min-width", 60.0, 200.0, "Narrowest tab width"),
            sl("Biggest tab width", "tab-max-width", 100.0, 400.0, "Widest tab width"),
            sl("Space between tabs", "tab-gap", 0.0, 16.0, ""),
            ch("Folder icon", "tab-icon", &[("fits", "When there\u{2019}s room", ""), ("never", "Never", "")], "Folder icon on tabs"),
            ch("Close button", "tab-close", &[("fits", "When there\u{2019}s room", ""), ("hover", "Mouse over", "Under the mouse"), ("never", "Never", "")], "Close button on tabs"),
        ],
    },
    Part {
        id: "toolbar",
        name: "Toolbar",
        icon: PANEL_TOP,
        rows: &[
            sl("Toolbar height", "toolbar-height", 34.0, 64.0, ""),
            col("Toolbar background", &[("toolbar", "", "Toolbar, also the current tab")]),
            col("Address bar", &[("input", "Background", "Path box and search bar"), ("input-border", "Border", "Path box and search bar edges")]),
            sl("Address bar corners", "box-radius", 0.0, 16.0, "Box corners"),
            col("Folder in the path", &[("path-hover", "Mouse over", "Path, under the mouse")]),
            ch("Folder you\u{2019}re in", "path-current", &[("box", "Filled", "In a box"), ("bold", "Bold", ""), ("plain", "Plain", "")], "Current folder"),
            ch("Sign between folders", "path-separator", &[("chevron", "\u{203a}", ""), ("slash", "/", ""), ("backslash", "\\", "")], "Path separator"),
            col(
                "Back, forward, up, refresh",
                &[
                    ("tool-hover", "Mouse over", "Toolbar buttons, under the mouse"),
                    ("tool-pressed", "Pressed", "Toolbar buttons, pressed"),
                    ("tool-border", "Border", "Toolbar button edge, under the mouse"),
                ],
            ),
            ch("Sort and View show", "toolbar-buttons", &[("icons", "Icons", ""), ("words", "Words", ""), ("both", "Both", "Icons and words")], "Buttons show"),
            sw("Words in capitals", "button-capitals", "").when("toolbar-buttons", "!icons"),
            col("Buttons", &[("button", "Background", "Buttons and current folder box"), ("button-hover", "Mouse over", "Buttons, under the mouse"), ("button-text", "Text", "Button text")]),
            sl("Button corners", "button-radius", 0.0, 16.0, ""),
            col("Line under the toolbar", &[("toolbar-line", "", "Toolbar bottom line")]),
            sl("Line thickness", "toolbar-line-width", 0.0, 6.0, "Bottom line width"),
        ],
    },
    Part {
        id: "sidebar",
        name: "Sidebar",
        icon: lucide::PANEL_LEFT,
        rows: &[
            sl("Sidebar width", "sidebar-width", 140.0, 400.0, ""),
            col("Sidebar colour", &[("sidebar", "Background", "Sidebar background"), ("sidebar-text", "Text", "Sidebar text"), ("panel-header-text", "Headings", "Sidebar heading text")]),
            col(
                "Selected place",
                &[
                    ("sidebar-selection", "Background", "Sidebar selected place"),
                    ("sidebar-selection-text", "Text", "Sidebar selected place text"),
                    ("sidebar-selection-edge", "Line beside it", "Sidebar selection line"),
                ],
            ),
            sl("Line thickness", "sidebar-selection-edge-width", 0.0, 6.0, "Sidebar line width").when("selection-lines", "true"),
            sl("Row height", "sidebar-row-height", 20.0, 40.0, "Sidebar row height"),
            sl("Text size", "sidebar-text-size", -2.0, 4.0, "Sidebar text size"),
            sl("Icon size", "sidebar-icon-size", 12.0, 32.0, "Sidebar icon size"),
            ch("Icons", "sidebar-icons", &[("simple", "Simple", ""), ("windows", "Windows\u{2019} own", "")], "Sidebar icons"),
            col("Recycle Bin and Settings", &[("bin-icon", "Recycle Bin", "Recycle Bin icon colour"), ("settings-icon", "Settings", "Settings icon colour")]).note("The colour of their icons"),
            sl("Space beside the rows", "sidebar-margin", 0.0, 16.0, "").note("From the window to the row"),
            sl("Distance from the edge", "sidebar-indent", 4.0, 40.0, "Indent").note("From the row\u{2019}s edge to its icon"),
            ch("Headings", "sidebar-headings", &[("shown", "Shown", ""), ("capitals", "CAPITALS", ""), ("hidden", "Hidden", "")], ""),
            ch("Groups in boxes", "sidebar-style", &[("plain", "Off", "Plain"), ("panels", "On", "Panels")], "Sidebar style"),
            col("Group box", &[("sidebar-panel", "Background", "Sidebar group boxes"), ("panel-header", "Behind the heading", "Sidebar group box heading bar")]).when("sidebar-style", "panels"),
            ch("Drive space bar", "drive-bars", &[("always", "Always", ""), ("full", "When nearly full", ""), ("never", "Never", "")], "Drive bars"),
            col("Drive space colour", &[("usage-fill", "Used space", "Drive bar fill"), ("usage-bar", "Free", "Drive bar")]),
            sl("Drive space bar thickness", "drive-bar-height", 1.0, 10.0, "Drive bar thickness"),
            ch("Eject button", "eject-button", &[("always", "Always", ""), ("hover", "Mouse over", ""), ("never", "Never", "")], ""),
        ],
    },
    Part {
        id: "files",
        name: "File list",
        icon: lucide::LIST,
        rows: &[
            col("File list background", &[("panel", "", "Background, also details panel")]).note("Also the details panel"),
            sl("Row height", "row-height", 24.0, 36.0, "File list row height"),
            sl("Text size", "list-text-size", -2.0, 4.0, "File list text size"),
            sl("Icon size", "list-icon-size", 12.0, 32.0, "File list icon size"),
            ch("Between rows", "list-rows", &[("nothing", "Nothing", ""), ("lines", "Lines", ""), ("stripes", "Stripes", "")], "Lines between rows"),
            sw("Lines between columns", "column-lines", "Show lines down the columns"),
            sw("Folder names in bold", "folders-bold", ""),
            col("Column titles", &[("list-header", "Background", "Column titles bar"), ("list-header-text", "Text", "Column title text"), ("column-line", "Lines between", "Lines between column titles")])
                .note("Name, Date modified, Size"),
            sl("Column titles height", "column-titles-height", 20.0, 48.0, ""),
            ch("Column titles text", "column-titles-weight", &[("regular", "Normal", "Regular"), ("semibold", "Semi-bold", ""), ("bold", "Bold", "")], "Column titles boldness"),
        ],
    },
    Part {
        id: "select",
        name: "Selected files",
        icon: lucide::MOUSE_POINTER_CLICK,
        rows: &[
            col("Selected file", &[("selection", "Background", "File list selected rows"), ("selection-text", "Text", "File list selected row text")]),
            col("File under the mouse", &[("hover", "Background", "Rows under the mouse")]),
            ch("Selected file shape", "selection-look", &[("band", "Full width", "Straight band"), ("rounded", "Rounded", ""), ("outline", "Outline only", "Outline")], "Selected row look"),
            ch("Under the mouse", "hover-look", &[("fill", "Filled", ""), ("outline", "Outline only", "Outline"), ("none", "Nothing", "")], "Hover look"),
            sl("Corners", "row-radius", 0.0, 16.0, "Row corners"),
            sw("Selected name in bold", "selection-bold", ""),
            col("Outline colour", &[("selection-border", "", "Border round Band rows")]).when("selection-look", "band"),
            sw("Coloured line beside it", "selection-lines", "Show selection line"),
            ch("Line side", "selection-line", &[("left", "Left", ""), ("right", "Right", ""), ("under", "Underneath", "")], "Selection line side").when("selection-lines", "true"),
            col("Line colour", &[("selection-edge", "", "File list selection line")]).when("selection-lines", "true"),
            sl("Line thickness", "selection-edge-width", 0.0, 6.0, "File list line width").when("selection-lines", "true"),
        ],
    },
    Part {
        id: "scroll",
        name: "Scroll bars",
        icon: lucide::ARROW_UP_DOWN,
        rows: &[
            col("Scroll bar", &[("scrollbar", "Normal", "Scroll bars"), ("scrollbar-hover", "Mouse over", "Scroll bars, under the mouse")]),
            col("Behind the scroll bar", &[("scrollbar-track", "Background", "Scroll bar track"), ("scrollbar-border", "Border", "Scroll bar edges")]),
            sl("Scroll bar width", "scrollbar-width", 4.0, 18.0, ""),
            ch("Ends", "scrollbar-ends", &[("round", "Round", ""), ("square", "Square", "")], "Scroll bar ends"),
            ch("Show in the file list", "scrollbar-show", SHOW, "File list scroll bar"),
            ch("Show in the sidebar", "sidebar-scrollbar-show", SHOW, "Sidebar scroll bar"),
            sl("Space from the edge", "scrollbar-gap", 0.0, 8.0, ""),
            sw("Ridges in the middle", "scrollbar-grip", "Show grip lines"),
            col("Ridge colour", &[("scrollbar-grip-lines", "", "Grip lines")]).when("scrollbar-grip", "true"),
        ],
    },
    Part {
        id: "status",
        name: "Status bar",
        icon: lucide::PANEL_BOTTOM,
        rows: &[
            sl("Status bar height", "status-bar-height", 18.0, 36.0, ""),
            col("Status bar", &[("status-bar", "Background", "Status bar"), ("status-text", "Text", "Status bar text"), ("status-line", "Line above it", "Status bar top line")]),
        ],
    },
    Part {
        id: "menus",
        name: "Menus",
        icon: lucide::MENU,
        rows: &[
            col("Menu", &[("menu", "Background", "Menu background"), ("menu-text", "Text", "Menu text"), ("menu-border", "Border", "Menu edges")]),
            col("Item under the mouse", &[("menu-selection", "Background", "Menu item under the mouse"), ("menu-selection-text", "Text", "Menu hover text")]),
            ch("Item highlight", "menu-pick", &[("accent", "Solid", "Accent colour"), ("tint", "Soft", "Light tint"), ("tint-line", "Soft with a line", "Tint and line")], "Menu hover look"),
            sl("Row height", "menu-row-height", 18.0, 40.0, "Menu row height"),
            sl("Corners", "menu-radius", 0.0, 12.0, "Menu corners"),
            sw("Shadow", "menu-shadow", "Menu shadow"),
            ch("Between groups", "menu-groups", &[("line", "Line", ""), ("space", "Space", "")], "Menu dividers"),
            ch("Windows\u{2019} own menus", "menus", &[("dark", "Dark", ""), ("light", "Light", "")], "Right-click menus"),
        ],
    },
    Part {
        id: "old",
        name: "Old Windows",
        icon: HISTORY,
        rows: &[
            ch("Look like", "era", &[("none", "Off", ""), ("98", "98", "Windows 98"), ("2000", "2000", "Windows 2000"), ("xp", "XP", "Windows XP"), ("7", "7", "Windows 7")], "Old Windows look"),
            ch("Button look", "buttons", &[("flat", "Flat", ""), ("liquid", "Glossy", "")], "Button style"),
            sw("Raised 3D edges", "bevels", "3D edges"),
            col("Light side of 3D edges", &[("bevel-highlight", "Outside", "Outer light edge"), ("bevel-light", "Inside", "Inner light edge")]).when("bevels", "true"),
            col("Dark side of 3D edges", &[("bevel-dark", "Outside", "Outer shadow edge"), ("bevel-shadow", "Inside", "Inner shadow edge")]).when("bevels", "true"),
            col("Shine", &[("title-gloss", "Title bar", "Title bar shine, top half"), ("highlight", "Shiny top edge", "Bar and tab shine")]),
            col("Round back and forward buttons", &[("back-button", "", "Back and forward glass buttons")]),
            sl("See-through title bar", "see-through", 0.0, 90.0, "Glass see-through").when("era", "7"),
        ],
    },
];

/// What "Simple" has: a part and one of its rows.
pub const SIMPLE: [(&str, &str); 11] = [
    ("window", "Light or dark"),
    ("window", "Accent colour"),
    ("window", "Window background"),
    ("files", "File list background"),
    ("window", "Text colour"),
    ("window", "Corners"),
    ("window", "Corner roundness"),
    ("window", "Text size"),
    ("files", "Row height"),
    ("wallpaper", "Picture"),
    ("wallpaper", "See-through window"),
];

/// Lucide's "panel-top" and "history" (only used here).
const PANEL_TOP: lucide::Icon = &[
    &[(5.0, 3.0), (19.0, 3.0), (20.41, 3.59), (21.0, 5.0), (21.0, 19.0), (20.41, 20.41), (19.0, 21.0), (5.0, 21.0), (3.59, 20.41), (3.0, 19.0), (3.0, 5.0), (3.59, 3.59), (5.0, 3.0)],
    &[(3.0, 9.0), (21.0, 9.0)],
];
const HISTORY: lucide::Icon = &[
    &[
        (3.0, 12.0), (3.31, 14.33), (4.21, 16.5), (5.64, 18.36), (7.5, 19.79), (9.67, 20.69), (12.0, 21.0), (14.33, 20.69), (16.5, 19.79), (18.36, 18.36), (19.79, 16.5), (20.69, 14.33),
        (21.0, 12.0), (20.69, 9.67), (19.79, 7.5), (18.36, 5.64), (16.5, 4.21), (14.33, 3.31), (12.0, 3.0), (9.5, 3.35), (7.2, 4.35), (5.26, 5.74), (3.0, 8.0),
    ],
    &[(3.0, 3.0), (3.0, 8.0), (8.0, 8.0)],
    &[(12.0, 7.0), (12.0, 12.0), (16.0, 14.0)],
];

/// A row by its place: which part, and which of its rows.
pub type At = (usize, usize);

pub fn part_at(id: &str) -> usize {
    PARTS.iter().position(|p| p.id == id).unwrap_or(0)
}

pub fn get(at: At) -> &'static Row {
    &PARTS[at.0].rows[at.1]
}

/// Every row, part by part.
pub fn all() -> impl Iterator<Item = At> {
    PARTS.iter().enumerate().flat_map(|(p, part)| (0..part.rows.len()).map(move |r| (p, r)))
}

/// Simple's rows.
pub fn simple() -> Vec<At> {
    SIMPLE
        .iter()
        .filter_map(|(part, name)| {
            let p = part_at(part);
            PARTS[p].rows.iter().position(|r| r.name == *name).map(|r| (p, r))
        })
        .collect()
}

/// What colour `key` is called: its row's name, and its own after it ("Text colour: Quiet").
pub fn colour_name(key: &str) -> Option<String> {
    all().find_map(|at| {
        let row = get(at);
        let Kind::Colours(list) = row.kind else { return None };
        list.iter().find(|c| c.0 == key).map(|c| if matches!(c.1, "" | "Colour") || list.len() == 1 { row.name.to_string() } else { format!("{}: {}", row.name, c.1) })
    })
}

/// Whether the search `typed` finds row `at`: by its part, its name, what it was called before, its
/// colours and choices (and what those were called), or how the skin writes it.
pub fn found(at: At, typed: &str) -> bool {
    let want = typed.trim().to_lowercase().replace('\'', "\u{2019}");
    let row = get(at);
    let has = |t: &str| t.to_lowercase().replace('\'', "\u{2019}").contains(&want);
    let lists = match row.kind {
        Kind::Colours(l) | Kind::Choice(l) | Kind::List(l) => l,
        _ => &[],
    };
    has(PARTS[at.0].name) || [row.name, row.was, row.note, super::values::written_key(row.key)].iter().any(|t| has(t)) || lists.iter().any(|(k, n, was)| has(k) || has(n) || has(was))
}
