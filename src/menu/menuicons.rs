//! The little line icons beside Glint's own words in every menu ([`dress`]). The lines are lucide.rs's, drawn here in one colour at the menu's own
//! DPI.
//!
//! skinmenu.rs draws them in popup menus ([`draw`]), droplist.rs in the ones Glint draws whole; in
//! Windows' contrast themes popup.rs puts them on the items as pictures. The pictures made are kept, so a
//! menu opens as fast the hundredth time as one without icons.

use std::cell::RefCell;
use std::collections::HashMap;

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{AlphaBlend, CreateCompatibleDC, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION, HBITMAP, HDC, HGDIOBJ};

use crate::menu::lucide;
use crate::theme::Color;
use crate::ui::MenuItem;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MenuIcon {
    Open,
    NewTab,
    NewWindow,
    OtherSide,
    CopyAcross,
    MoveAcross,
    OpenWith,
    Folder,
    NewFolder,
    Star,
    Tag,
    Remove,
    Cut,
    Copy,
    Paste,
    CopyPath,
    Extract,
    Compress,
    /// One kind of archive in Compress's list.
    Archive,
    Convert,
    /// One picture format in Convert's list, and its PDF.
    Picture,
    Document,
    Rename,
    Delete,
    DeleteForever,
    Pin,
    Terminal,
    Properties,
    More,
    View,
    Sort,
    Group,
    Refresh,
    Undo,
    Redo,
    NewText,
    Twins,
    Eye,
    SelectAll,
    Name,
    Date,
    Created,
    Kind,
    Size,
    Dimensions,
    Duration,
    Up,
    Down,
    Rules,
    Edit,
    ExtraLarge,
    Large,
    Medium,
    Tree,
    List,
    Rows,
    Sidebar,
    StatusBar,
    Palette,
    Settings,
    About,
    Leave,
    Workspace,
    Save,
    Git,
    Note,
    Search,
    Back,
    Forward,
    Details,
    LightDark,
    /// At an item's right end: it's chosen, it opens a side list.
    Tick,
    Opens,
}

impl MenuIcon {
    /// Its lines, on Lucide's grid.
    pub fn lines(self) -> lucide::Icon {
        match self {
            MenuIcon::Open => lucide::SQUARE_ARROW_OUT_UP_RIGHT,
            MenuIcon::NewTab => lucide::SQUARE_PLUS,
            MenuIcon::NewWindow => lucide::APP_WINDOW,
            MenuIcon::OtherSide => lucide::COLUMNS_2,
            MenuIcon::CopyAcross => lucide::COPY_PLUS,
            MenuIcon::MoveAcross => lucide::MOVE_RIGHT,
            MenuIcon::OpenWith => lucide::LAYOUT_GRID,
            MenuIcon::Folder => lucide::FOLDER_OPEN,
            MenuIcon::NewFolder => lucide::FOLDER_PLUS,
            MenuIcon::Star => lucide::STAR,
            MenuIcon::Tag => lucide::TAG,
            MenuIcon::Remove => lucide::X,
            MenuIcon::Cut => lucide::SCISSORS,
            MenuIcon::Copy => lucide::COPY,
            MenuIcon::Paste => lucide::CLIPBOARD_PASTE,
            MenuIcon::CopyPath => lucide::CLIPBOARD_COPY,
            MenuIcon::Extract => lucide::FOLDER_OUTPUT,
            MenuIcon::Compress => lucide::ARCHIVE,
            MenuIcon::Archive => lucide::FILE_ARCHIVE,
            MenuIcon::Convert => lucide::ARROW_LEFT_RIGHT,
            MenuIcon::Picture => lucide::IMAGE,
            MenuIcon::Document => lucide::FILE_TEXT,
            MenuIcon::Rename => lucide::TEXT_CURSOR_INPUT,
            MenuIcon::Delete => lucide::TRASH,
            MenuIcon::DeleteForever => lucide::TRASH_OFF,
            MenuIcon::Pin => lucide::PIN,
            MenuIcon::Terminal => lucide::SQUARE_TERMINAL,
            MenuIcon::Properties => lucide::WRENCH,
            MenuIcon::More => lucide::ELLIPSIS,
            MenuIcon::View => lucide::LAYOUT_LIST,
            MenuIcon::Sort => lucide::ARROW_UP_DOWN,
            MenuIcon::Group => lucide::LIST_TREE,
            MenuIcon::Refresh => lucide::ROTATE_CW,
            MenuIcon::Undo => lucide::UNDO_2,
            MenuIcon::Redo => lucide::REDO_2,
            MenuIcon::NewText => lucide::FILE_PLUS,
            MenuIcon::Twins => lucide::FILES,
            MenuIcon::Eye => lucide::EYE,
            MenuIcon::SelectAll => lucide::SQUARE_CHECK,
            MenuIcon::Name => lucide::TYPE,
            MenuIcon::Date => lucide::CALENDAR,
            MenuIcon::Created => lucide::CALENDAR_PLUS,
            MenuIcon::Kind => lucide::SHAPES,
            MenuIcon::Size => lucide::HARD_DRIVE,
            MenuIcon::Dimensions => lucide::SCALING,
            MenuIcon::Duration => lucide::CLOCK,
            MenuIcon::Up => lucide::ARROW_UP,
            MenuIcon::Down => lucide::ARROW_DOWN,
            MenuIcon::Rules => lucide::LIST_CHECKS,
            MenuIcon::Edit => lucide::PENCIL,
            MenuIcon::ExtraLarge => lucide::SQUARE,
            MenuIcon::Large => lucide::GRID_2X2,
            MenuIcon::Medium => lucide::GRID_3X3,
            MenuIcon::Tree => lucide::FOLDER_TREE,
            MenuIcon::List => lucide::LIST,
            MenuIcon::Rows => lucide::ROWS_3,
            MenuIcon::Sidebar => lucide::PANEL_LEFT,
            MenuIcon::StatusBar => lucide::PANEL_BOTTOM,
            MenuIcon::Palette => lucide::PALETTE,
            MenuIcon::Settings => lucide::SETTINGS,
            MenuIcon::About => lucide::INFO,
            MenuIcon::Leave => lucide::LOG_OUT,
            MenuIcon::Workspace => lucide::LAYERS,
            MenuIcon::Save => lucide::SAVE,
            MenuIcon::Git => lucide::GIT_BRANCH,
            MenuIcon::Note => lucide::MESSAGE_SQUARE,
            MenuIcon::Search => lucide::SEARCH,
            MenuIcon::Back => lucide::ARROW_LEFT,
            MenuIcon::Forward => lucide::ARROW_RIGHT,
            MenuIcon::Details => lucide::PANEL_RIGHT,
            MenuIcon::LightDark => lucide::SUN_MOON,
            MenuIcon::Tick => lucide::CHECK,
            MenuIcon::Opens => lucide::CHEVRON_RIGHT,
        }
    }
}

/// The icon for an item's words: the same words have the same icon in every menu.
pub fn of(words: &str) -> Option<MenuIcon> {
    Some(match words {
        "Open" => MenuIcon::Open,
        "New tab" | "Open in new tab" | "Open in new tabs" | "Add to open tabs" => MenuIcon::NewTab,
        "New window" => MenuIcon::NewWindow,
        "Open on the other side" | "Split view" | "Close split view" | "Switch pane" => MenuIcon::OtherSide,
        "Copy to the other side" => MenuIcon::CopyAcross,
        "Move to the other side" => MenuIcon::MoveAcross,
        "Open with" => MenuIcon::OpenWith,
        "Open file location" | "Open original location" | "Show in folder" | "Open in File Explorer" | "Show in File Explorer" | "Folders first" => MenuIcon::Folder,
        "Add to Favourites" | "Remove from Favourites" | "Show in Quick access" => MenuIcon::Star,
        "Tag" => MenuIcon::Tag,
        "Remove tag" | "Remove from Quick access" | "Remove from sidebar" | "Hide from sidebar" | "Close tab" | "Close other tabs" | "None" => MenuIcon::Remove,
        "Cut" => MenuIcon::Cut,
        "Copy" | "Duplicate tab" => MenuIcon::Copy,
        "Paste" | "Paste into folder" => MenuIcon::Paste,
        "Copy path" | "Copy paths" | "Copy folder path" | "Copy original location" | "Copy original locations" => MenuIcon::CopyPath,
        "Extract here" | "Extract selected" | "Extract all" => MenuIcon::Extract,
        "Compress" | "Create archive" => MenuIcon::Compress,
        "To zip" | "To 7z" | "To rar" => MenuIcon::Archive,
        "Convert" => MenuIcon::Convert,
        "Rename" | "Rename all" => MenuIcon::Rename,
        "Delete" | "Remove" | "Empty Recycle Bin" | "Show Recycle Bin" => MenuIcon::Delete,
        "Delete permanently" => MenuIcon::DeleteForever,
        "Pin to sidebar" | "Unpin from sidebar" | "Pin current folder" | "Unpin current folder" | "Pin tab" | "Unpin tab" => MenuIcon::Pin,
        "Open in terminal" => MenuIcon::Terminal,
        "Properties" => MenuIcon::Properties,
        "Show more options" => MenuIcon::More,
        "View" => MenuIcon::View,
        "Sort by" => MenuIcon::Sort,
        "Group by" => MenuIcon::Group,
        "Refresh" => MenuIcon::Refresh,
        "Undo" | "Restore" | "Restore all" | "Reopen closed tab" => MenuIcon::Undo,
        "Redo" => MenuIcon::Redo,
        "New folder" => MenuIcon::NewFolder,
        "New text file" => MenuIcon::NewText,
        "Find duplicates" | "Select extra copies" => MenuIcon::Twins,
        "Show hidden files" | "Stop showing hidden files" => MenuIcon::Eye,
        "Select all" | "Select by pattern" => MenuIcon::SelectAll,
        "Name" => MenuIcon::Name,
        "Date modified" | "Date deleted" | "Date format" => MenuIcon::Date,
        "Date created" => MenuIcon::Created,
        "Type" => MenuIcon::Kind,
        "Size" | "Folder sizes" | "Turn on folder sizes" | "Turn off folder sizes" | "Size format" | "Disk space" => MenuIcon::Size,
        "Image dimensions" | "Row size" | "Icon size" => MenuIcon::Dimensions,
        "Duration" => MenuIcon::Duration,
        "Ascending" | "Go up" | "Move up" | "Move line up" => MenuIcon::Up,
        "Descending" | "Move down" | "Move line down" => MenuIcon::Down,
        "Sort rules" | "View rules" | "Turn on sort rules" | "Turn off sort rules" | "Turn on view rules" | "Turn off view rules" => MenuIcon::Rules,
        "Edit folder rules" | "Edit path" | "Type a path" => MenuIcon::Edit,
        "Extra large icons" => MenuIcon::ExtraLarge,
        "Large icons" => MenuIcon::Large,
        "Medium icons" => MenuIcon::Medium,
        "Tree" => MenuIcon::Tree,
        "List" => MenuIcon::List,
        "Details" => MenuIcon::Rows,
        "Back" => MenuIcon::Back,
        "Forward" => MenuIcon::Forward,
        "Light/dark mode" => MenuIcon::LightDark,
        "Sidebar" | "Show sidebar" | "Hide sidebar" => MenuIcon::Sidebar,
        "Show details panel" | "Hide details panel" => MenuIcon::Details,
        "Status bar" | "Show status bar" | "Hide status bar" => MenuIcon::StatusBar,
        "Git status" => MenuIcon::Git,
        "File extensions" => MenuIcon::Document,
        "Settings" | "Settings by name" => MenuIcon::Settings,
        "Edit skins" | "Change skin" => MenuIcon::Palette,
        "About Glint" | "Help" => MenuIcon::About,
        "Exit Glint" | "Leave workspace" => MenuIcon::Leave,
        "Workspaces" | "Show Workspaces" => MenuIcon::Workspace,
        "Save tabs as a workspace" => MenuIcon::Save,
        "Make it a note" | "Make it a rule again" => MenuIcon::Note,
        "Suggest words" | "Zoom in" | "Search bar" | "Search subfolders" | "Stop searching subfolders" => MenuIcon::Search,
        w if w.starts_with("Extract to ") => MenuIcon::Extract,
        w if w.starts_with("Save changes to ") => MenuIcon::Save,
        _ => return None,
    })
}

/// Gives every item its icon, in the side lists too, but not one that has its own or a dot.
/// (Not for a menu of the user's own names: a folder called "Copy" is no copying.)
pub fn dress(items: &mut [MenuItem]) {
    for item in items {
        if item.icon.is_none() && item.dot.is_none() {
            item.icon = of(item.label.split('\t').next().unwrap_or(""));
        }
        dress(&mut item.submenu);
    }
}

/// How much of each pixel of a `side` x `side` picture the icon covers (0 to 1), top row first.
/// `side` is 16 DIPs in pixels.
fn mask(icon: MenuIcon, side: usize) -> Vec<f32> {
    let k = side as f32 / lucide::GRID;
    let half = lucide::PEN * k / 2.0;
    let mut out = vec![0.0f32; side * side];
    for ends in icon.lines().iter().flat_map(|line| line.windows(2)) {
        let ((ax, ay), (bx, by)) = ((ends[0].0 * k, ends[0].1 * k), (ends[1].0 * k, ends[1].1 * k));
        let (dx, dy) = (bx - ax, by - ay);
        let long = (dx * dx + dy * dy).max(1e-6);
        // (Only the pixels it can reach.)
        let span = |a: f32, b: f32| ((a.min(b) - half - 1.0).max(0.0) as usize, ((a.max(b) + half + 1.0).ceil() as usize).min(side));
        let ((x0, x1), (y0, y1)) = (span(ax, bx), span(ay, by));
        for row in y0..y1 {
            for col in x0..x1 {
                let (x, y) = (col as f32 + 0.5, row as f32 + 0.5);
                let t = (((x - ax) * dx + (y - ay) * dy) / long).clamp(0.0, 1.0);
                let far = (x - ax - t * dx).hypot(y - ay - t * dy);
                let o = &mut out[row * side + col];
                *o = o.max((half + 0.5 - far).clamp(0.0, 1.0));
            }
        }
    }
    out
}

/// The icon's pixels in `ink` (see-through as `ink` is): see-through, red, green and blue from the
/// top byte down, the colours already times the see-through, as Windows wants them.
fn pixels(icon: MenuIcon, side: usize, ink: Color) -> Vec<u32> {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    mask(icon, side)
        .into_iter()
        .map(|cover| {
            let a = cover * ink.a.clamp(0.0, 1.0);
            (byte(a) << 24) | (byte(a * ink.r) << 16) | (byte(a * ink.g) << 8) | byte(a * ink.b)
        })
        .collect()
}

/// How many pixels an icon is across at `scale`.
pub fn side_at(scale: f32) -> usize {
    (16.0 * scale).round().max(1.0) as usize
}

/// More pictures than this and they're made again (every icon in a few colours and sizes fits; a
/// skin being edited could otherwise go on adding colours).
const MOST_KEPT: usize = 400;

thread_local! {
    /// The pictures made so far, by icon, size and colour.
    static KEPT: RefCell<HashMap<(MenuIcon, usize, u32, u8), HBITMAP>> = RefCell::new(HashMap::new());
}

/// The icon as a picture in `ink`, `side` pixels across. It stays this module's: don't delete it.
pub fn picture(icon: MenuIcon, side: usize, ink: Color) -> Option<HBITMAP> {
    let key = (icon, side, ink.to_colorref(), (ink.a.clamp(0.0, 1.0) * 255.0).round() as u8);
    KEPT.with(|kept| {
        let mut kept = kept.borrow_mut();
        if let Some(&p) = kept.get(&key) {
            return Some(p);
        }
        let made = crate::menu::popup::picture_of(side, side, &pixels(icon, side, ink))?;
        kept.insert(key, made);
        Some(made)
    })
}

/// Lets the pictures go when there are too many. Only while no menu is open: an open one uses them.
pub fn tidy() {
    KEPT.with(|kept| {
        let mut kept = kept.borrow_mut();
        if kept.len() > MOST_KEPT {
            for (_, p) in kept.drain() {
                // SAFETY: a picture made in `picture`, in no menu any more.
                let _ = unsafe { DeleteObject(HGDIOBJ(p.0)) };
            }
        }
    });
}

/// Draws the icon in `ink` with its top left corner at (x, y).
///
/// # Safety
/// `dc` must be a live DC.
pub unsafe fn draw(dc: HDC, icon: MenuIcon, x: i32, y: i32, side: usize, ink: Color) {
    let Some(p) = picture(icon, side, ink) else { return };
    let n = side as i32;
    // SAFETY: as for this function; the picture stays this module's.
    unsafe { blend(dc, p, (n, n), RECT { left: x, top: y, right: x + n, bottom: y + n }, 255) };
}

/// Lays the picture `p` (`size` pixels) over `to`, `strength` (0 to 255) of it.
///
/// # Safety
/// `dc` must be a live DC and `p` a live 32-bit picture, in no DC.
pub unsafe fn blend(dc: HDC, p: HBITMAP, size: (i32, i32), to: RECT, strength: u8) {
    // SAFETY: the DC made here is let go of here, with its own bitmap back in it.
    unsafe {
        let from = CreateCompatibleDC(Some(dc));
        if from.is_invalid() {
            return;
        }
        let old = SelectObject(from, HGDIOBJ(p.0));
        let how = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: strength, AlphaFormat: AC_SRC_ALPHA as u8 };
        let _ = AlphaBlend(dc, to.left, to.top, to.right - to.left, to.bottom - to.top, from, 0, 0, size.0, size.1, how);
        SelectObject(from, old);
        let _ = DeleteDC(from);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [MenuIcon; 73] = [
        MenuIcon::Open, MenuIcon::NewTab, MenuIcon::NewWindow, MenuIcon::OtherSide, MenuIcon::CopyAcross, MenuIcon::MoveAcross, MenuIcon::OpenWith,
        MenuIcon::Folder, MenuIcon::NewFolder, MenuIcon::Star, MenuIcon::Tag, MenuIcon::Remove, MenuIcon::Cut, MenuIcon::Copy, MenuIcon::Paste,
        MenuIcon::CopyPath, MenuIcon::Extract, MenuIcon::Compress, MenuIcon::Archive, MenuIcon::Rename, MenuIcon::Delete, MenuIcon::DeleteForever, MenuIcon::Pin,
        MenuIcon::Terminal, MenuIcon::Properties, MenuIcon::More, MenuIcon::View, MenuIcon::Sort, MenuIcon::Group, MenuIcon::Refresh, MenuIcon::Undo,
        MenuIcon::Redo, MenuIcon::NewText, MenuIcon::Twins, MenuIcon::Eye, MenuIcon::SelectAll, MenuIcon::Convert, MenuIcon::Picture, MenuIcon::Document,
        MenuIcon::Name, MenuIcon::Date, MenuIcon::Created, MenuIcon::Kind, MenuIcon::Size, MenuIcon::Dimensions, MenuIcon::Duration, MenuIcon::Up, MenuIcon::Down, MenuIcon::Rules, MenuIcon::Edit, MenuIcon::ExtraLarge, MenuIcon::Large, MenuIcon::Medium, MenuIcon::Tree, MenuIcon::List, MenuIcon::Rows, MenuIcon::Sidebar, MenuIcon::StatusBar, MenuIcon::Palette, MenuIcon::Settings, MenuIcon::About, MenuIcon::Leave, MenuIcon::Workspace, MenuIcon::Save, MenuIcon::Git, MenuIcon::Note, MenuIcon::Search, MenuIcon::Back, MenuIcon::Forward,
        MenuIcon::Details, MenuIcon::LightDark, MenuIcon::Tick, MenuIcon::Opens,
    ];

    #[test]
    fn icons_are_whole_at_every_size_and_no_two_are_the_same() {
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0, 3.0] {
            let side = side_at(scale);
            let mut seen: Vec<Vec<u32>> = Vec::new();
            for icon in ALL {
                let px = pixels(icon, side, Color::hex(0xffffff));
                assert_eq!(px.len(), side * side);
                // Really there, and mostly see-through (lines, not a block).
                let covered = px.iter().filter(|&&p| p >> 24 > 128).count();
                assert!(covered >= side / 3 && covered < side * side * 2 / 3, "{icon:?} at {scale}: {covered}");
                // No colour is more than its see-through allows (Windows draws it wrong otherwise).
                assert!(px.iter().all(|&p| (p >> 16 & 0xff).max(p >> 8 & 0xff).max(p & 0xff) <= p >> 24), "{icon:?}");
                assert!(!seen.contains(&px), "{icon:?} looks like another one");
                seen.push(px);
            }
        }
    }

    #[test]
    fn a_dimmed_icon_is_the_same_shape_and_fainter() {
        let full = pixels(MenuIcon::Copy, 16, Color::hex(0));
        let dim = pixels(MenuIcon::Copy, 16, Color::hex(0).with_alpha(0.4));
        for (f, d) in full.iter().zip(&dim) {
            assert_eq!(f >> 24 == 0, d >> 24 == 0);
            assert!(d >> 24 <= 102);
        }
    }

    #[test]
    fn a_picture_is_made_once() {
        let a = picture(MenuIcon::Eye, 16, Color::hex(0xffffff)).expect("a picture");
        assert_eq!(picture(MenuIcon::Eye, 16, Color::hex(0xffffff)), Some(a));
        assert_ne!(picture(MenuIcon::Eye, 16, Color::hex(0)), Some(a), "another colour");
        assert_ne!(picture(MenuIcon::Eye, 24, Color::hex(0xffffff)), Some(a), "another size");
    }
}
