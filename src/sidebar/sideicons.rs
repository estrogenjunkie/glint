//! The sidebar's simple icons (`sidebar-icons: simple`): one-colour line drawings (lucide.rs),
//! drawn at whatever size the skin gives the sidebar's icons.

use crate::menu::lucide;
use crate::render::Renderer;
use crate::theme::Color;
use crate::ui::{Point, Rect};

/// What a simple icon shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glyph {
    Home,
    Desktop,
    Document,
    Download,
    Picture,
    Music,
    Video,
    Folder,
    Drive,
    Usb,
    Bin { full: bool },
    Network,
    Cloud,
    Linux,
    Tag,
    Gear,
    Workspaces,
}

impl Glyph {
    #[cfg(test)]
    const ALL: [Glyph; 18] = [
        Glyph::Home,
        Glyph::Desktop,
        Glyph::Document,
        Glyph::Download,
        Glyph::Picture,
        Glyph::Music,
        Glyph::Video,
        Glyph::Folder,
        Glyph::Drive,
        Glyph::Usb,
        Glyph::Bin { full: false },
        Glyph::Bin { full: true },
        Glyph::Network,
        Glyph::Cloud,
        Glyph::Linux,
        Glyph::Tag,
        Glyph::Gear,
        Glyph::Workspaces,
    ];

    /// A Quick access place's icon, by its name ("Downloads").
    pub fn of_place(name: &str) -> Glyph {
        match name {
            "Home" => Glyph::Home,
            "Desktop" => Glyph::Desktop,
            "Documents" => Glyph::Document,
            "Downloads" => Glyph::Download,
            "Pictures" => Glyph::Picture,
            "Music" => Glyph::Music,
            "Videos" => Glyph::Video,
            _ => Glyph::Folder,
        }
    }

    /// A drive's icon, by its kind (folder.rs `Drive::kind_name`).
    pub fn of_drive(kind_name: &str) -> Glyph {
        if kind_name == "Removable Disk" {
            Glyph::Usb
        } else {
            Glyph::Drive
        }
    }
}

/// The icon's lines (lucide.rs).
fn lines(glyph: Glyph) -> lucide::Icon {
    match glyph {
        Glyph::Home => lucide::HOUSE,
        Glyph::Desktop => lucide::MONITOR,
        Glyph::Document => lucide::FILE_TEXT,
        Glyph::Download => lucide::DOWNLOAD,
        Glyph::Picture => lucide::IMAGE,
        Glyph::Music => lucide::MUSIC,
        Glyph::Video => lucide::VIDEO,
        Glyph::Folder => lucide::FOLDER,
        Glyph::Drive => lucide::HARD_DRIVE,
        Glyph::Usb => lucide::USB,
        Glyph::Bin { .. } => lucide::TRASH,
        Glyph::Network => lucide::NETWORK,
        Glyph::Cloud => lucide::CLOUD,
        Glyph::Linux => lucide::SQUARE_TERMINAL,
        Glyph::Tag => lucide::TAG,
        Glyph::Gear => lucide::SETTINGS,
        Glyph::Workspaces => lucide::MENU,
    }
}

/// The bin's can on lucide.rs's grid: lightly filled while something is in it.
const CAN: [(f32, f32); 4] = [(5.0, 6.0), (19.0, 6.0), (19.0, 21.0), (5.0, 21.0)];

/// Draws `glyph` in `rect` (a square) in `color`.
pub fn draw(r: &mut Renderer, glyph: Glyph, rect: Rect, color: Color) {
    let rect = Rect::new(r.snap(rect.x), r.snap(rect.y), rect.w, rect.h);
    if glyph == (Glyph::Bin { full: true }) {
        let k = rect.w / lucide::GRID;
        r.fill_polygon(&CAN.map(|(x, y)| Point::new(rect.x + x * k, rect.y + y * k)), color.with_alpha(color.a * 0.35));
    }
    lucide::draw(r, lines(glyph), rect, color);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_stays_inside_its_square() {
        for g in Glyph::ALL {
            assert!(!lines(g).is_empty(), "{g:?}");
            for line in lines(g) {
                assert!(line.len() >= 2 && line.iter().all(|&(x, y)| (1.0..=23.0).contains(&x) && (1.0..=23.0).contains(&y)), "{g:?}");
            }
        }
    }

    #[test]
    fn places_and_drives_have_their_own() {
        assert_eq!(Glyph::of_place("Downloads"), Glyph::Download);
        assert_eq!(Glyph::of_place("Anything"), Glyph::Folder);
        assert_eq!(Glyph::of_drive("Removable Disk"), Glyph::Usb);
        assert_eq!(Glyph::of_drive("Network Drive"), Glyph::Drive);
    }
}
