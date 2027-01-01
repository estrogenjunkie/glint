//! What Disk space's views draw: a drive, a folder, a file, the small things of a folder together,
//! the Recycle Bin. Each knows its size, where it opens and its right-click menu, so every view
//! does the same with it. Also the colours, and boxes laid out by size.

use crate::diskpage::diskspace::{Kind, Look, Node, What, GAME_FOLDERS};
use crate::folder;
use crate::menu::menuicons::MenuIcon;
use crate::fileops::recycle;
use crate::theme::{Color, Theme};
use crate::ui::{Command, MenuItem, Rect};

/// Picks of the right-click menu.
pub const PICK_OPEN: u32 = 1;
pub const PICK_NEW_TAB: u32 = 2;
pub const PICK_SHOW: u32 = 3;
pub const PICK_COPY_PATH: u32 = 4;
pub const PICK_DELETE: u32 = 5;
pub const PICK_PROPERTIES: u32 = 6;
pub const PICK_ZOOM: u32 = 7;

/// What a folder's small files and folders are called together.
pub const SMALLER: &str = "Smaller items";

/// Folders at the top of the drive Windows needs: not deleted from here.
const NEEDED: [&str; 8] = ["windows", "users", "program files", "program files (x86)", "programdata", "system volume information", "recovery", "boot"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Is {
    Drive,
    Folder,
    File,
    /// What is too small to list in the folder at `rel`.
    Small,
    Bin,
    System,
}

/// One thing on a drive.
#[derive(Clone, Debug, PartialEq)]
pub struct Thing {
    /// "C:\\".
    pub drive: String,
    /// Its place inside the drive ("Users\\me").
    pub rel: String,
    pub is: Is,
    pub name: String,
    pub size: u64,
    pub kind: Kind,
    /// When it last changed (a FILETIME, 0: unknown).
    pub date: u64,
    /// How many things in it are listed.
    pub items: usize,
}

impl Thing {
    pub fn of_node(drive: &str, rel: String, n: &Node) -> Thing {
        let is = match n.what {
            _ if rel.is_empty() => Is::Drive,
            What::Folder => Is::Folder,
            What::File => Is::File,
            What::Bin => Is::Bin,
            What::System => Is::System,
        };
        Thing { drive: drive.into(), rel, is, name: n.name.clone(), size: n.size, kind: n.kind, date: n.date, items: n.kids.len() }
    }

    /// The small things of folder `n` at `rel`, together.
    pub fn small(drive: &str, rel: &str, n: &Node) -> Thing {
        // (A drive full of games doesn't make its odds and ends games.)
        let kind = if rel.is_empty() { Kind::Other } else { n.kind };
        Thing { drive: drive.into(), rel: rel.into(), is: Is::Small, name: SMALLER.into(), size: n.rest(), kind, date: n.date, items: 0 }
    }

    /// Whether `other` is this same thing (its size may have changed).
    pub fn same(&self, other: &Thing) -> bool {
        self.is == other.is && self.drive == other.drive && self.rel.eq_ignore_ascii_case(&other.rel)
    }

    /// Whether it's something on the disk with a path of its own.
    pub fn has_path(&self) -> bool {
        !matches!(self.is, Is::Bin | Is::System)
    }

    /// Its full path (the drive's for what has none).
    pub fn path(&self) -> String {
        if self.rel.is_empty() || !self.has_path() { self.drive.clone() } else { folder::join(&self.drive, &self.rel) }
    }

    /// The path of the folder that opening it shows.
    pub fn folder(&self) -> String {
        match self.is {
            Is::Bin => recycle::LOCATION.to_string(),
            Is::File => folder::parent(&self.path()).unwrap_or_else(|| self.drive.clone()),
            _ => self.path(),
        }
    }

    /// What its button says.
    pub fn button(&self) -> &'static str {
        match self.is {
            Is::Drive | Is::System => "Open drive",
            Is::Folder | Is::Small => "Open folder",
            Is::File => "Show in folder",
            Is::Bin => "Open Recycle Bin",
        }
    }

    /// Opens its folder in Glint: a file's with the file selected.
    pub fn open(&self) -> Command {
        if self.is == Is::File { Command::ShowItem(self.path()) } else { Command::Navigate(self.folder()) }
    }

    /// Whether it may be deleted from Disk space.
    pub fn can_delete(&self) -> bool {
        let top = !self.rel.contains('\\');
        match self.is {
            Is::Folder => !(top && NEEDED.contains(&self.rel.to_lowercase().as_str())),
            Is::File => !(top && ["hiberfil.sys", "pagefile.sys", "swapfile.sys"].contains(&self.rel.to_lowercase().as_str())),
            _ => false,
        }
    }

    /// Its right-click menu (`zoom`: Tree and map can go into it).
    pub fn menu(&self, zoom: bool) -> Vec<MenuItem> {
        let mut items = vec![MenuItem::new(PICK_OPEN, "Open").icon(MenuIcon::Open)];
        if self.is != Is::File {
            items.push(MenuItem::new(PICK_NEW_TAB, "Open in new tab").icon(MenuIcon::NewTab));
        }
        if zoom {
            items.push(MenuItem::new(PICK_ZOOM, "Zoom in").icon(MenuIcon::View));
        }
        if matches!(self.is, Is::File | Is::Folder) {
            items.push(MenuItem::new(PICK_SHOW, "Show in folder").icon(MenuIcon::Folder));
        }
        if self.has_path() {
            items.push(MenuItem::separator());
            items.push(MenuItem::new(PICK_COPY_PATH, "Copy path").icon(MenuIcon::CopyPath));
        }
        if matches!(self.is, Is::File | Is::Folder) {
            items.push(MenuItem::separator());
            items.push(MenuItem::new(PICK_DELETE, "Delete").icon(MenuIcon::Delete).disabled(!self.can_delete()));
        }
        if self.has_path() {
            items.push(MenuItem::separator());
            items.push(MenuItem::new(PICK_PROPERTIES, "Properties").icon(MenuIcon::Properties));
        }
        items
    }
}

/// A place inside a place.
pub fn inside(rel: &str, name: &str) -> String {
    if rel.is_empty() { name.to_string() } else { format!("{rel}\\{name}") }
}

/// The kept things in folder `n` at `rel`, and what's left of it when that's enough to see
/// (`rest_from`: at least this much), biggest first.
pub fn things_in(drive: &str, rel: &str, n: &Node, rest_from: u64) -> Vec<Thing> {
    let mut out: Vec<Thing> = n.kids.iter().map(|k| Thing::of_node(drive, inside(rel, &k.name), k)).collect();
    if n.rest() >= rest_from.max(1) {
        let small = Thing::small(drive, rel, n);
        let at = out.iter().position(|t| t.size < small.size).unwrap_or(out.len());
        out.insert(at, small);
    }
    out
}

/// The most things All drives shows of one drive.
const MOST: usize = 80;

/// The real things on a drive, for All drives and the biggest folders: whole games, programs and
/// Windows as one each, other folders taken apart until what's left is small (or all one).
pub fn big_things(look: &Look) -> Vec<Thing> {
    let drive = look.root.as_str();
    let too_small = look.tree.size / 150;
    let worth_a_box = look.tree.size / 1000;
    let mut out: Vec<Thing> = Vec::new();
    let mut open: Vec<(String, &Node)> = vec![(String::new(), &look.tree)];
    // The biggest one is taken apart first.
    while let Some(i) = (0..open.len()).max_by_key(|&i| open[i].1.size) {
        let (rel, n) = open.swap_remove(i);
        let small = !rel.is_empty() && (n.size < too_small || out.len() + open.len() >= MOST);
        if small || is_one_thing(&rel, n) {
            out.push(Thing::of_node(drive, rel, n));
            continue;
        }
        if n.rest() >= worth_a_box {
            out.push(Thing::small(drive, &rel, n));
        }
        open.extend(n.kids.iter().map(|k| (inside(&rel, &k.name), k)));
    }
    out.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.rel.cmp(&b.rel)));
    out
}

/// Whether the item at `rel` is one thing to a person: a file, a game, a program, Windows, or a
/// folder of mostly small files.
fn is_one_thing(rel: &str, n: &Node) -> bool {
    if n.what != What::Folder || (n.kids.is_empty() && !rel.is_empty()) {
        return true;
    }
    if rel.is_empty() {
        return false;
    }
    let lower = rel.to_lowercase();
    let parent = lower.rsplit('\\').nth(1).unwrap_or("");
    let shelf = ["common", "games", "program files", "program files (x86)", "programdata", "windowsapps"];
    let game = GAME_FOLDERS.contains(&parent) && parent != "steamapps";
    lower == "windows" || shelf.contains(&parent) && !is_shelf(&lower) || game || n.rest() >= n.size / 10 * 6
}

/// Folders that only hold others' (Program Files\Epic Games).
fn is_shelf(lower: &str) -> bool {
    let name = lower.rsplit('\\').next().unwrap_or(lower);
    GAME_FOLDERS.contains(&name) || ["steam", "windowsapps", "games"].contains(&name)
}

// ---------------------------------------------------------------- colours

pub fn kind_color(k: Kind) -> Color {
    Color::hex(match k {
        Kind::Videos => 0x5fb4f0,
        Kind::Games => 0x76b900,
        Kind::Apps => 0xa98ae0,
        Kind::Windows => 0x8a8a8a,
        Kind::Pictures => 0xe88aa8,
        Kind::Music => 0x4fc3a1,
        Kind::Documents => 0xe0d36a,
        Kind::Archives => 0xe0a33a,
        Kind::Other => 0x6c6878,
    })
}

/// A box of kind `k` on the skin's panel, `strength` of the kind's colour (0 to 1).
pub fn box_color(theme: &Theme, k: Kind, strength: f32) -> Color {
    theme.panel.with_alpha(1.0).mix(kind_color(k), strength)
}

/// Words that read well on `fill`.
pub fn ink_on(fill: Color) -> Color {
    if fill.lightness() > 0.56 { Color::hex(0x15101f) } else { Color::hex(0xffffff) }
}

/// A colour by lightness, strength and hue (degrees) as the eye sees them (OKLCH), so every hue
/// looks as light as the next.
pub fn oklch(l: f32, c: f32, hue: f32) -> Color {
    let (sin, cos) = hue.to_radians().sin_cos();
    let (a, b) = (c * cos, c * sin);
    let l_ = (l + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let m_ = (l - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let s_ = (l - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    let byte = |x: f32| {
        let x = x.clamp(0.0, 1.0);
        let v = if x <= 0.003_130_8 { 12.92 * x } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 };
        (v * 255.0).round() as u32
    };
    let r = byte(4.076_741_7 * l_ - 3.307_711_6 * m_ + 0.230_969_94 * s_);
    let g = byte(-1.268_438 * l_ + 2.609_757_4 * m_ - 0.341_319_38 * s_);
    let b = byte(-0.004_196_086_3 * l_ - 0.703_418_6 * m_ + 1.707_614_7 * s_);
    Color::hex(r << 16 | g << 8 | b)
}

// ---------------------------------------------------------------- boxes by size

/// Lays `sizes` (biggest first) out in `area`, each box as big as its share and as square as it
/// can be. As many boxes as sizes.
pub fn squares(sizes: &[u64], area: Rect) -> Vec<Rect> {
    let sum: u64 = sizes.iter().sum();
    let mut out = Vec::with_capacity(sizes.len());
    let Rect { mut x, mut y, mut w, mut h } = area;
    if sum == 0 || w <= 0.0 || h <= 0.0 {
        out.resize(sizes.len(), Rect::new(x, y, 0.0, 0.0));
        return out;
    }
    let k = w as f64 * h as f64 / sum as f64;
    let mut rest = sizes;
    while !rest.is_empty() {
        let side = w.min(h).max(0.01) as f64;
        // As many as make the row's boxes squarer, not flatter.
        let (mut n, mut filled, mut worst) = (0, 0.0f64, f64::INFINITY);
        while n < rest.len() {
            let now = filled + rest[n] as f64 * k;
            let thick = now / side;
            let flat = |size: u64| {
                let long = size as f64 * k / thick;
                (long / thick).max(thick / long)
            };
            let w = flat(rest[0]).max(flat(rest[n]));
            if w > worst {
                break;
            }
            (worst, filled) = (w, now);
            n += 1;
        }
        let n = n.max(1);
        let thick = (filled / side) as f32;
        let mut along = 0.0f32;
        for &size in &rest[..n] {
            let long = if thick > 0.0 { (size as f64 * k / thick as f64) as f32 } else { 0.0 };
            out.push(if w >= h { Rect::new(x, y + along, thick, long) } else { Rect::new(x + along, y, long, thick) });
            along += long;
        }
        if w >= h {
            x += thick;
            w = (w - thick).max(0.0);
        } else {
            y += thick;
            h = (h - thick).max(0.0);
        }
        rest = &rest[n..];
    }
    out
}

/// "49%", "3.2%", and never "0%" for something that is there.
pub fn percent(part: u64, of: u64) -> String {
    let p = part as f64 / of.max(1) as f64 * 100.0;
    if p >= 9.95 {
        format!("{:.0}%", p.min(100.0))
    } else if p < 0.1 {
        "<0.1%".to_string()
    } else {
        format!("{p:.1}%")
    }
}

/// A FILETIME's day, in the person's own way ("24/10/2026"); "" when unknown.
pub fn day(date: u64) -> String {
    let full = folder::format_date_as(date, crate::settings::DateFormat::Default);
    full.split(' ').next().unwrap_or("").to_string()
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub const GB: u64 = 1024 * 1024 * 1024;

    pub fn folder(name: &str, gb: u64, kids: Vec<Node>) -> Node {
        let kind = kids.first().map(|k| k.kind).unwrap_or_default();
        Node { name: name.into(), size: gb * GB, kind, date: 133_000_000_000_000_000, kids, ..Node::default() }
    }

    pub fn file(name: &str, gb: u64, kind: Kind) -> Node {
        Node { name: name.into(), size: gb * GB, what: What::File, kind, date: 133_000_000_000_000_000, kids: Vec::new() }
    }

    /// 1000 GB, 600 used: games, a person's videos, Windows, the bin.
    pub fn sample() -> Look {
        let steam = folder("steamapps", 240, vec![folder("common", 240, vec![folder("Big game", 140, vec![file("data.pak", 100, Kind::Games)]), folder("Small game", 90, vec![file("a.pak", 85, Kind::Games)])])]);
        let me = folder("me", 190, vec![folder("Videos", 150, vec![file("film.mkv", 80, Kind::Videos), file("trip.mp4", 60, Kind::Videos)]), folder("Downloads", 30, vec![])]);
        let tree = folder("C:", 600, vec![
            folder("Steam", 240, vec![steam]),
            folder("Users", 200, vec![me]),
            folder("Windows", 80, vec![folder("WinSxS", 30, vec![])]),
            Node { name: "Recycle Bin".into(), size: 40 * GB, what: What::Bin, ..Node::default() },
            file("hiberfil.sys", 20, Kind::Windows),
        ]);
        let mut kinds = [0; 9];
        kinds[Kind::Games.index()] = 240 * GB;
        kinds[Kind::Videos.index()] = 190 * GB;
        kinds[Kind::Windows.index()] = 100 * GB;
        kinds[Kind::Other.index()] = 70 * GB;
        let mut look = Look::default();
        (look.root, look.tree, look.kinds) = ("C:\\".into(), tree, kinds);
        (look.total, look.free) = (1000 * GB, 400 * GB);
        look
    }

    #[test]
    fn boxes_fill_their_area_by_size() {
        let area = Rect::new(10.0, 20.0, 400.0, 250.0);
        let sizes = [500, 300, 100, 60, 25, 10, 5];
        let boxes = squares(&sizes, area);
        assert_eq!(boxes.len(), sizes.len());
        for (b, s) in boxes.iter().zip(sizes) {
            assert!((b.w * b.h - 100_000.0 * s as f32 / 1000.0).abs() < 1.0, "{b:?}");
            assert!(b.x >= 9.99 && b.y >= 19.99 && b.right() <= 410.1 && b.bottom() <= 270.1, "{b:?}");
        }
        for (i, a) in boxes.iter().enumerate() {
            for b in &boxes[i + 1..] {
                let over = (a.right().min(b.right()) - a.x.max(b.x)).max(0.0) * (a.bottom().min(b.bottom()) - a.y.max(b.y)).max(0.0);
                assert!(over < 1.0, "{a:?} {b:?}");
            }
        }
        assert_eq!(squares(&[0, 0], area).len(), 2);
        assert_eq!(squares(&[3, 2], Rect::new(0.0, 0.0, 0.0, 50.0)).len(), 2);
        assert!(squares(&[], area).is_empty());
    }

    #[test]
    fn big_things_are_whole_games_and_programs_but_each_video() {
        let things = big_things(&sample());
        let names: Vec<(&str, u64)> = things.iter().map(|t| (t.name.as_str(), t.size / GB)).collect();
        assert_eq!(&names[..4], [("Big game", 140), ("Small game", 90), ("film.mkv", 80), ("Windows", 80)]);
        assert!(names.contains(&("trip.mp4", 60)) && names.contains(&("Recycle Bin", 40)) && names.contains(&("Downloads", 30)));
        assert!(!names.iter().any(|n| ["Steam", "data.pak", "Users", "Videos", "WinSxS"].contains(&n.0)), "{names:?}");
        // Nothing is lost: it all adds up to what's used.
        assert_eq!(things.iter().map(|t| t.size).sum::<u64>(), 600 * GB);
    }

    #[test]
    fn each_thing_opens_its_real_place() {
        let look = sample();
        let at = |rel: &str| Thing::of_node("C:\\", rel.into(), look.tree.find(rel).unwrap());
        assert_eq!(at("").open(), Command::Navigate("C:\\".into()));
        assert_eq!(at("Users\\me").open(), Command::Navigate("C:\\Users\\me".into()));
        assert_eq!(at("Users\\me\\Videos\\film.mkv").open(), Command::ShowItem("C:\\Users\\me\\Videos\\film.mkv".into()));
        assert_eq!(at("Recycle Bin").open(), Command::Navigate(recycle::LOCATION.into()));
        let small = Thing::small("C:\\", "Users\\me", look.tree.find("Users\\me").unwrap());
        assert_eq!((small.size, small.open()), (10 * GB, Command::Navigate("C:\\Users\\me".into())));
        assert_eq!((at("").button(), at("Users").button(), at("hiberfil.sys").button()), ("Open drive", "Open folder", "Show in folder"));
    }

    #[test]
    fn only_a_persons_own_things_can_be_deleted_here() {
        let look = sample();
        let at = |rel: &str| Thing::of_node("C:\\", rel.into(), look.tree.find(rel).unwrap());
        for (rel, can) in [("", false), ("Windows", false), ("Users", false), ("hiberfil.sys", false), ("Recycle Bin", false), ("Users\\me\\Videos", true), ("Users\\me\\Videos\\film.mkv", true), ("Steam", true)] {
            assert_eq!(at(rel).can_delete(), can, "{rel}");
            let delete = at(rel).menu(false).into_iter().find(|i| i.id == PICK_DELETE);
            assert_eq!(delete.is_some_and(|i| !i.disabled), can, "{rel}");
        }
        assert!(at("Users").menu(true).iter().any(|i| i.id == PICK_ZOOM));
        assert!(at("Users\\me\\Videos\\film.mkv").menu(false).iter().any(|i| i.label == "Show in folder"));
        assert!(!at("Recycle Bin").menu(false).iter().any(|i| i.id == PICK_COPY_PATH));
    }

    #[test]
    fn shares_and_colours() {
        assert_eq!((percent(1, 2), percent(1, 40), percent(1, 100_000)), ("50%".into(), "2.5%".into(), "<0.1%".into()));
        assert_eq!(percent(5, 0), "100%");
        assert_eq!(oklch(1.0, 0.0, 0.0), Color::hex(0xffffff));
        assert_eq!(oklch(0.0, 0.0, 0.0), Color::hex(0));
        assert_eq!(ink_on(Color::hex(0xffffff)), Color::hex(0x15101f));
        assert_eq!(ink_on(Color::hex(0x203040)), Color::hex(0xffffff));
    }
}
