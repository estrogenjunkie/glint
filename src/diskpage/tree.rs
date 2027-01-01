//! Tree and map: the drive's folders as a tree with sizes, the biggest files and folders beside it,
//! and under them a map with a box for everything, as big as it is and in its type's colour. All
//! three show the same pick: click it in one and it's found in the others. A double-click opens it.

use std::collections::HashSet;

use super::things::{big_things, box_color, ink_on, kind_color, squares, things_in, Is, Thing};
use crate::diskpage::diskspace::{Kind, Look, Node, What};
use crate::folder;
use crate::kit::Scroller;
use crate::render::{Renderer, TextStyle};
use crate::theme::{Color, Theme};
use crate::ui::Rect;

/// A row of the tree and of the biggest list.
pub const ROW_H: f32 = 24.0;
/// How many the biggest list has.
const BIGGEST: usize = 100;
/// A box of the map smaller than this either way isn't taken apart further.
const TINY: f32 = 9.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Column {
    Name,
    Share,
    #[default]
    Size,
    Date,
}

impl Column {
    pub const ALL: [Column; 4] = [Column::Name, Column::Share, Column::Size, Column::Date];

    pub fn title(self) -> &'static str {
        match self {
            Column::Name => "Name",
            Column::Share => "Share",
            Column::Size => "Size",
            Column::Date => "Last changed",
        }
    }
}

pub struct TreeRow {
    pub thing: Thing,
    pub depth: usize,
    /// It has something inside to show; and whether it's open.
    pub folds: bool,
    pub open: bool,
    /// Its part of the folder it's in.
    pub of: u64,
}

pub struct MapBox {
    pub thing: Thing,
    pub rect: Rect,
    /// A folder with its name on top and its things inside it.
    group: bool,
}

#[derive(Default)]
pub struct Tree {
    /// The folder the tree and the map show ("" the drive).
    pub at: String,
    open: HashSet<String>,
    pub pick: Option<Thing>,
    pub sort: Column,
    pub up: bool,
    /// The biggest list shows folders (files otherwise).
    pub folders: bool,
    pub lit: Option<Kind>,
    pub rows: Vec<TreeRow>,
    pub files: Vec<Thing>,
    pub dirs: Vec<Thing>,
    pub boxes: Vec<MapBox>,
    pub tree_scroll: Scroller,
    pub big_scroll: Scroller,
    /// The look the lists are of (by where it is), and whether the rows must be made again.
    look: usize,
    stale: bool,
    map_for: Option<(Rect, u32)>,
    /// The pick must be scrolled into sight in both lists.
    show_pick: bool,
}

fn key(rel: &str) -> String {
    rel.to_lowercase()
}

impl Tree {
    /// Another drive: everything as at first.
    pub fn reset(&mut self) {
        *self = Tree { sort: self.sort, up: self.up, folders: self.folders, ..Tree::default() };
    }

    /// Takes in the look on show: its lists, and the first pick.
    pub fn take(&mut self, look: &Look) {
        let id = look as *const Look as usize;
        if self.look != id {
            let first = self.look == 0;
            self.look = id;
            self.stale = true;
            self.map_for = None;
            self.files = biggest_files(look);
            self.dirs = big_things(look).into_iter().filter(|t| t.is == Is::Folder).collect();
            while !self.at.is_empty() && look.tree.find(&self.at).is_none() {
                self.at = above(&self.at);
            }
            // The pick with its new numbers; when it's gone, the folder it was in.
            self.pick = match self.pick.take() {
                Some(t) => refresh(look, t),
                None if first => self.files.first().or(self.dirs.first()).cloned(),
                None => None,
            };
            if first {
                self.reveal();
            }
        }
        if self.stale {
            self.stale = false;
            self.rows.clear();
            if let Some(n) = look.tree.find(&self.at) {
                let at = self.at.clone();
                self.put_rows(&look.root, &at, n, 0);
            }
        }
    }

    fn put_rows(&mut self, drive: &str, rel: &str, n: &Node, depth: usize) {
        let mut things = things_in(drive, rel, n, n.size / 200);
        match self.sort {
            Column::Size | Column::Share => {}
            Column::Name => things.sort_by(|a, b| b.name.to_lowercase().cmp(&a.name.to_lowercase())),
            Column::Date => things.sort_by(|a, b| b.date.cmp(&a.date)),
        }
        if self.up {
            things.reverse();
        }
        for t in things {
            let kid = if t.is == Is::Folder { n.kids.iter().find(|k| k.what == What::Folder && k.name == t.name) } else { None };
            let folds = kid.is_some_and(|k| !k.kids.is_empty());
            let open = folds && self.open.contains(&key(&t.rel));
            let rel = t.rel.clone();
            self.rows.push(TreeRow { thing: t, depth, folds, open, of: n.size });
            if let (true, Some(kid)) = (open, kid) {
                self.put_rows(drive, &rel, kid, depth + 1);
            }
        }
    }

    /// Lays the map out in `area` (only when something changed).
    pub fn lay_map(&mut self, look: &Look, area: Rect, font: u32) {
        if self.map_for == Some((area, font)) {
            return;
        }
        self.map_for = Some((area, font));
        self.boxes.clear();
        if let Some(n) = look.tree.find(&self.at) {
            let at = self.at.clone();
            put_boxes(&mut self.boxes, &look.root, &at, n, area, true);
        }
    }

    /// Opens or closes the folder in row `i`.
    pub fn toggle(&mut self, i: usize) {
        let Some(row) = self.rows.get(i).filter(|r| r.folds) else { return };
        let k = key(&row.thing.rel);
        if !self.open.remove(&k) {
            self.open.insert(k);
        }
        self.stale = true;
    }

    /// Sorts by `column`, the other way round when it is already.
    pub fn sort_by(&mut self, column: Column) {
        self.up = if self.sort == column { !self.up } else { column == Column::Name };
        // (Names start with A at the top: that is `up`.)
        self.sort = column;
        self.stale = true;
        self.tree_scroll.jump_to(0.0);
    }

    /// Picks `t` in all three, opening the folders it's in. From outside the folder on show, back
    /// out to the drive.
    pub fn choose(&mut self, t: Thing) {
        if !is_inside(&t.rel, &self.at) {
            self.zoom(String::new());
        }
        self.pick = Some(t);
        self.reveal();
    }

    fn reveal(&mut self) {
        let Some(t) = &self.pick else { return };
        let mut rel = if t.is == Is::Small { t.rel.clone() } else { above(&t.rel) };
        while !rel.is_empty() && is_inside(&rel, &self.at) && !rel.eq_ignore_ascii_case(&self.at) {
            self.stale |= self.open.insert(key(&rel));
            rel = above(&rel);
        }
        self.show_pick = true;
    }

    /// Goes into the folder `rel` ("" the drive), or back out.
    pub fn zoom(&mut self, rel: String) {
        self.at = rel;
        self.stale = true;
        self.map_for = None;
        self.tree_scroll.jump_to(0.0);
        if self.pick.as_ref().is_some_and(|t| !is_inside(&t.rel, &self.at)) {
            self.pick = None;
        }
        self.show_pick = true;
    }

    /// The folder Zoom in goes to: the pick, or the folder it's in.
    pub fn zoom_to(&self) -> Option<String> {
        let t = self.pick.as_ref()?;
        let rel = match t.is {
            Is::Folder | Is::Small => t.rel.clone(),
            Is::File => above(&t.rel),
            _ => return None,
        };
        (is_inside(&rel, &self.at) && !rel.eq_ignore_ascii_case(&self.at)).then_some(rel)
    }

    /// The biggest list as it is now.
    pub fn big(&self) -> &[Thing] {
        if self.folders { &self.dirs } else { &self.files }
    }

    pub fn is_pick(&self, t: &Thing) -> bool {
        self.pick.as_ref().is_some_and(|p| p.same(t))
    }

    /// Scrolls the pick into sight, when it was just picked.
    pub fn show_pick(&mut self, now: f64) {
        if !std::mem::take(&mut self.show_pick) {
            return;
        }
        let Some(p) = self.pick.clone() else { return };
        if let Some(i) = self.rows.iter().position(|r| r.thing.same(&p)) {
            self.tree_scroll.reveal(i as f32 * ROW_H, (i + 1) as f32 * ROW_H, ROW_H, now);
        }
        if let Some(i) = self.big().iter().position(|t| t.same(&p)) {
            self.big_scroll.reveal(i as f32 * ROW_H, (i + 1) as f32 * ROW_H, 0.0, now);
        }
    }

    /// Up and Down in the tree: the row `by` further on is picked.
    pub fn step(&mut self, by: isize) -> bool {
        if self.rows.is_empty() {
            return false;
        }
        let at = self.pick.as_ref().and_then(|p| self.rows.iter().position(|r| r.thing.same(p)));
        let to = at.map_or(0, |i| (i as isize + by).clamp(0, self.rows.len() as isize - 1) as usize);
        self.pick = Some(self.rows[to].thing.clone());
        self.show_pick = true;
        true
    }

    /// Right opens the picked folder; Left closes it, or goes to the folder it's in.
    pub fn sideways(&mut self, right: bool) -> bool {
        let Some(i) = self.pick.as_ref().and_then(|p| self.rows.iter().position(|r| r.thing.same(p))) else { return false };
        let (folds, open, depth) = (self.rows[i].folds, self.rows[i].open, self.rows[i].depth);
        if right || open {
            if folds && open != right {
                self.toggle(i);
                return true;
            }
            return false;
        }
        let Some(up) = self.rows[..i].iter().rposition(|r| r.depth < depth) else { return false };
        self.pick = Some(self.rows[up].thing.clone());
        self.show_pick = true;
        true
    }

    pub fn paint_map(&self, r: &mut Renderer, theme: &Theme, hover: Option<usize>) {
        for b in &self.boxes {
            if b.group {
                r.fill_rect(b.rect, theme.chip.with_alpha(1.0));
                let style = TextStyle::new(theme.text).size(11.5);
                let w = r.measure(&b.thing.name, &style);
                if w + 8.0 <= b.rect.w {
                    let line = Rect::new(b.rect.x + 5.0, b.rect.y, b.rect.w - 6.0, 17.0);
                    r.text(&b.thing.name, line, &style);
                    let size = folder::format_size(b.thing.size);
                    let muted = style.color(theme.muted);
                    if w + 16.0 + r.measure(&size, &muted) <= b.rect.w {
                        r.text(&size, Rect::new(line.x + w + 7.0, line.y, line.w - w - 7.0, 17.0), &muted);
                    }
                }
                continue;
            }
            let picked = self.is_pick(&b.thing);
            let dim = self.lit.is_some_and(|k| k != b.thing.kind);
            // (A picked folder's things light up with it.)
            let within = !dim && self.pick.as_ref().is_some_and(|p| matches!(p.is, Is::Folder) && !p.rel.is_empty() && is_inside(&b.thing.rel, &p.rel));
            let fill = if picked { kind_color(b.thing.kind) } else { box_color(theme, b.thing.kind, if dim { 0.10 } else if within { 0.72 } else { 0.42 }) };
            r.fill_rect(b.rect, fill);
            if b.rect.w < 26.0 || b.rect.h < 18.0 {
                continue;
            }
            let ink = if dim && !picked { theme.disabled } else { ink_on(fill) };
            paint_name(r, &b.thing, b.rect, ink);
        }
        let frame = |r: &mut Renderer, t: &Thing, w: f32| {
            if let Some(b) = self.boxes.iter().rev().find(|b| b.thing.same(t)) {
                r.stroke_rect(b.rect, w, theme.text_strong);
            }
        };
        if let Some(b) = hover.and_then(|i| self.boxes.get(i)) {
            r.stroke_rect(b.rect, 1.0, theme.text_strong);
        }
        if let Some(p) = &self.pick {
            frame(r, p, 2.0);
        }
    }
}

/// A box's name in as many lines as it needs, and its size when there's room under it.
fn paint_name(r: &mut Renderer, t: &Thing, b: Rect, ink: Color) {
    let style = TextStyle::new(ink).size(11.5);
    let lines = super::drives::wrap(&t.name, b.w - 9.0, 4, |s| r.measure(s, &style));
    let Some(lines) = lines.filter(|l| l.len() as f32 * 15.0 + 3.0 <= b.h) else { return };
    let mut y = b.y + 2.0;
    for l in &lines {
        r.text(l, Rect::new(b.x + 5.0, y, b.w - 6.0, 15.0), &style);
        y += 15.0;
    }
    let size = folder::format_size(t.size);
    if y + 16.0 <= b.bottom() && r.measure(&size, &style) + 9.0 <= b.w {
        r.text(&size, Rect::new(b.x + 5.0, y, b.w - 6.0, 15.0), &style.color(ink.with_alpha(ink.a * 0.82)));
    }
}

/// The map's boxes for folder `n` at `rel`: at the `top`, a folder with room for it has its name
/// over its things.
fn put_boxes(out: &mut Vec<MapBox>, drive: &str, rel: &str, n: &Node, area: Rect, top: bool) {
    let things = things_in(drive, rel, n, n.size / 1000);
    let sizes: Vec<u64> = things.iter().map(|t| t.size).collect();
    for (t, b) in things.into_iter().zip(squares(&sizes, area)) {
        let b = Rect::new(b.x, b.y, (b.w - 1.0).max(0.0), (b.h - 1.0).max(0.0));
        if b.w < 1.0 || b.h < 1.0 {
            continue;
        }
        let kid = if t.is == Is::Folder { n.kids.iter().find(|k| k.what == What::Folder && k.name == t.name) } else { None };
        match kid.filter(|k| !k.kids.is_empty() && b.w >= TINY && b.h >= TINY) {
            Some(kid) => {
                let rel = t.rel.clone();
                if top && b.w >= 30.0 && b.h >= 34.0 {
                    out.push(MapBox { thing: t, rect: b, group: true });
                    put_boxes(out, drive, &rel, kid, Rect::new(b.x + 2.0, b.y + 17.0, b.w - 3.0, b.h - 18.0), false);
                } else {
                    put_boxes(out, drive, &rel, kid, b, false);
                }
            }
            None => out.push(MapBox { thing: t, rect: b, group: false }),
        }
    }
}

/// The biggest single files on the drive, biggest first.
fn biggest_files(look: &Look) -> Vec<Thing> {
    fn visit(drive: &str, rel: &str, n: &Node, out: &mut Vec<Thing>) {
        for k in &n.kids {
            let at = super::things::inside(rel, &k.name);
            if k.what == What::File {
                out.push(Thing::of_node(drive, at, k));
            } else if !k.kids.is_empty() {
                visit(drive, &at, k, out);
            }
        }
    }
    let mut out = Vec::new();
    visit(&look.root, "", &look.tree, &mut out);
    out.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.rel.cmp(&b.rel)));
    out.truncate(BIGGEST);
    out
}

/// `t` as it is in `look`; the nearest folder it was in when it's gone; None: nothing of it.
pub fn refresh(look: &Look, t: Thing) -> Option<Thing> {
    if t.is == Is::Small {
        let n = look.tree.find(&t.rel)?;
        return (n.rest() > 0).then(|| Thing::small(&t.drive, &t.rel, n));
    }
    let mut rel = t.rel;
    while !rel.is_empty() {
        if let Some(n) = look.tree.find(&rel) {
            return Some(Thing::of_node(&t.drive, rel, n));
        }
        rel = above(&rel);
    }
    None
}

/// The folder `rel` is in ("" at the top of the drive).
pub fn above(rel: &str) -> String {
    rel.rsplit_once('\\').map(|x| x.0.to_string()).unwrap_or_default()
}

/// Whether `rel` is `folder` or somewhere inside it.
fn is_inside(rel: &str, folder: &str) -> bool {
    folder.is_empty() || rel.eq_ignore_ascii_case(folder) || (rel.len() > folder.len() && rel.is_char_boundary(folder.len()) && rel[..folder.len()].eq_ignore_ascii_case(folder) && rel.as_bytes()[folder.len()] == b'\\')
}

#[cfg(test)]
mod tests {
    use super::super::things::tests::{sample, GB};
    use super::*;

    fn names(t: &Tree) -> Vec<(String, usize)> {
        t.rows.iter().map(|r| (r.thing.name.clone(), r.depth)).collect()
    }

    fn row(t: &Tree, name: &str) -> usize {
        t.rows.iter().position(|r| r.thing.name == name).unwrap_or_else(|| panic!("{name}"))
    }

    #[test]
    fn it_starts_at_the_biggest_file_with_its_folders_open() {
        let look = sample();
        let mut t = Tree::default();
        t.take(&look);
        assert_eq!(t.pick.as_ref().unwrap().name, "data.pak");
        let shown = names(&t);
        assert_eq!(shown[..5].iter().map(|x| (x.0.as_str(), x.1)).collect::<Vec<_>>(), [("Steam", 0), ("steamapps", 1), ("common", 2), ("Big game", 3), ("data.pak", 4)]);
        assert_eq!(t.files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["data.pak", "a.pak", "film.mkv", "trip.mp4", "hiberfil.sys"]);
        assert_eq!(t.dirs[0].name, "Big game");
        // Its part of the folder it's in.
        let r = &t.rows[4];
        assert_eq!((r.thing.size, r.of), (100 * GB, 140 * GB));
    }

    #[test]
    fn folders_open_close_and_sort() {
        let look = sample();
        let mut t = Tree::default();
        t.take(&look);
        t.toggle(row(&t, "Steam"));
        t.take(&look);
        assert_eq!(names(&t).iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["Steam", "Users", "Windows", "Recycle Bin", "hiberfil.sys", "Smaller items"]);
        assert!(!t.rows[row(&t, "Recycle Bin")].folds && t.rows[1].folds && !t.rows[1].open);
        t.sort_by(Column::Name);
        t.take(&look);
        assert_eq!(names(&t)[0].0, "hiberfil.sys");
        t.sort_by(Column::Name);
        t.take(&look);
        assert_eq!(names(&t)[0].0, "Windows");
        t.sort_by(Column::Size);
        t.take(&look);
        assert_eq!(names(&t)[0].0, "Steam");
        t.sort_by(Column::Size);
        t.take(&look);
        assert_eq!(names(&t).last().unwrap().0, "Steam", "smallest first");
    }

    #[test]
    fn a_pick_is_found_in_the_tree_from_anywhere() {
        let look = sample();
        let mut t = Tree::default();
        t.take(&look);
        t.zoom("Users\\me".into());
        t.take(&look);
        assert_eq!(names(&t)[0].0, "Videos");
        assert!(t.pick.is_none());
        let film = t.files.iter().find(|f| f.name == "film.mkv").unwrap().clone();
        t.choose(film);
        t.take(&look);
        assert_eq!((t.at.as_str(), t.rows[1].thing.name.as_str()), ("Users\\me", "film.mkv"), "it's in here: no zoom out");
        assert_eq!(t.zoom_to(), Some("Users\\me\\Videos".into()));
        // From outside the folder on show: back to the drive.
        let game = t.files[0].clone();
        t.choose(game);
        t.take(&look);
        assert_eq!(t.at, "");
        assert!(t.is_pick(&t.rows[row(&t, "data.pak")].thing));
    }

    #[test]
    fn the_keys_walk_the_tree() {
        let look = sample();
        let mut t = Tree::default();
        t.take(&look);
        t.choose(Thing::of_node("C:\\", "Users".into(), look.tree.find("Users").unwrap()));
        t.take(&look);
        assert!(t.sideways(true));
        t.take(&look);
        assert!(t.step(1));
        assert_eq!(t.pick.as_ref().unwrap().name, "me");
        assert!(t.sideways(false));
        assert_eq!(t.pick.as_ref().unwrap().name, "Users");
        assert!(t.sideways(false), "closed");
        t.take(&look);
        assert!(!t.sideways(false), "nothing further up");
        assert!(t.step(-100) && t.pick.as_ref().unwrap().name == "Steam");
        assert!(!Tree::default().step(1));
    }

    #[test]
    fn the_map_has_a_box_for_everything_inside_its_folder() {
        let look = sample();
        let mut t = Tree::default();
        t.take(&look);
        let area = Rect::new(10.0, 300.0, 800.0, 220.0);
        t.lay_map(&look, area, 0);
        for name in ["data.pak", "a.pak", "film.mkv", "trip.mp4", "WinSxS", "Recycle Bin", "Downloads"] {
            assert!(t.boxes.iter().any(|b| b.thing.name == name && !b.group), "{name}");
        }
        assert!(t.boxes.iter().any(|b| b.group && b.thing.name == "Users"));
        assert!(t.boxes.iter().all(|b| b.rect.x >= 9.9 && b.rect.right() <= 810.1 && b.rect.y >= 299.9 && b.rect.bottom() <= 520.1));
        // (The last box at a place is the one on top.)
        t.zoom("Users".into());
        t.take(&look);
        t.lay_map(&look, area, 0);
        assert!(!t.boxes.iter().any(|b| b.thing.name == "data.pak"));
    }

    /// Deleted: the pick goes to the folder it was in, and the zoom to one that's still there.
    #[test]
    fn a_new_look_keeps_the_place() {
        let mut look = sample();
        let mut t = Tree::default();
        t.take(&look);
        let film = t.files.iter().find(|f| f.name == "film.mkv").unwrap().clone();
        t.zoom("Users\\me\\Videos".into());
        t.choose(film);
        look.take_out("C:\\Users\\me\\Videos\\film.mkv", true);
        let after = Box::new(look.clone());
        t.take(&after);
        assert_eq!(t.pick.as_ref().map(|p| (p.name.as_str(), p.size)), Some(("Videos", 70 * GB)));
        look.take_out("C:\\Users\\me\\Videos", false);
        let after2 = Box::new(look);
        t.take(&after2);
        assert_eq!((t.at.as_str(), t.pick.as_ref().unwrap().name.as_str()), ("Users\\me", "me"));
        assert!(is_inside("Users\\me", "users") && !is_inside("Users2", "Users") && is_inside("x", ""));
    }
}
