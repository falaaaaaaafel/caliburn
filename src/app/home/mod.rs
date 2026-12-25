//! The home screen: what a new tab shows. Drawn by Caliburn itself, without a page of Chromium's.
//!
//! `store` is what the user put there and is saved with the profile, `grid` where that lies in a window
//! of some size. This module puts both on the screen and carries out what the user does; `widgets`
//! fills the widgets.

mod background;
pub(super) use background::forget as forget_picture;
mod clock;
mod focus;
mod grid;
mod store;
mod tile;
mod wallpaper;
mod widgets;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use slint::winit_030::winit::keyboard::{Key, ModifiersState, NamedKey};
use slint::winit_030::winit::event::KeyEvent;
use slint::{ComponentHandle, Model, VecModel};

use self::grid::{Grid, ItemId, Place, Span};
use self::store::Item;
pub(super) use self::store::{Kind, Size};
use super::strip::Cover;
use super::{App, initial, later, model, prompts, windows};
use crate::services::{self, db};
use crate::spaces::SpaceId;
use crate::storage::topsites_db::site_host;
use crate::system::favicons;
use crate::ui::{GalleryEntry, Home, HomeGrid, HomeItem, HomeKind, HomeMorph};

type Pixels = slint::SharedPixelBuffer<slint::Rgba8Pixel>;

/// The home screen in one half of the window.
#[derive(Default)]
struct Half {
    size: Cell<(f32, f32)>,
    /// The page in sight.
    page: Cell<i32>,
    grid: Cell<Option<Grid>>,
    places: RefCell<Vec<(ItemId, Place, Span)>>,
    items: Rc<VecModel<HomeItem>>,
}

impl Half {
    fn place(&self, id: ItemId) -> Option<(Place, Span)> {
        self.places.borrow().iter().find(|(one, ..)| *one == id).map(|(_, place, span)| (*place, *span))
    }
}

/// An icon as it is drawn.
#[derive(Clone)]
struct Tile {
    picture: slint::Image,
    /// Drawn on it, if the site has no icon.
    letter: slint::SharedString,
    colour: (u8, u8, u8),
}

pub struct Desk {
    /// Of the space in front, or of the last one that had something on it.
    store: RefCell<Option<(SpaceId, store::Home)>>,
    halves: [Half; 2],
    grids: Rc<VecModel<HomeGrid>>,
    pages: Rc<VecModel<i32>>,
    /// By host.
    tiles: RefCell<HashMap<String, Tile>>,
    /// Sites that were asked for their icon.
    asked: RefCell<HashSet<String>>,
    /// Some pane shows a home screen, and only that is in the window.
    visible: Cell<bool>,
    alone: Cell<bool>,
    sheet: Cell<i32>,
    /// What the pointer holds, or 0.
    held: Cell<ItemId>,
    /// Counts the changes, to know when the last one is over.
    moves: Cell<u32>,
    unsaved: Cell<bool>,
    /// The stored home screen could not be read: whatever is saved now would take its place.
    unread: Cell<bool>,
    paper: RefCell<Option<wallpaper::Wallpaper>>,
    /// What `paper` is, or is about to be.
    wish: RefCell<Option<background::Wish>>,
    /// The colour an icon grows with, for the glass over it.
    splash: RefCell<Option<Pixels>>,
    facts: widgets::Facts,
}

impl Default for Desk {
    fn default() -> Self {
        Self {
            store: RefCell::default(),
            halves: Default::default(),
            grids: Rc::new(VecModel::from(vec![HomeGrid { cell: 96.0, columns: 12, rows: 6, pages: 1, ..Default::default() }; 2])),
            pages: Rc::new(VecModel::from(vec![0; 2])),
            tiles: RefCell::default(),
            asked: RefCell::default(),
            visible: Cell::default(),
            alone: Cell::default(),
            sheet: Cell::default(),
            held: Cell::default(),
            moves: Cell::default(),
            unsaved: Cell::default(),
            unread: Cell::default(),
            paper: RefCell::default(),
            wish: RefCell::default(),
            splash: RefCell::default(),
            facts: widgets::Facts::default(),
        }
    }
}

impl Desk {
    fn sheet(&self) -> i32 {
        self.sheet.get()
    }
}

fn kind_of(kind: Kind) -> HomeKind {
    match kind {
        Kind::Site | Kind::Unknown => HomeKind::Site,
        Kind::Clock => HomeKind::Clock,
        Kind::Weather => HomeKind::Weather,
        Kind::Calendar => HomeKind::Calendar,
        Kind::Notes => HomeKind::Notes,
        Kind::Tasks => HomeKind::Tasks,
        Kind::Focus => HomeKind::Focus,
        Kind::Music => HomeKind::Music,
        Kind::Downloads => HomeKind::Downloads,
        Kind::Statistics => HomeKind::Statistics,
        Kind::Recent => HomeKind::Recent,
        Kind::Suggested => HomeKind::Suggested,
    }
}

/// How large it is drawn: a window that is too low or too narrow makes it smaller.
fn size_of(span: Span) -> Size {
    let all = [Size::Icon, Size::Small, Size::Medium, Size::Large];
    all.into_iter().find(|size| size.span() == span).unwrap_or(Size::Medium)
}

/// The size of `kind` that comes closest to so many cells.
fn closest_size(kind: Kind, columns: i32, rows: i32) -> Option<Size> {
    let far = |size: &&Size| {
        let span = size.span();
        (span.columns - columns).abs() + (span.rows - rows).abs()
    };
    kind.sizes().iter().min_by_key(far).copied()
}

/// Bring the rows to `new`, both in the order of their numbers. What stays keeps its element, so that it
/// glides to its new place.
fn update_items(rows: &VecModel<HomeItem>, new: Vec<HomeItem>) {
    let mut at = 0;
    for item in new {
        while rows.row_data(at).is_some_and(|old| old.id < item.id) {
            rows.remove(at);
        }
        match rows.row_data(at) {
            Some(old) if old.id == item.id => {
                if old != item {
                    rows.set_row_data(at, item);
                }
            }
            _ => rows.insert(at, item),
        }
        at += 1;
    }
    while rows.row_count() > at {
        rows.remove(at);
    }
}

/// A typed address as an http(s) URL; plain words are refused.
fn address_of(input: &str) -> Option<String> {
    let url = match super::address::parse(input) {
        Some(super::address::Target::Url(url)) => url::Url::parse(&url).ok()?,
        _ => return None,
    };
    site_host(url.as_str()).map(|_| url.into())
}

/// The letter for a site without an icon: W for `en.wikipedia.org`.
fn letter_of(host: &str) -> slint::SharedString {
    initial(&crate::sites::site_of(host))
}

impl App {
    pub(super) fn connect_home(&self) {
        let id = self.id;
        let home = self.ui.global::<Home>();
        home.set_items(self.home.halves[0].items.clone().into());
        home.set_other_items(self.home.halves[1].items.clone().into());
        home.set_grids(self.home.grids.clone().into());
        home.set_pages(self.home.pages.clone().into());
        let gallery = Kind::WIDGETS.map(|kind| {
            let has = |size| kind.sizes().contains(&size);
            GalleryEntry {
                kind: kind_of(kind),
                name: kind.name().into(),
                about: kind.about().into(),
                small: has(Size::Small),
                medium: has(Size::Medium),
                large: has(Size::Large),
            }
        });
        home.set_gallery(model(gallery.to_vec()));
        self.connect_widgets();

        let half = |surface: i32| surface.clamp(0, 1) as usize;
        home.on_resized(move |surface, width, height| windows::on_window(id, move |app| app.home_resized(half(surface), width, height)));
        home.on_open(move |surface, item, aside| windows::on_window(id, move |app| app.open_icon(half(surface), item, aside)));
        home.on_menu(move |surface, item| windows::on_window(id, move |app| app.open_home_menu(half(surface), item, None)));
        home.on_dragged(move |surface, item, x, y| windows::on_window(id, move |app| app.item_dragged(half(surface), item, x, y)));
        home.on_dropped(move |_, _| windows::on_window(id, App::item_dropped));
        home.on_turn_page(move |surface, step| windows::on_window(id, move |app| app.turn_home_page(half(surface), step)));
        home.on_stretched(move |item, columns, rows| windows::on_window(id, move |app| app.item_stretched(item, columns, rows)));
        home.on_add(move |kind, size| windows::on_window(id, move |app| app.add_widget(kind, size)));
        home.on_choose_theme(move |theme| windows::on_window(id, move |app| app.choose_background(&theme)));
        home.on_choose_dim(move |dim| windows::on_window(id, move |app| app.darken_background(dim)));
        home.on_do(move |name, number| windows::on_window(id, move |app| app.home_do(&name, number)));
    }

    /// What is on the home screen. It is read when it is needed for the first time.
    fn with_home<T>(&self, f: impl FnOnce(&mut store::Home) -> T) -> T {
        let space = self.space();
        if self.home.store.borrow().as_ref().is_none_or(|(of, _)| *of != space) {
            self.save_home();
            self.home.unread.set(false);
            let stored = store::Home::load(&db(), space);
            let stored = stored.unwrap_or_else(|err| {
                eprintln!("caliburn: the home screen cannot be read: {err:#}");
                self.home.unread.set(true);
                later(Duration::ZERO, |app| app.error("Your home screen could not be read. What you change on this one will not be saved."));
                store::Home::default()
            });
            *self.home.store.borrow_mut() = Some((space, stored));
        }
        f(&mut self.home.store.borrow_mut().get_or_insert_default().1)
    }

    /// Something is different: save it a little later; many changes make one write.
    fn home_changed(&self) {
        if !self.home.unsaved.replace(true) {
            later(Duration::from_millis(600), App::save_home);
        }
    }

    pub(super) fn save_home(&self) {
        if !self.home.unsaved.replace(false) || self.home.unread.get() {
            return;
        }
        let Some((space, stored)) = self.home.store.borrow().clone() else { return };
        self.write(move |db| {
            if let Err(err) = stored.save(db, space) {
                eprintln!("caliburn: the home screen was not saved: {err:#}");
            }
        });
    }

    // ---------------- In and out of sight ----------------

    /// Called with every change of the panes. `alone`: a home screen is all there is in the window.
    pub(super) fn home_shown(&self, visible: bool, alone: bool) {
        if self.home.alone.replace(alone) != alone {
            self.clear_the_strip();
        }
        if self.home.visible.replace(visible) == visible {
            if visible {
                self.look_at_widgets();
                self.show_recent();
            }
            return;
        }
        if visible {
            self.hang_wallpaper();
            (0..2).for_each(|surface| self.lay_out(surface));
        } else {
            self.leave_home();
            self.look_at_widgets();
            self.rest_wallpaper();
        }
    }

    /// Another space comes to the front, with a home screen of its own.
    pub(super) fn leave_home_screen(&self) {
        self.save_home();
        self.leave_home();
        self.home.visible.set(false);
        self.home.halves.iter().for_each(|half| half.page.set(0));
        self.ui.global::<Home>().set_gliding(false);
        self.rest_wallpaper();
    }

    /// The settings or the system's colours changed.
    pub(super) fn home_look_changed(&self) {
        if self.home.visible.get() || self.home.paper.borrow().is_some() {
            self.hang_wallpaper();
        }
        if self.home.visible.get() {
            self.show_weather();
        }
    }

    /// Nothing is being arranged any more.
    fn leave_home(&self) {
        let home = self.ui.global::<Home>();
        home.set_editing(false);
        home.set_cursor(0);
        home.set_inside(0);
        self.home.held.set(0);
        self.show_sheet(0);
    }

    fn show_sheet(&self, sheet: i32) {
        self.home.sheet.set(sheet);
        self.ui.global::<Home>().set_sheet(sheet);
    }

    // ---------------- Where things lie ----------------

    fn home_resized(&self, surface: usize, width: f32, height: f32) {
        let half = &self.home.halves[surface];
        if width > 1.0 && height > 1.0 && half.size.replace((width, height)) != (width, height) {
            self.lay_out(surface);
        }
    }

    fn lay_out(&self, surface: usize) {
        let half = &self.home.halves[surface];
        let (width, height) = half.size.get();
        if width < 1.0 {
            return;
        }
        let grid = Grid::of(width, height);
        let (items, places, pages) = self.with_home(|home| {
            let (places, pages) = grid::pack(&home.spans(None), &grid);
            let items: HashMap<ItemId, Item> = home.items().map(|item| (item.id, item.clone())).collect();
            (items, places, pages)
        });
        let mut rows = Vec::with_capacity(places.len());
        let mut lying = Vec::with_capacity(places.len());
        for (id, place) in places {
            let Some(item) = items.get(&id) else { continue };
            let span = grid.fit(item.size.span());
            lying.push((id, place, span));
            rows.push(self.row_of(item, place, span));
        }
        rows.sort_by_key(|row| row.id);
        *half.places.borrow_mut() = lying;
        half.grid.set(Some(grid));
        // A thing in the hand may be on its way to a page of its own.
        let last = if self.home.held.get() != 0 { pages } else { pages - 1 };
        half.page.set(half.page.get().clamp(0, last));
        self.home.grids.set_row_data(surface, HomeGrid { cell: grid.cell, columns: grid.columns, rows: grid.rows, left: grid.left, top: grid.top, pages });
        self.home.pages.set_row_data(surface, half.page.get());
        update_items(&half.items, rows);
        self.look_at_widgets();
    }

    fn row_of(&self, item: &Item, place: Place, span: Span) -> HomeItem {
        let tile = (item.kind == Kind::Site).then(|| {
            self.ask_for_icon(&item.url);
            self.tile_of(&item.url)
        });
        HomeItem {
            id: item.id,
            kind: kind_of(item.kind),
            size: size_of(span) as i32,
            page: place.page,
            column: place.column,
            row: place.row,
            columns: span.columns,
            rows: span.rows,
            title: item.label().into(),
            tile: tile.as_ref().map(|tile| tile.picture.clone()).unwrap_or_default(),
            letter: tile.map(|tile| tile.letter).unwrap_or_default(),
            text: item.text.as_str().into(),
        }
    }

    /// The user has just changed something: things glide to their new places.
    fn rearrange(&self) {
        self.home_changed();
        self.ui.global::<Home>().set_gliding(true);
        (0..2).for_each(|surface| self.lay_out(surface));
        let number = self.home.moves.get().wrapping_add(1);
        self.home.moves.set(number);
        later(Duration::from_millis(700), move |app| {
            if app.home.moves.get() == number {
                app.ui.global::<Home>().set_gliding(false);
            }
        });
    }

    fn turn_home_page(&self, surface: usize, step: i32) {
        let half = &self.home.halves[surface];
        let pages = self.home.grids.row_data(surface).map_or(1, |grid| grid.pages);
        let last = if self.home.held.get() != 0 { pages } else { pages - 1 };
        let page = (half.page.get() + step).clamp(0, last);
        half.page.set(page);
        self.look_at_widgets();
        self.home.pages.set_row_data(surface, page);
    }

    /// Which of the stored pages the one in sight belongs to.
    fn stored_page(&self, surface: usize) -> usize {
        let half = &self.home.halves[surface];
        let lying = half.places.borrow().iter().filter(|(_, place, _)| place.page == half.page.get()).map(|(id, ..)| *id).collect::<Vec<_>>();
        self.with_home(|home| home.pages.iter().rposition(|page| page.iter().any(|item| lying.contains(&item.id))).unwrap_or(0))
    }

    // ---------------- Dragging ----------------

    fn item_dragged(&self, surface: usize, id: ItemId, x: f32, y: f32) {
        let half = &self.home.halves[surface];
        let Some(grid) = half.grid.get() else { return };
        self.home.held.set(id);
        let page = half.page.get();
        let moved = self.with_home(|home| {
            let Some(size) = home.get(id).map(|item| item.size) else { return false };
            let (to, at) = grid::target(&home.spans(Some(id)), (id, size.span()), &grid, page, x, y);
            let before = home.spans(None);
            home.move_to(id, to, at);
            home.spans(None) != before
        });
        if moved {
            self.rearrange();
        }
    }

    fn item_dropped(&self) {
        self.home.held.set(0);
        self.rearrange();
    }

    fn item_stretched(&self, id: ItemId, columns: i32, rows: i32) {
        let size = self.with_home(|home| {
            let item = home.get(id)?;
            closest_size(item.kind, columns, rows).filter(|size| *size != item.size)
        });
        if let Some(size) = size {
            self.resize_item(id, size);
        }
    }

    fn resize_item(&self, id: ItemId, size: Size) {
        self.with_home(|home| {
            if let Some(item) = home.get_mut(id) {
                item.size = size;
            }
        });
        self.rearrange();
    }

    // ---------------- Adding and removing ----------------

    fn add_widget(&self, kind: HomeKind, size: i32) {
        let Some(kind) = Kind::WIDGETS.into_iter().find(|one| kind_of(*one) == kind) else { return };
        let size = Size::WIDGETS.get((size - 1).max(0) as usize).copied().filter(|size| kind.sizes().contains(size)).unwrap_or(kind.sizes()[0]);
        self.add_item(Item::widget(kind, size));
        self.show_sheet(0);
    }

    fn add_item(&self, item: Item) {
        let surface = self.shell().get_focused_pane().clamp(0, 1) as usize;
        let page = self.stored_page(surface);
        let Some(id) = self.with_home(|home| home.add(item, page)) else {
            return self.error("The home screen is full. Remove something first.");
        };
        self.rearrange();
        // Its page may have had no room.
        if let Some((place, _)) = self.home.halves[surface].place(id) {
            self.turn_home_page(surface, place.page - self.home.halves[surface].page.get());
        }
    }

    fn remove_item(&self, id: ItemId) {
        let Some(removed) = self.with_home(|home| home.remove(id)) else { return };
        let home = self.ui.global::<Home>();
        if home.get_cursor() == id {
            home.set_cursor(0);
        }
        self.rearrange();
        let message = format!("“{}” was removed.", removed.item.label());
        let space = self.space();
        self.toast_with(&message, "Undo", move |app| {
            // It was on the home screen of that one.
            app.enter_space(space);
            app.with_home(|home| home.put_back(removed));
            app.rearrange();
        });
    }

    fn ask_for_site(&self) {
        let spec = prompts::Spec {
            title: "Add a site".into(),
            message: "It gets an icon on the home screen.".into(),
            input: Some(("Address".into(), String::new())),
            accept: "Add".into(),
            reject: "Cancel".into(),
            ..Default::default()
        };
        self.prompt(None, spec, |app, answer| {
            let Some(answer) = answer else { return };
            let Some(url) = address_of(&answer.input) else {
                return app.error("Enter a web address, like example.com.");
            };
            app.add_item(Item::site(&url, ""));
            app.fetch_icon(services::host_of(&url));
        });
    }

    fn ask_for_name(&self, id: ItemId) {
        let Some(name) = self.with_home(|home| home.get(id).map(Item::label)) else { return };
        let spec = prompts::Spec {
            title: "Rename".into(),
            input: Some(("Name".into(), name)),
            accept: "Rename".into(),
            reject: "Cancel".into(),
            ..Default::default()
        };
        self.prompt(None, spec, move |app, answer| {
            let Some(answer) = answer else { return };
            app.with_home(|home| {
                if let Some(item) = home.get_mut(id) {
                    item.title = answer.input.trim().chars().take(80).collect();
                }
            });
            app.rearrange();
        });
    }

    // ---------------- Icons ----------------

    fn tile_of(&self, url: &str) -> Tile {
        let host = services::host_of(url);
        if let Some(tile) = self.home.tiles.borrow().get(&host) {
            return tile.clone();
        }
        let dir = favicons::cache_dir();
        let icon = tile::stored(&dir, &host);
        let drawn = tile::draw(icon.as_ref(), tile::colour_of(site_host(url).as_deref().unwrap_or(&host)));
        let letter = if icon.is_some() { Default::default() } else { letter_of(&host) };
        let tile = Tile { picture: slint::Image::from_rgba8(drawn.picture), letter, colour: drawn.colour };
        self.home.tiles.borrow_mut().insert(host, tile.clone());
        tile
    }

    /// Get a large icon of a site on the home screen, from the site itself. It has to know the user already:
    /// neither the examples of the first start nor bookmarks from another browser tell anybody anything.
    fn ask_for_icon(&self, url: &str) {
        let host = services::host_of(url);
        let asked = self.home.asked.borrow().contains(&host);
        if !asked && db().was_visited(self.space(), &host).unwrap_or(false) {
            self.fetch_icon(host);
        }
    }

    fn fetch_icon(&self, host: String) {
        let dir = favicons::cache_dir();
        if !self.home.asked.borrow_mut().insert(host.clone()) || !favicons::needs_fetch(&dir, &host) {
            return;
        }
        let id = self.id;
        self.services.runtime.spawn(async move {
            let _ = tokio::time::timeout(Duration::from_secs(20), favicons::fetch(&dir, &host)).await;
            if favicons::cached_bytes(&dir, &host).is_some() {
                windows::on_window(id, move |app| app.icon_is_there(&host));
            }
        });
    }

    /// A site has an icon now.
    pub(super) fn icon_is_there(&self, host: &str) {
        let known = self.home.tiles.borrow_mut().remove(host).is_some();
        if !known {
            return;
        }
        self.icons.borrow_mut().remove(host);
        (0..2).for_each(|surface| self.lay_out(surface));
        self.show_suggestions_widget();
        self.show_recent();
    }

    fn open_icon(&self, surface: usize, id: ItemId, aside: bool) {
        let Some(url) = self.with_home(|home| home.get(id).map(|item| item.url.clone())).filter(|url| !url.is_empty()) else { return };
        if aside {
            return self.open_tab(&url, false);
        }
        let Some(tab) = self.strip.borrow().panes().get(surface).copied() else { return };
        if tab != self.strip.borrow().active {
            self.select(tab);
        }
        let grows = surface == 0 && self.aim_at(id, &url) && self.turn(4);
        self.leave_for(tab, &url, if grows { Cover::Icon } else { Cover::Home });
        self.ui.invoke_focus_page();
    }

    /// The icon on the page in sight becomes the page, or the page the icon. False if it is not there.
    fn aim_at(&self, id: ItemId, url: &str) -> bool {
        let half = &self.home.halves[0];
        let (Some(grid), Some((place, _))) = (half.grid.get(), half.place(id)) else { return false };
        if place.page != half.page.get() {
            return false;
        }
        let tile = self.tile_of(url);
        let unit = grid.cell / 96.0;
        let side = 60.0 * unit;
        let (r, g, b) = tile.colour;
        let settled = tile::settled(tile.colour, self.home.paper.borrow().as_ref().is_none_or(|paper| paper.dark));
        *self.home.splash.borrow_mut() = Some(Pixels::clone_from_slice(&[settled.0, settled.1, settled.2, 255], 1, 1));
        self.ui.global::<Home>().set_morph(HomeMorph {
            x: grid.left + place.column as f32 * grid.cell + (grid.cell - side) / 2.0,
            y: grid.top + place.row as f32 * grid.cell + 8.0 * unit,
            side,
            tile: tile.picture,
            letter: tile.letter,
            colour: slint::Color::from_rgb_u8(r, g, b),
            settled: slint::Color::from_rgb_u8(settled.0, settled.1, settled.2),
        });
        true
    }

    /// The same for a page of a site that has an icon there.
    pub(super) fn aim_at_icon(&self, page: &str) -> bool {
        let Some(host) = site_host(page) else { return false };
        let sight = self.home.halves[0].page.get();
        let found = self.with_home(|home| {
            let sites = home.items().filter(|item| item.kind == Kind::Site && site_host(&item.url).as_ref() == Some(&host));
            sites.map(|item| (item.id, item.url.clone())).collect::<Vec<_>>()
        });
        let there = found.into_iter().find(|(id, _)| self.home.halves[0].place(*id).is_some_and(|(place, _)| place.page == sight));
        there.is_some_and(|(id, url)| self.aim_at(id, &url))
    }

    // ---------------- By name ----------------

    pub(super) fn home_do(&self, name: &str, number: i32) {
        let home = self.ui.global::<Home>();
        match name {
            "touched" => {
                home.set_cursor(0);
                home.set_inside(0);
                self.page_pressed(number.clamp(0, 1) as usize);
            }
            "edit" => {
                let editing = !home.get_editing();
                home.set_editing(editing);
                home.set_inside(0);
                self.ui.invoke_focus_page();
            }
            "leave" => {
                home.set_inside(0);
                self.ui.invoke_focus_page();
            }
            "remove" => self.remove_item(number),
            "gallery" => {
                home.set_editing(true);
                // They are shown with what they would tell, all of them.
                self.show_sheet(1);
                self.fill_all_widgets();
                self.ui.invoke_focus_page();
            }
            "backgrounds" => {
                self.show_backgrounds();
                self.show_sheet(2);
                self.ui.invoke_focus_page();
            }
            "close-sheet" => self.show_sheet(0),
            "add-site" => self.ask_for_site(),
            "choose-picture" => self.choose_picture(),
            "remove-picture" => self.remove_picture(),
            _ => self.widget_do(name, number),
        }
    }

    pub(super) fn run_home_menu(&self, surface: usize, id: ItemId, command: &str) {
        let url = || self.with_home(|home| home.get(id).map(|item| item.url.clone())).unwrap_or_default();
        match command {
            "open" => self.open_icon(surface, id, false),
            "open-tab" => self.open_tab(&url(), true),
            "open-background" => self.open_tab(&url(), false),
            "copy" => crate::system::clipboard::copy_text(&url()),
            "rename" => self.ask_for_name(id),
            "remove" => self.remove_item(id),
            "small" => self.resize_item(id, Size::Small),
            "medium" => self.resize_item(id, Size::Medium),
            "large" => self.resize_item(id, Size::Large),
            "cities" => self.ask_for_cities(id),
            "edit" | "gallery" | "backgrounds" | "add-site" => self.home_do(command, 0),
            _ => self.widget_do(command, 0),
        }
        if !self.modal() {
            self.ui.invoke_focus_page();
        }
    }

    /// For the menu of a thing: what it is, how large, and which sizes it has.
    pub(super) fn home_item(&self, id: ItemId) -> Option<(Kind, Size, &'static [Size])> {
        self.with_home(|home| home.get(id).map(|item| (item.kind, item.size, item.kind.sizes())))
    }

    // ---------------- Keyboard ----------------

    /// The page in front is the home screen and has the keyboard. True if the key was for it.
    pub(super) fn home_key(&self, event: &KeyEvent, modifiers: ModifiersState) -> bool {
        let home = self.ui.global::<Home>();
        let surface = self.shell().get_focused_pane().clamp(0, 1) as usize;
        let cursor = home.get_cursor();
        let Key::Named(key) = &event.logical_key else { return false };
        let way = match key {
            NamedKey::ArrowLeft => Some((-1, 0)),
            NamedKey::ArrowRight => Some((1, 0)),
            NamedKey::ArrowUp => Some((0, -1)),
            NamedKey::ArrowDown => Some((0, 1)),
            _ => None,
        };
        if self.home.sheet() != 0 {
            return self.sheet_key(key, way);
        }
        if let Some((dx, dy)) = way {
            if modifiers.control_key() { self.push_item(surface, cursor, dx, dy) } else { self.move_cursor(surface, dx, dy) }
            return true;
        }
        match key {
            NamedKey::PageUp => self.turn_home_page(surface, -1),
            NamedKey::PageDown => self.turn_home_page(surface, 1),
            NamedKey::Enter | NamedKey::Space if cursor != 0 => self.press_item(surface, cursor, modifiers.control_key()),
            NamedKey::ContextMenu => self.open_home_menu(surface, cursor, self.middle_of(surface, cursor)),
            NamedKey::F10 if modifiers.shift_key() => self.open_home_menu(surface, cursor, self.middle_of(surface, cursor)),
            NamedKey::Delete if cursor != 0 => self.remove_item(cursor),
            _ => return false,
        }
        true
    }

    /// The middle of a thing in sight, in the window. Of the home screen, if there is no such thing.
    fn middle_of(&self, surface: usize, id: ItemId) -> Option<(f32, f32)> {
        let half = &self.home.halves[surface];
        let (left, top) = self.pane_origin(surface);
        let (width, height) = half.size.get();
        let there = half.grid.get().zip(half.place(id)).filter(|(_, (place, _))| place.page == half.page.get());
        let (x, y) = there.map_or((width / 2.0, height / 3.0), |(grid, (place, span))| {
            let middle = |start: f32, at: i32, span: i32| start + (at as f32 + span as f32 / 2.0) * grid.cell;
            (middle(grid.left, place.column, span.columns), middle(grid.top, place.row, span.rows))
        });
        Some((left + x, top + y))
    }

    /// In the sheet with the widgets: up and down through the list, left and right through the sizes.
    fn sheet_key(&self, key: &NamedKey, way: Option<(i32, i32)>) -> bool {
        let home = self.ui.global::<Home>();
        if self.home.sheet() == 1 {
            let row = home.get_gallery_row();
            if let Some((dx, dy)) = way {
                home.set_gallery_row((row + dy).clamp(0, Kind::WIDGETS.len() as i32 - 1));
                home.set_gallery_size((home.get_gallery_size() + dx).clamp(1, 3));
                return true;
            }
            if *key == NamedKey::Enter {
                self.add_widget(kind_of(Kind::WIDGETS[row.max(0) as usize % Kind::WIDGETS.len()]), home.get_gallery_size());
                return true;
            }
        } else if let Some((dx, dy)) = way {
            let themes = home.get_themes();
            let at = themes.iter().position(|theme| theme.id == home.get_theme()).unwrap_or(0) as i32;
            if let Some(theme) = themes.row_data((at + dx + 3 * dy).clamp(0, themes.row_count() as i32 - 1) as usize) {
                // The arrows only look at pictures; they open no dialog.
                if theme.id != "custom" || home.get_has_picture() {
                    self.choose_background(&theme.id);
                }
            }
            return true;
        } else if home.get_theme() == "custom" && matches!(key, NamedKey::PageUp | NamedKey::PageDown) {
            let step = crate::config::NEWTAB_DIM_MAX / 10.0;
            self.darken_background(home.get_dim() + if *key == NamedKey::PageUp { step } else { -step });
            return true;
        }
        false
    }

    fn move_cursor(&self, surface: usize, dx: i32, dy: i32) {
        let home = self.ui.global::<Home>();
        let half = &self.home.halves[surface];
        let next = {
            let places = half.places.borrow();
            let here = places.iter().filter(|(_, place, _)| place.page == half.page.get());
            match home.get_cursor() {
                id if here.clone().any(|(one, ..)| *one == id) => grid::neighbour(&places, id, dx, dy),
                _ => here.min_by_key(|(_, place, _)| (place.row, place.column)).map(|(id, ..)| *id),
            }
        };
        let Some(next) = next else { return };
        home.set_cursor(next);
        if let Some((place, _)) = half.place(next) {
            self.turn_home_page(surface, place.page - half.page.get());
        }
    }

    /// Change places with what lies next to it that way.
    fn push_item(&self, surface: usize, id: ItemId, dx: i32, dy: i32) {
        let half = &self.home.halves[surface];
        let next = grid::neighbour(&half.places.borrow(), id, dx, dy);
        let moved = self.with_home(|home| {
            let (Some(from), Some(to)) = (home.place(id), next.and_then(|next| home.place(next))) else { return false };
            // Counted without the thing itself, the place of one further on is one less; but it goes behind it.
            home.move_to(id, to.0, if from.0 == to.0 || dx + dy < 0 { to.1 } else { to.1 + 1 });
            true
        });
        if moved {
            self.rearrange();
            if let Some((place, _)) = half.place(id) {
                self.turn_home_page(surface, place.page - half.page.get());
            }
        }
    }

    fn press_item(&self, surface: usize, id: ItemId, aside: bool) {
        let Some((kind, ..)) = self.home_item(id) else { return };
        match kind {
            Kind::Site => self.open_icon(surface, id, aside),
            Kind::Notes | Kind::Tasks => self.ui.global::<Home>().set_inside(id),
            _ => self.press_widget(kind),
        }
    }

    /// Esc: one step back towards the plain home screen. False if it is there already.
    pub(super) fn home_escape(&self) -> bool {
        let home = self.ui.global::<Home>();
        if self.home.sheet() != 0 {
            self.show_sheet(0);
        } else if home.get_editing() {
            home.set_editing(false);
        } else if home.get_cursor() != 0 {
            home.set_cursor(0);
        } else {
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: i32, column: i32) -> HomeItem {
        HomeItem { id, column, ..Default::default() }
    }

    #[test]
    fn rows_that_stay_are_changed_in_place() {
        let rows = VecModel::from(vec![row(1, 0), row(3, 1), row(4, 2)]);
        update_items(&rows, vec![row(1, 0), row(2, 5), row(4, 1), row(7, 2)]);
        assert_eq!(rows.iter().map(|row| (row.id, row.column)).collect::<Vec<_>>(), [(1, 0), (2, 5), (4, 1), (7, 2)]);
        update_items(&rows, Vec::new());
        assert_eq!(rows.row_count(), 0);
    }

    #[test]
    fn the_corner_of_a_widget_finds_a_size_it_has() {
        assert_eq!(closest_size(Kind::Weather, 2, 2), Some(Size::Small));
        assert_eq!(closest_size(Kind::Weather, 4, 3), Some(Size::Medium));
        assert_eq!(closest_size(Kind::Weather, 5, 5), Some(Size::Large));
        assert_eq!(closest_size(Kind::Music, 5, 5), Some(Size::Medium), "there is no large one");
        assert_eq!(closest_size(Kind::Recent, 1, 1), Some(Size::Medium));
        assert_eq!(Size::WIDGETS.map(|size| size_of(size.span())), Size::WIDGETS);
    }

    #[test]
    fn addresses_of_sites_are_checked() {
        assert_eq!(address_of("github.com").as_deref(), Some("https://github.com/"));
        assert_eq!(address_of(" http://localhost:3000/app ").as_deref(), Some("http://localhost:3000/app"));
        for bad in ["hello", "two words.com", "", "javascript:alert(1)", "file:///etc/passwd", "caliburn://settings"] {
            assert_eq!(address_of(bad), None, "{bad}");
        }
    }
}
