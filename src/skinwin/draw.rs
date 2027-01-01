//! Draws the skin editor, where layout.rs put everything.

use windows::Win32::Foundation::RECT;
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetWindow, SetTimer, GW_OWNER};

use super::change::{choices, CARD_SIDE, SIDE};
use super::layout::{self, colour_words, Line, CARD_NAME, CARD_WINDOW, LINK, NAME_H, NOTE_H, SWATCH};
use super::mini::{self, Wall, With};
use super::rows::{self, At, Kind, PARTS};
use super::{pictures, values, Hot, SkinWindow, Typing, RETRY_TIMER};
use crate::app::AppState;
use crate::frame;
use crate::kit::{self, options, size as ksize, Look};
use crate::menu::lucide;
use crate::render::{Align, FrameResult, Renderer, TextStyle};
use crate::theme::{size, Color, Paint, Place, Theme, WallpaperFit, WaveMode};
use crate::ui::{Point, Rect};

/// A chain: this colour follows another one.
const LINK_ICON: lucide::Icon = &[
    &[(9.0, 17.0), (7.0, 17.0), (4.5, 16.33), (2.67, 14.5), (2.0, 12.0), (2.67, 9.5), (4.5, 7.67), (7.0, 7.0), (9.0, 7.0)],
    &[(15.0, 7.0), (17.0, 7.0), (19.5, 7.67), (21.33, 9.5), (22.0, 12.0), (21.33, 14.5), (19.5, 16.33), (17.0, 17.0), (15.0, 17.0)],
    &[(8.0, 12.0), (16.0, 12.0)],
];

/// A slider: a thin track, the accent up to the knob, and a small mark where it is without the skin
/// saying (`standard`, 0 to 1).
pub(super) fn slider(r: &mut Renderer, theme: &Theme, area: Rect, share: f32, standard: Option<f32>, look: Look) {
    if area.w < 16.0 {
        return;
    }
    let y = r.snap(area.y + area.h / 2.0);
    let track = Rect::new(area.x + 7.0, y - 2.0, area.w - 14.0, 4.0);
    let round = options::corner(theme, 2.0);
    let share = share.clamp(0.0, 1.0);
    options::under(r, theme, track, round);
    r.fill_round_rect(track, round, theme.text.with_alpha(theme.text.a * 0.2));
    let ink = if look.enabled { theme.accent } else { theme.muted.with_alpha(theme.muted.a * 0.5) };
    let x = track.x + track.w * share;
    r.fill_round_rect(Rect::new(track.x, track.y, (x - track.x).max(0.0), track.h), round, ink);
    if let Some(d) = standard.map(|s| s.clamp(0.0, 1.0)).filter(|s| (share - s).abs() > 0.0005) {
        let d = track.x + track.w * d;
        r.fill_rect(Rect::new((d - 1.0).round(), track.bottom() + 4.0, 2.0, 4.0), theme.muted.with_alpha(theme.muted.a * if look.enabled { 0.9 } else { 0.4 }));
    }
    let k = if look.enabled && (look.hover || look.pressed) { 8.0 } else { 6.5 };
    let knob = Rect::new(x - k, y - k, k * 2.0, k * 2.0);
    r.fill_round_rect(knob, k, ink);
    if look.focused {
        kit::focus_ring_round(r, theme, knob, k, 0.0);
    }
}

/// A colour's square: the colour or gradient over a checked pattern (so a see-through one shows as
/// such), in a thin line.
pub(super) fn swatch(r: &mut Renderer, theme: &Theme, rect: Rect, p: &Paint, look: Look) {
    let radius = options::corner(theme, 5.0);
    if radius > 0.0 {
        r.push_round_clip(rect, radius);
    }
    if values::stops_of(p).iter().any(|c| c.a < 0.999) {
        r.push_clip(rect);
        r.fill_checker(rect, rect.w / 4.0, Color::hex(0xffffff), Color::hex(0xc8c8c8));
        r.pop_clip();
    }
    r.fill_paint(rect, 0.0, p);
    if radius > 0.0 {
        r.pop_round_clip();
    }
    let edge = if look.hover && look.enabled { theme.text } else { theme.text.with_alpha(theme.text.a * 0.3) };
    r.stroke_round_rect(rect.inset(0.5, 0.5), (radius - 0.5).max(0.0), 1.0, edge);
    if look.focused {
        kit::focus_ring_round(r, theme, rect.inset(-1.0, -1.0), radius, 0.0);
    }
}

/// A box to type in, with what's in it (None: the text box itself lies over it).
pub(super) fn field(r: &mut Renderer, theme: &Theme, rect: Rect, text: Option<&str>, look: Look) {
    if !options::plain(theme) {
        return kit::field(r, theme, rect, text, text.is_none(), look);
    }
    let radius = options::corner(theme, 7.0);
    r.fill_round_rect(rect, radius, faded(theme.input_over(super::ground(theme)), look));
    let edge = match () {
        _ if text.is_none() => theme.accent,
        _ if theme.input_border.a > 0.0 => theme.input_border,
        _ => theme.line,
    };
    r.stroke_round_rect(rect.inset(0.5, 0.5), (radius - 0.5).max(0.0), 1.0, faded(edge, look));
    if let Some(t) = text {
        r.text(t, Rect::new(rect.x + 8.0, rect.y, (rect.w - 14.0).max(0.0), rect.h), &TextStyle::new(faded(theme.text, look)));
        if look.focused {
            kit::focus_ring_round(r, theme, rect, radius, 0.0);
        }
    }
}

fn faded(c: Color, look: Look) -> Color {
    if look.enabled { c } else { c.with_alpha(c.a * 0.38) }
}

/// A picture over all of `dest`, its middle when the shapes differ.
fn cover(r: &mut Renderer, wall: &Wall, dest: Rect) {
    let pic = (wall.pic.width() as f32, wall.pic.height() as f32);
    r.picture(&wall.pic, dest, Some(pictures::cover_src(pic, (dest.w, dest.h))), 1.0, true);
}

impl SkinWindow {
    pub(super) fn paint(&mut self, app: &mut AppState) {
        let seen = (app.skins.generation, app.theme_generation, app.settings.skin.clone(), app.settings.skins_all, SkinWindow::drops(app));
        if seen != self.seen {
            self.seen = seen;
            self.layout_dirty = true;
        }
        self.read_main_size();
        if self.edit {
            self.look_nearby(app);
        }
        if self.layout_dirty {
            self.layout(app);
        }
        let now = self.now();
        let mut more = self.scroller.tick(now) | self.flips.tick(now) || now < self.repaint_until;
        if !self.renderer.begin() {
            // No surface to draw on right now (a graphics driver being reset): try again soon.
            // SAFETY: a timer on our own window.
            unsafe {
                SetTimer(Some(self.hwnd), RETRY_TIMER, 500, None);
            }
            return;
        }
        let theme = options::readable(&app.theme, super::ground(&app.theme));
        // (As see-through as the file list.)
        theme.set_place(Place::List);
        self.paint_ground(&theme);
        let b = self.border();
        self.renderer.set_origin(b, b);
        self.paint_top(&theme, app);
        if self.edit {
            self.paint_edit(&theme, app);
        } else {
            self.paint_cards(&theme, app);
        }
        self.paint_says(&theme);
        self.paint_tip(&theme, app);
        if let Some((id, skin_id)) = &self.asking {
            let name = app.skins.find(skin_id).map_or_else(|| skin_id.clone(), |e| e.name.clone());
            let top = self.top(&theme);
            let area = Rect::new(0.0, top, self.size.0, (self.size.1 - top).max(0.0));
            let text = if app.skins.recycles(skin_id) { "Its file goes to the Recycle Bin." } else { "Its file is deleted for good: this drive has no Recycle Bin." };
            self.ask.paint_question(&mut self.renderer, &theme, *id, &format!("Delete the skin \u{201c}{name}\u{201d}?"), text, "DELETE", area);
        }
        if b > 0.0 {
            self.renderer.set_origin(0.0, 0.0);
            frame::paint_classic_border(&mut self.renderer, &theme, Rect::new(0.0, 0.0, self.size.0 + 2.0 * b, self.size.1 + 2.0 * b));
        }
        theme.set_place(Place::Other);
        if self.renderer.end() == FrameResult::DeviceLost {
            more = true;
        }
        self.place_box();
        if more {
            self.invalidate();
        }
    }

    /// How big the main window is: the picture shows its wallpaper as it lies there.
    fn read_main_size(&mut self) {
        let mut rc = RECT::default();
        // SAFETY: plain queries on our owner window with a valid out-struct.
        let ok = unsafe { GetWindow(self.hwnd, GW_OWNER).is_ok_and(|o| GetClientRect(o, &mut rc).is_ok()) };
        let s = self.scale();
        let real = ((rc.right - rc.left) as f32 / s, (rc.bottom - rc.top) as f32 / s);
        if ok && real.0 > 200.0 && real.1 > 150.0 && real != self.real {
            self.real = real;
            self.layout_dirty = true;
        }
    }

    /// Behind everything: what a folder's page has behind it, the skin's wallpaper and waves with it
    /// (as Settings has). Without one, skins with controls of their own have their windows' colours.
    fn paint_ground(&mut self, theme: &Theme) {
        let b = self.border();
        let all = Rect::new(0.0, 0.0, self.size.0 + 2.0 * b, self.size.1 + 2.0 * b);
        let scale = self.scale();
        let wall = crate::list::Wallpaper::of(theme, all, scale);
        // (While a big one is being read, the small one the picture of Glint has.)
        let small = if wall.is_none() && !theme.wallpaper.is_empty() { self.wall_of(&theme.wallpaper, SIDE, theme) } else { None };
        if wall.is_none() && !theme.wallpaper.is_empty() {
            crate::preview::thumbs::tell_when_read(self.hwnd);
        }
        let real = self.real;
        let r = &mut self.renderer;
        r.set_origin(0.0, 0.0);
        let plain = |r: &mut Renderer| {
            r.clear(theme.window);
            if theme.window_paint.gradient().is_some() {
                r.fill_paint(all, 0.0, &theme.window_paint);
            }
        };
        let pictured = !theme.wallpaper.is_empty() && theme.wallpaper_opacity > 0.0;
        let waves = theme.waves.mode != WaveMode::None;
        if !(options::plain(theme) || pictured || waves) {
            plain(r);
            let top = size::TITLE_H + b;
            r.fill_paint(Rect::new(0.0, top, all.w, (all.h - top).max(0.0)), 0.0, &theme.toolbar_paint);
            return;
        }
        let draw = |r: &mut Renderer| {
            plain(r);
            r.fill_paint(all, 0.0, &theme.panel_paint);
            if let Some(w) = &small {
                mini::wallpaper(r, theme, all, Some(w), real, scale);
            }
            let whole = wall.as_ref().is_none_or(|w| w.paint(r, theme, all));
            // (Where the skin's words would be lost on the picture, its panels' colour goes over it.)
            if let Some(veil) = wall.as_ref().map_or_else(|| small.as_ref().and_then(|w| crate::list::veil_over(w.pic.average(), theme)), |w| w.veil(theme)) {
                r.fill_rect(all, veil);
            }
            whole
        };
        // (The processor keeps a copy of it, software.rs.)
        match &wall {
            Some(w) => r.backdrop(all, || format!("skin editor {:?} {:?} {:?} {}", theme.window, theme.window_paint, theme.panel_paint, w.key(theme, all)), draw),
            None => {
                draw(r);
            }
        }
        if waves {
            crate::skin::waves::paint(r, &theme.waves, all, crate::skin::waves::drift());
        }
    }

    fn look(&self, hot: Hot, app: &AppState) -> Look {
        let hover = self.hover == Some(hot) && self.asking.is_none();
        let held = self.dragging.is_some() && self.pressed == Some(hot);
        Look { hover: hover || held, pressed: self.pressed == Some(hot), focused: self.cues && self.typing.is_none() && self.focus == Some(hot), enabled: self.enabled(hot, app) }
    }

    fn paint_top(&mut self, theme: &Theme, app: &AppState) {
        let page = &self.page;
        let (title, skin, strips) = (page.title, page.skin, page.strips.clone());
        let (w, active) = (self.size.0, self.active);
        let plain = options::plain(theme);
        let r = &mut self.renderer;
        if plain {
            r.text(super::TITLE, title, &TextStyle::new(if active { theme.text } else { theme.muted }).semibold());
        } else {
            kit::title_bar(r, theme, Rect::new(0.0, 0.0, w, size::TITLE_H), active);
            crate::retro::title(r, theme, Rect::new(10.0, 0.0, (title.w - 10.0).max(0.0), title.h), super::TITLE, active);
        }
        for s in strips {
            options::strip(r, theme, s, true);
        }
        let name = app.skins.find(&app.settings.skin).map_or(String::new(), |e| app.skins.shown_name(e));
        r.text(&name, skin, &TextStyle::new(options::quiet(theme)).align(Align::Right));
        for s in self.page.spots.clone().into_iter().filter(|s| !s.scrolls) {
            let (rect, look, on) = (s.rect, self.look(s.hot, app), self.is_on(s.hot, app));
            let typing = self.typing == Some(Typing::Search);
            let r = &mut self.renderer;
            match s.hot {
                Hot::View(e) => options::choice(r, theme, rect, if e { "Edit" } else { "Skins" }, on, look),
                Hot::All(a) => options::choice(r, theme, rect, if a { "Everything" } else { "Simple" }, on, look),
                Hot::Search => {
                    field(r, theme, rect, if typing { None } else { Some("") }, look);
                    lucide::draw_at(r, lucide::SEARCH, Point::new(rect.x + 16.0, rect.y + rect.h / 2.0), 14.0, options::quiet(theme));
                    if !typing {
                        let (text, ink) = if self.query.is_empty() { (layout::SEARCH_HINT, options::quiet(theme)) } else { (self.query.as_str(), theme.text) };
                        r.text(text, search_words(rect), &TextStyle::new(ink));
                    }
                }
                Hot::SearchClear if !typing => lucide::draw_at(r, lucide::X, Point::new(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0), 13.0, if look.hover { theme.text } else { theme.muted }),
                Hot::Undo => options::pick_icon(r, theme, rect, Some(lucide::UNDO_2), "", false, look),
                Hot::Redo => options::pick_icon(r, theme, rect, Some(lucide::REDO_2), "", false, look),
                Hot::Close => kit::close_button(r, theme, rect, look.hover, look.hover && look.pressed, active),
                _ => {}
            }
        }
    }

    // ------------------------------------------------------------ "Edit"

    fn paint_edit(&mut self, theme: &Theme, app: &AppState) {
        // (As the skin really is.)
        self.paint_picture(&app.theme, app);
        for s in self.page.spots.clone().into_iter().filter(|s| !s.scrolls) {
            let (look, on) = (self.look(s.hot, app), self.is_on(s.hot, app));
            match s.hot {
                Hot::Part(p) => options::pick_icon(&mut self.renderer, theme, s.rect, Some(PARTS[p].icon), PARTS[p].name, on, look),
                Hot::Before => options::pick_icon(&mut self.renderer, theme, s.rect, Some(lucide::EYE), layout::BEFORE, on, look),
                _ => {}
            }
        }
        options::card(&mut self.renderer, theme, self.page.panel);
        let view = self.page.view;
        self.renderer.push_clip(view);
        for (text, rect) in self.page.headings.clone() {
            let b = self.on_page(rect);
            self.renderer.text(&text, b, &TextStyle::new(theme.text_strong).size(size::FONT + 2.0).semibold());
        }
        if let Some(rect) = self.page.nothing {
            let b = self.on_page(rect);
            self.renderer.text(layout::NOTHING, b, &TextStyle::new(options::quiet(theme)));
        }
        for line in self.page.lines.clone() {
            self.paint_line(theme, app, &line);
        }
        let in_view = |b: &Rect| b.bottom() > view.y && b.y < view.bottom();
        for s in self.page.spots.clone().into_iter().filter(|s| s.scrolls) {
            let b = self.on_page(s.rect);
            if in_view(&b) {
                self.paint_control(theme, app, s.hot, b);
            }
        }
        if let (Some(p), Some(l)) = (self.picker.clone(), self.page.picker.clone()) {
            let typing = self.typing == Some(Typing::Code);
            let (now, dy) = (self.shown(p.key), view.y - self.scroller.offset);
            let looks: Vec<(super::Pick, Look)> = l.spots.iter().map(|s| (s.0, self.look(Hot::Pick(s.0), app))).collect();
            let look = |pick| looks.iter().find(|x| x.0 == pick).map_or(Look::enabled(), |x| x.1);
            p.paint(&mut self.renderer, theme, &l, dy, &now, &self.used, typing, &look);
        }
        self.renderer.pop_clip();
        self.paint_bar(theme);
    }

    fn paint_bar(&mut self, theme: &Theme) {
        let hover = self.hover == Some(Hot::Bar) || self.thumb.is_some();
        kit::scrollbar(&mut self.renderer, theme, self.bar.track(self.page.view), &self.scroller, hover, self.holding.hold_of(0));
    }

    /// The picture of Glint, the part whose settings show marked in it.
    fn paint_picture(&mut self, theme: &Theme, app: &AppState) {
        let at = self.page.picture;
        if at.w < 40.0 || at.h < 40.0 {
            self.spots.clear();
            return;
        }
        let zoom = (at.w / 860.0).clamp(0.7, 1.0);
        let wall = self.wall_of(&theme.wallpaper, SIDE, theme);
        let marked = (app.settings.skins_all && self.query.is_empty()).then_some(self.part);
        let (scale, real, b) = (self.scale(), self.real, self.border());
        let menus = rows::part_at("menus");
        let with = With { icons: &app.icons, wall: wall.as_ref(), real, scale, menu: marked == Some(menus), sidebar: true };
        let r = &mut self.renderer;
        let round = options::corner(theme, 9.0);
        if round > 0.0 {
            r.push_round_clip(at, round);
        }
        // (The picture shows the skin's text size; the editor's own words keep theirs.)
        r.set_font(&theme.font, theme.font_size / size::FONT);
        self.spots = mini::paint(r, theme, (b, b), at, zoom, &with);
        r.set_font(&theme.font, 1.0);
        if round > 0.0 {
            r.pop_round_clip();
        }
        theme.set_place(Place::List);
        r.stroke_round_rect(at.inset(0.5, 0.5), (round - 0.5).max(0.0), 1.0, theme.line);
        let rect_of = |p: usize| self.spots.iter().rev().find(|s| s.0 == p).map(|s| s.1);
        let corner = options::corner(theme, 6.0);
        if let Some(b) = marked.and_then(rect_of) {
            r.stroke_round_rect(b.inset(1.0, 1.0), corner, 2.0, theme.accent);
        }
        if let Some(Hot::Picture(p)) = self.hover.filter(|_| self.asking.is_none()) {
            if let Some(b) = rect_of(p).filter(|_| marked != Some(p)) {
                r.stroke_round_rect(b.inset(1.0, 1.0), corner, 2.0, theme.accent.with_alpha(theme.accent.a * 0.55));
            }
        }
    }

    /// The wallpaper at `path`, small, as skin `t` blurs it.
    fn wall_of(&mut self, path: &str, side: u32, t: &Theme) -> Option<Wall> {
        if t.wallpaper_opacity <= 0.0 {
            return None;
        }
        let (blur, tiled) = (t.wallpaper_blur, t.wallpaper_fit == WallpaperFit::Tile);
        self.small_at(path, side).map(|s| s.blurred(blur, tiled))
    }

    /// A row's words, the line over it, what its choices lie on, and its warnings.
    fn paint_line(&mut self, theme: &Theme, app: &AppState, line: &Line) {
        let b = self.on_page(line.rect);
        let end = line.hard.last().map_or(b, |h| self.on_page(h.1));
        if end.bottom() < self.page.view.y || b.y > self.page.view.bottom() {
            return;
        }
        let works = self.works(line.at, app) || self.before.is_some();
        let look = Look { enabled: works, ..Look::default() };
        let put = |this: &mut SkinWindow, words: &[(String, Rect)], style: TextStyle| {
            for (text, rect) in words {
                let b = this.on_page(*rect);
                this.renderer.text(text, b, &style);
            }
        };
        if line.line {
            self.renderer.fill_rect(Rect::new(b.x, b.y, b.w, 1.0), theme.line);
        }
        debug_assert!(line.name.iter().all(|l| l.1.h == NAME_H) && line.note.iter().all(|l| l.1.h == NOTE_H));
        put(self, &line.name, TextStyle::new(faded(theme.text, look)));
        // (Never greyed: in a row that waits, the note says for what.)
        put(self, &line.note, TextStyle::new(options::quiet(theme)).size(ksize::NOTE_FONT));
        if let Some(s) = line.strip {
            let s = self.on_page(s);
            options::strip(&mut self.renderer, theme, s, works);
        }
        for (text, rect) in &line.hard {
            let b = self.on_page(*rect);
            let r = &mut self.renderer;
            r.fill_round_rect(b, options::corner(theme, 7.0), Color::hex(0xf0a53a).with_alpha(0.2));
            r.text(text, Rect::new(b.x + 10.0, b.y, (b.w - 20.0).max(0.0), b.h.min(38.0)), &TextStyle::new(theme.text));
        }
    }

    /// One control of the settings, at `b`.
    fn paint_control(&mut self, theme: &Theme, app: &AppState, hot: Hot, b: Rect) {
        let (look, on) = (self.look(hot, app), self.is_on(hot, app));
        let typing = |at: At| self.typing == Some(Typing::Number(at)) || self.typing == Some(Typing::Logo(at));
        match hot {
            Hot::Colour(at, i) => self.paint_chip(theme, at, i, b, look),
            Hot::Choice(at, n) => options::choice(&mut self.renderer, theme, b, choices(rows::get(at)).get(n).map_or("", |c| c.1), on, look),
            Hot::Drop(at) => {
                let words = self.list_words(at, app);
                options::dropdown(&mut self.renderer, theme, b, &words, look);
            }
            Hot::Switch(at) => {
                let (key, now) = (rows::get(at).key, self.now());
                let is = values::word_of(key, theme) == "true";
                let t = self.flips.at(key, is, now);
                options::switch(&mut self.renderer, theme, b, t, look);
            }
            Hot::Slide(at) => {
                let row = rows::get(at);
                let Kind::Slider(min, max, _) = row.kind else { return };
                let share = |v: f32| (v - min) / (max - min).max(0.001);
                let standard = share(self.standard(row.key, theme));
                slider(&mut self.renderer, theme, b, share(values::number_of(row.key, theme)), Some(standard), look);
            }
            Hot::Number(at) => {
                let key = rows::get(at).key;
                let text = values::label(key, values::number_of(key, theme));
                let typing = typing(at);
                field(&mut self.renderer, theme, b, (!typing).then_some(text.as_str()), look);
            }
            Hot::Auto(_) => options::pick(&mut self.renderer, theme, b, "Auto", on, look),
            Hot::Text(at) => {
                let typing = typing(at);
                let text = if theme.logo_text.is_empty() { "GLINT" } else { theme.logo_text.as_str() };
                field(&mut self.renderer, theme, b, (!typing).then_some(text), look);
            }
            Hot::Thumb(_, n) => self.paint_thumb(theme, app, n, b, on, look),
            Hot::Browse(_) => options::pick_icon(&mut self.renderer, theme, b, Some(lucide::FOLDER_OPEN), "", false, look),
            Hot::Pad(_) => self.paint_pad(theme, b, look),
            Hot::Grid(..) => {
                let r = &mut self.renderer;
                options::pick(r, theme, b, "", on, look);
                let dot = if on { theme.on_accent } else { options::quiet(theme) };
                r.fill_ellipse(Point::new(b.x + b.w / 2.0, b.y + b.h / 2.0), 2.5, 2.5, faded(dot, look));
            }
            Hot::Fix(..) => options::button(&mut self.renderer, theme, b, layout::READABLE, look),
            _ => {}
        }
    }

    /// A colour: its square and its name.
    fn paint_chip(&mut self, theme: &Theme, at: At, i: usize, b: Rect, look: Look) {
        let Some((key, name, _)) = values::colours_in(rows::get(at)).get(i) else { return };
        let mut shown = self.shown(key);
        if *key == "menu" && shown.paint.is_clear() {
            // (Without a colour of their own, menus have the file list's.)
            shown.paint = crate::kit::droplist::DropLook::menu(theme).back.into();
        }
        let open = self.picker.as_ref().is_some_and(|p| p.key == *key && p.at == at);
        let r = &mut self.renderer;
        let radius = options::corner(theme, 8.0);
        options::under(r, theme, b, radius);
        if look.hover && look.enabled {
            r.fill_round_rect(b, radius, theme.chip_hover);
        }
        r.stroke_round_rect(b.inset(0.5, 0.5), (radius - 0.5).max(0.0), 1.0, if open { theme.accent } else { theme.line });
        let square = Rect::new(b.x + 5.0, b.y + (b.h - SWATCH) / 2.0, SWATCH, SWATCH);
        swatch(r, theme, square, &shown.paint, Look { enabled: look.enabled, ..Look::default() });
        let text = if name.is_empty() { colour_words(&shown) } else { name.to_string() };
        let x = square.right() + 8.0;
        let linked = !name.is_empty() && shown.follows.is_some();
        let room = b.right() - x - 8.0 - if linked { LINK } else { 0.0 };
        r.text(&text, Rect::new(x, b.y, room.max(0.0), b.h), &TextStyle::new(faded(options::words_on(theme, look, theme.text), look)));
        if linked {
            lucide::draw_at(r, LINK_ICON, Point::new(b.right() - 15.0, b.y + b.h / 2.0), 12.0, faded(options::words_on(theme, look, options::quiet(theme)), look));
        }
        if look.focused {
            kit::focus_ring_round(r, theme, b, radius, 0.0);
        }
    }

    /// A wallpaper to pick (0: none).
    fn paint_thumb(&mut self, theme: &Theme, app: &AppState, n: usize, b: Rect, on: bool, look: Look) {
        let radius = options::corner(theme, 7.0);
        if n == 0 {
            options::pick(&mut self.renderer, theme, b, "None", on, look);
            return;
        }
        let path = self.offered(app).get(n - 1).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let wall = self.small_at(&path, CARD_SIDE).map(|s| s.sharp());
        let r = &mut self.renderer;
        options::under(r, theme, b, radius);
        r.fill_round_rect(b, radius, theme.chip);
        match wall {
            Some(w) => {
                if radius > 0.0 {
                    r.push_round_clip(b, radius);
                }
                cover(r, &w, b);
                if radius > 0.0 {
                    r.pop_round_clip();
                }
            }
            None => lucide::draw_at(r, lucide::IMAGE, Point::new(b.x + b.w / 2.0, b.y + b.h / 2.0), 18.0, theme.muted),
        }
        let (line, ink) = if on { (2.0, theme.accent) } else { (1.0, if look.hover { theme.text } else { theme.line }) };
        r.stroke_round_rect(b.inset(line / 2.0, line / 2.0), (radius - line / 2.0).max(0.0), line, ink);
        if look.focused {
            kit::focus_ring_round(r, theme, b.inset(-2.0, -2.0), radius + 2.0, 0.0);
        }
    }

    /// The wallpaper as it lies where it's shown, small: how it's drawn in `pad`, and how big it is
    /// there.
    pub(super) fn wall_in(&mut self, t: &Theme, pad: Rect) -> Option<(Wall, Option<crate::render::WallDraw>, (f32, f32))> {
        let wall = self.small_at(&t.wallpaper, SIDE).map(|s| s.sharp())?;
        let whole = matches!(t.wallpaper_area, crate::theme::WallpaperArea::Window | crate::theme::WallpaperArea::WindowSized);
        let k = pad.w / (if whole { self.real.0 } else { (self.real.0 - 230.0).max(200.0) }).max(1.0);
        let mut t = t.clone();
        t.wallpaper_offset = (t.wallpaper_offset.0 * k, t.wallpaper_offset.1 * k);
        let small = (wall.pic.width() as f32, wall.pic.height() as f32);
        let dip_per_px = wall.full.0 / small.0.max(1.0) * k / self.scale();
        let how = crate::list::wallpaper_layout(pad, small, &t, dip_per_px);
        let size = crate::list::wallpaper_drawn_size(pad, small, &t, dip_per_px);
        Some((wall, how, size))
    }

    /// The wallpaper's place: the picture, to drag.
    fn paint_pad(&mut self, theme: &Theme, b: Rect, look: Look) {
        let wall = self.wall_in(theme, b);
        let r = &mut self.renderer;
        r.fill_rect(b, theme.window.with_alpha(1.0));
        r.push_clip(b);
        if let Some((w, Some(how), _)) = wall {
            r.wallpaper(&w.pic, how, b, if look.enabled { 1.0 } else { 0.4 }, theme.wallpaper_fade);
        }
        r.pop_clip();
        r.stroke_rect(b, 1.0, if look.hover && look.enabled { theme.text } else { theme.line });
        if look.focused {
            kit::focus_ring_round(r, theme, b, 0.0, 0.0);
        }
    }

    // ------------------------------------------------------------ "Skins"

    fn paint_cards(&mut self, theme: &Theme, app: &AppState) {
        let view = self.page.view;
        self.renderer.push_clip(view);
        for i in 0..self.cards.len() {
            let Some(b) = self.on_screen(Hot::Card(i)).filter(|b| b.bottom() > view.y && b.y < view.bottom()) else { continue };
            let card = self.cards[i].clone();
            self.paint_card(theme, app, i, &card, b);
        }
        self.renderer.pop_clip();
        self.paint_bar(theme);
        for s in self.page.spots.clone().into_iter().filter(|s| !s.scrolls) {
            let look = self.look(s.hot, app);
            let r = &mut self.renderer;
            match s.hot {
                Hot::New if options::plain(theme) => options::pick(r, theme, s.rect, "New skin", true, look),
                Hot::New => kit::primary_button(r, theme, s.rect, "New skin", look),
                Hot::Import => options::button(r, theme, s.rect, "Import\u{2026}", look),
                Hot::Folder => options::button(r, theme, s.rect, "Open skins folder", look),
                _ => {}
            }
        }
    }

    fn paint_card(&mut self, theme: &Theme, app: &AppState, i: usize, card: &super::Card, b: Rect) {
        let on = self.is_on(Hot::Card(i), app);
        let look = self.look(Hot::Card(i), app);
        let over = look.hover || matches!(self.hover, Some(Hot::CardEdit(n) | Hot::CardMore(n)) if n == i);
        let radius = options::corner(theme, 10.0);
        let at = Rect::new(b.x, b.y, b.w, b.h - CARD_NAME);
        let wall = self.wall_of(&card.theme.wallpaper, CARD_SIDE, &card.theme);
        let (scale, real, border) = (self.scale(), self.real, self.border());
        let with = With { icons: &app.icons, wall: wall.as_ref(), real, scale, menu: false, sidebar: true };
        let (edit, more) = (self.on_screen(Hot::CardEdit(i)).unwrap_or_default(), self.on_screen(Hot::CardMore(i)).unwrap_or_default());
        let (edit_look, more_look) = (self.look(Hot::CardEdit(i), app), self.look(Hot::CardMore(i), app));
        // (Each takes a few hundred pieces to draw, so it's drawn once and kept.)
        let key = format!("{} {:?} {:?} {real:?} {border} {scale} {} {}", card.id, self.cards_for, wall.as_ref().map(|w| w.pic.id()), at.w, at.h);
        let view = self.page.view;
        let r = &mut self.renderer;
        // (In its own font and text size.)
        let small = |r: &mut Renderer, at: Rect| {
            r.set_font(&card.theme.font, card.theme.font_size / size::FONT);
            mini::paint(r, &card.theme, (border, border), at, at.w / CARD_WINDOW, &with);
            r.set_font(&theme.font, 1.0);
        };
        let whole = Rect::new(at.x, view.y, at.w, at.h);
        r.keep(i, &key, whole, |r| small(r, whole));
        options::under(r, theme, b, radius);
        r.fill_round_rect(b, radius, if over { theme.hover } else { theme.text.with_alpha(0.03) });
        if radius > 0.0 {
            r.push_round_clip(b, radius);
        }
        if !r.kept(i, &key, at) {
            small(r, at);
        }
        if radius > 0.0 {
            r.pop_round_clip();
        }
        let (line, ink) = if on { (2.0, theme.accent) } else { (1.0, if over { theme.muted } else { theme.line }) };
        r.stroke_round_rect(b.inset(line / 2.0, line / 2.0), (radius - line / 2.0).max(0.0), line, ink);
        let (name, sub) = card_words(b, edit);
        if matches!(&self.typing, Some(Typing::Rename(id)) if *id == card.id) {
            field(r, theme, typed_in(name).inset(-5.0, -1.0), None, Look::enabled());
        } else {
            r.text(&card.name, name, &TextStyle::new(theme.text).semibold());
        }
        if matches!(&self.typing, Some(Typing::Author(id)) if *id == card.id) {
            field(r, theme, typed_in(sub).inset(-5.0, -1.0), None, Look::enabled());
        } else {
            let said = match () {
                _ if on => "In use".to_string(),
                _ if card.built_in => "Comes with Glint".to_string(),
                _ if card.author.is_empty() => "Made by you".to_string(),
                _ => format!("Made by {}", card.author),
            };
            r.text(&said, sub, &TextStyle::new(options::quiet(theme)).size(ksize::NOTE_FONT));
        }
        options::pick(r, theme, edit, "Edit", false, edit_look);
        options::pick_icon(r, theme, more, Some(lucide::ELLIPSIS), "", false, more_look);
        if look.focused {
            kit::focus_ring_round(r, theme, b.inset(-2.0, -2.0), radius + 2.0, 0.0);
        }
    }

    // ------------------------------------------------------------ words

    /// The line at the bottom: what just happened, else what to do.
    fn paint_says(&mut self, theme: &Theme) {
        let hint = if self.edit { "Click a part of the picture to change it." } else { "" };
        let (text, problem) = self.status.clone().unwrap_or((hint.to_string(), false));
        let style = TextStyle::new(if problem { theme.accent } else { options::quiet(theme) });
        self.renderer.text(&text, self.page.says, &style);
    }

    /// Words over what the mouse is on: a picture's part, an icon's name, what a colour follows, and
    /// what's cut short.
    fn tip(&mut self, app: &AppState) -> Option<(String, Rect)> {
        let hot = self.hover.filter(|_| self.asking.is_none() && self.pressed.is_none() && self.typing.is_none())?;
        let short = |this: &mut SkinWindow, text: &str, room: f32, size: f32| this.renderer.measure(text, &TextStyle::new(Color::hex(0)).size(size)) > room + 0.5;
        if let Hot::Picture(p) = hot {
            let at = self.mouse?;
            return Some((PARTS[p].name.to_string(), Rect::new(at.x + 12.0, at.y, 1.0, 20.0)));
        }
        let b = self.on_screen(hot)?;
        let text = match hot {
            Hot::Undo => "Undo".to_string(),
            Hot::Redo => "Redo".to_string(),
            Hot::CardMore(_) => "More".to_string(),
            Hot::Browse(_) => "Pick another picture".to_string(),
            Hot::Colour(at, i) => {
                let (key, name, _) = values::colours_in(rows::get(at)).get(i)?;
                let follows = self.shown(key).follows?;
                let text = values::follows_words(&follows);
                if name.is_empty() && !short(self, &text, b.w - SWATCH - 21.0, size::FONT) {
                    return None;
                }
                text
            }
            Hot::Thumb(_, n) if n > 0 => self.offered(app).get(n - 1)?.file_name()?.to_string_lossy().into_owned(),
            Hot::Drop(at) => Some(self.list_words(at, app)).filter(|t| short(&mut *self, t, b.w - 37.0, size::FONT))?,
            Hot::Card(i) => {
                let name = self.cards.get(i)?.name.clone();
                let (at, _) = card_words(b, self.on_screen(Hot::CardEdit(i))?);
                return short(self, &name, at.w - 8.0, size::FONT).then_some((name, at));
            }
            _ => return None,
        };
        Some((text, b))
    }

    fn paint_tip(&mut self, theme: &Theme, app: &AppState) {
        let says = self.page.says;
        let (text, at) = match self.tip(app) {
            Some(t) => t,
            // (The line at the bottom, when it's cut.)
            None => match (&self.status, self.mouse) {
                (Some((t, _)), Some(p)) if says.contains(p) && self.renderer.measure(t, &TextStyle::new(Color::hex(0))) > says.w => (t.clone(), says),
                _ => return,
            },
        };
        let (w, h) = self.size;
        crate::list::paint_tip(&mut self.renderer, theme, &text, at, Rect::new(0.0, 0.0, w, h), ksize::NOTE_FONT + 0.5);
    }

    // ------------------------------------------------------------ the text box

    /// Puts the text box over what is typed in (hidden while that's scrolled out of view).
    pub(super) fn place_box(&mut self) {
        let card = |id: &str| self.cards.iter().position(|c| c.id == *id);
        let (rect, scrolls) = match &self.typing {
            Some(Typing::Search) => (self.on_screen(Hot::Search).map(search_words), false),
            Some(Typing::Number(at)) => (self.on_screen(Hot::Number(*at)).map(|b| b.inset(7.0, 1.0)), true),
            Some(Typing::Logo(at)) => (self.on_screen(Hot::Text(*at)).map(|b| b.inset(7.0, 1.0)), true),
            Some(Typing::Code) => (self.on_screen(Hot::Pick(super::Pick::Code)).map(|b| b.inset(7.0, 1.0)), true),
            Some(Typing::Rename(id) | Typing::Author(id)) => {
                let at = card(id).and_then(|i| Some((self.on_screen(Hot::Card(i))?, self.on_screen(Hot::CardEdit(i))?)));
                let name = matches!(self.typing, Some(Typing::Rename(_)));
                (at.map(|(b, edit)| card_words(b, edit)).map(|(n, s)| if name { n } else { s }).map(typed_in), true)
            }
            None => (None, false),
        };
        let view = self.page.view;
        let want = rect.filter(|b| self.asking.is_none() && (!scrolls || (b.y >= view.y && b.bottom() <= view.bottom())));
        if want == self.box_at {
            return;
        }
        match want {
            Some(b) => {
                let edge = self.border();
                self.edit_box.place(Rect::new(b.x + edge, b.y + edge, b.w, b.h), 1.0, self.scale());
                if self.box_at.is_none() {
                    self.edit_box.show();
                }
                if std::mem::take(&mut self.box_fresh) {
                    // Its text went in before it had its size, which can leave only the last letters in
                    // view: from the start again, all of it selected.
                    let n = self.edit_box.text().encode_utf16().count();
                    self.edit_box.select_range(n, 0);
                    self.edit_box.select_all();
                }
            }
            None => {
                self.edit_box.hide();
                if frame::is_wine() {
                    self.repaint_until = self.now() + 0.3;
                    self.invalidate();
                }
            }
        }
        self.box_at = want;
    }
}

/// Where the search's words go: after its magnifier.
fn search_words(b: Rect) -> Rect {
    Rect::new(b.x + 29.0, b.y + 1.0, (b.w - 29.0 - 27.0).max(20.0), b.h - 2.0)
}

/// The text box over a card's words.
fn typed_in(b: Rect) -> Rect {
    Rect::new(b.x, b.y - 2.0, b.w - 4.0, b.h + 4.0)
}

/// A card's name, and the line under it.
fn card_words(b: Rect, edit: Rect) -> (Rect, Rect) {
    let y = b.bottom() - CARD_NAME;
    let w = (edit.x - 8.0 - b.x - 12.0).max(0.0);
    (Rect::new(b.x + 12.0, y + 9.0, w, 18.0), Rect::new(b.x + 12.0, y + 27.0, w, 16.0))
}
