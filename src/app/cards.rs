//! All tabs as cards: the page makes itself small and takes its place among the others.
//!
//! A card shows a small picture of its page, taken when the page goes to the back. Pictures live in
//! memory only, packed, and are unpacked for the cards that are in sight.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use slint::{Model, Rgba8Pixel, SharedPixelBuffer, VecModel};

use super::strip::{Cover, TabId};
use super::{App, later, windows};
use crate::cef_engine::ViewId;
use crate::ui::{Card, TabRow};

/// A packed picture (JPEG) of a page.
pub type Picture = Arc<Vec<u8>>;

const QUALITY: u8 = 82;
/// How round a card is, as a part of its width. `ui/cards.slint` has the same number.
const ROUND: f32 = 0.055;

#[derive(Default)]
pub struct Cards {
    /// The view is open, or on its way in.
    open: Cell<bool>,
    model: Rc<VecModel<Card>>,
    /// The pictures of the cards in sight. A picture that is being unpacked is `None`.
    pictures: RefCell<HashMap<TabId, Option<slint::Image>>>,
    /// The first and the last place in sight.
    seen: Cell<(i32, i32)>,
    /// How high a picture is, as a part of its width.
    ratio: Cell<f32>,
    /// The picture that stands in for a page that is waking up.
    waking: RefCell<Option<(TabId, slint::Image)>>,
}

impl Cards {
    pub fn is_open(&self) -> bool {
        self.open.get()
    }

    pub fn model(&self) -> Rc<VecModel<Card>> {
        self.model.clone()
    }
}

/// What a page shows may be kept as a picture. Passwords may not.
fn may_be_kept(url: &str) -> bool {
    !url.starts_with("caliburn://passwords")
}

fn pack(picture: &SharedPixelBuffer<Rgba8Pixel>) -> Result<Vec<u8>> {
    let rgb: Vec<u8> = picture.as_slice().iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    let mut packed = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut packed, QUALITY).encode(
        &rgb,
        picture.width(),
        picture.height(),
        image::ExtendedColorType::Rgb8,
    )?;
    Ok(packed)
}

fn unpack(packed: &[u8]) -> Result<SharedPixelBuffer<Rgba8Pixel>> {
    let picture = image::load_from_memory_with_format(packed, image::ImageFormat::Jpeg)?.into_rgba8();
    Ok(SharedPixelBuffer::clone_from_slice(picture.as_raw(), picture.width(), picture.height()))
}

/// The part of `picture` that a card of this shape has room for, from the top, with round corners.
/// Corners that are part of the picture need no layer of their own on the graphics card.
fn fit(picture: &SharedPixelBuffer<Rgba8Pixel>, ratio: f32) -> SharedPixelBuffer<Rgba8Pixel> {
    let (from_width, from_height) = (picture.width(), picture.height());
    let width = from_width.min((from_height as f32 / ratio).round().max(1.0) as u32);
    let height = from_height.min((width as f32 * ratio).round().max(1.0) as u32);
    let left = (from_width - width) / 2;
    let mut card = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    let round = width as f32 * ROUND;
    let pixels = picture.as_slice();
    for (index, out) in card.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = (index as u32 % width, index as u32 / width);
        *out = pixels[(y * from_width + left + x) as usize];
        // How far into the corner's square, seen from the middle of its circle.
        let into = |at: u32, size: u32| {
            let at = at as f32 + 0.5;
            (round - at).max(at - (size as f32 - round)).max(0.0)
        };
        let far = into(x, width).hypot(into(y, height));
        out.a = ((round - far + 0.5).clamp(0.0, 1.0) * 255.0) as u8;
    }
    card
}

/// The shadow of a card, as a picture to be stretched to the card's size. A `drop-shadow` would be
/// blurred again for every size a card has on its way, which costs more than all the rest.
/// Around the card is a margin of `Look.shade` in `cards.slint`.
fn shadow() -> SharedPixelBuffer<Rgba8Pixel> {
    const CARD: (f32, f32) = (200.0, 120.0);
    const MARGIN: f32 = 24.0;
    const SOFT: f32 = 5.0;
    let (width, height) = ((CARD.0 + 2.0 * MARGIN) as u32, (CARD.1 + 2.0 * MARGIN) as u32);
    let mut picture = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    let round = CARD.0 * ROUND;
    for (index, out) in picture.make_mut_slice().iter_mut().enumerate() {
        // How far beyond the straight part of the edge, seen from the middle.
        let beyond = |at: u32, all: u32, card: f32| (at as f32 + 0.5 - all as f32 / 2.0).abs() - card / 2.0 + round;
        let (x, y) = (beyond(index as u32 % width, width, CARD.0), beyond(index as u32 / width, height, CARD.1));
        let outside = x.max(0.0).hypot(y.max(0.0)) + x.max(y).min(0.0) - round;
        // Close to what a Gaussian blur makes of an edge.
        *out = Rgba8Pixel { a: (255.0 / (1.0 + (1.7 * outside / SOFT).exp())) as u8, ..Default::default() };
    }
    picture
}

fn key(row: &TabRow) -> (i32, i32) {
    (row.kind, row.id)
}

/// The cards for `rows`. A closed tab's card stays where it was while it shrinks away; the others
/// have moved up already. The label of an open group is on the group's first card.
fn deal(rows: Vec<TabRow>, shown: &VecModel<Card>, leaving: &HashSet<TabId>) -> Vec<Card> {
    let mut place = 0;
    let mut cards: Vec<Card> = rows
        .into_iter()
        .map(|tab| {
            let cell = place;
            if tab.kind == 0 || tab.collapsed {
                place += 1;
            }
            Card { tab, cell, ..Default::default() }
        })
        .collect();
    let left = shown.iter().filter(|c| c.tab.kind == 0 && leaving.contains(&c.tab.id) && !cards.iter().any(|n| key(&n.tab) == key(&c.tab)));
    let left: Vec<Card> = left
        .map(|mut card| {
            card.tab.closing = true;
            card
        })
        .collect();
    cards.extend(left);
    cards
}

/// Bring `model` to `cards`. Every card's element belongs to the same tab for as long as it lives, so
/// that it can glide when its place changes; the order in the model means nothing.
fn update(model: &VecModel<Card>, cards: Vec<Card>) {
    let mut cards: HashMap<_, _> = cards.into_iter().enumerate().map(|(at, c)| (key(&c.tab), (at, c))).collect();
    for at in (0..model.row_count()).rev() {
        let Some(old) = model.row_data(at) else { continue };
        match cards.remove(&key(&old.tab)) {
            Some((_, new)) if new != old => model.set_row_data(at, new),
            Some(_) => {}
            None => {
                model.remove(at);
            }
        }
    }
    let mut new: Vec<_> = cards.into_values().collect();
    new.sort_by_key(|(at, _)| *at);
    new.into_iter().for_each(|(_, card)| model.push(card));
}

/// Where the keyboard goes from `at` with a step of `by` (a whole row at once is `by` columns).
fn step(at: i32, by: i32, count: i32) -> i32 {
    let to = at + by;
    if (0..count).contains(&to) {
        to
    } else if by > 1 && at / by < (count - 1) / by {
        // Nothing right below, but there is another row.
        count - 1
    } else {
        at.clamp(0, (count - 1).max(0))
    }
}

impl App {
    // ---------------- Opening and closing ----------------

    pub(super) fn open_cards(&self) {
        let shell = self.shell();
        if self.is_app() || self.modal() || !self.ready.get() || self.cards.open.replace(true) {
            return;
        }
        self.close_find();
        self.close_popover();
        self.close_toast();
        shell.set_tooltip("".into());
        shell.set_tab_filter("".into());
        shell.set_card_ring(false);
        if shell.get_card_shadow().size().width == 0 {
            shell.set_card_shadow(slint::Image::from_rgba8(shadow()));
        }
        for id in self.strip.borrow().panes() {
            self.take_picture(id);
        }
        self.sync_tabs();
        shell.set_card_cursor(shell.get_card_active());
        shell.set_cards(true);
        self.ui.invoke_focus_page();
    }

    /// Back to the page. The cards stay until it covers them again.
    pub(super) fn close_cards(&self) {
        if !self.cards.open.replace(false) {
            return;
        }
        let shell = self.shell();
        shell.set_tab_filter("".into());
        self.deal_cards();
        shell.set_cards(false);
        self.ui.invoke_focus_page();
        let time = Duration::from_millis(shell.get_cards_time() as u64 + 60);
        later(time, |app| {
            if !app.cards.is_open() {
                app.cards.model.clear();
                app.cards.pictures.borrow_mut().clear();
                app.show_waiting();
            }
        });
    }

    /// The cards for the tabs there are now.
    pub(super) fn deal_cards(&self) {
        let shell = self.shell();
        let filter = shell.get_tab_filter();
        let rows = self.tab_rows(&filter);
        let mut cards = deal(rows, &self.cards.model, &self.leaving.borrow());
        let pictures = self.cards.pictures.borrow();
        for card in &mut cards {
            card.home = card.tab.kind == 0 && self.strip.borrow().get(card.tab.id).is_some_and(|t| t.shows_home());
            if card.tab.kind == 0
                && let Some(Some(picture)) = pictures.get(&card.tab.id)
            {
                (card.picture, card.has_picture) = (picture.clone(), true);
            }
        }
        let count = cards.iter().filter(|c| !c.tab.closing && (c.tab.kind == 0 || c.tab.collapsed)).count() as i32;
        let active = cards.iter().find(|c| c.tab.active && !c.tab.closing).map_or(0, |c| c.cell);
        drop(pictures);
        shell.set_card_count(count);
        shell.set_card_active(active);
        if shell.get_card_cursor() >= count {
            shell.set_card_cursor((count - 1).max(0));
        }
        update(&self.cards.model, cards);
        self.unpack_pictures();
    }

    // ---------------- Choosing ----------------

    /// The card the keyboard is on: its kind and its number.
    fn card_at_cursor(&self) -> Option<(i32, i32)> {
        let cursor = self.shell().get_card_cursor();
        self.cards.model.iter().find(|c| c.cell == cursor && !c.tab.closing && (c.tab.kind == 0 || c.tab.collapsed)).map(|c| key(&c.tab))
    }

    pub(super) fn cards_command(&self, name: &str) {
        match name {
            "cards" if self.cards.is_open() => self.close_cards(),
            "cards" => self.open_cards(),
            "cards-escape" if !self.shell().get_tab_filter().is_empty() => {
                self.shell().set_tab_filter("".into());
                self.cards_filtered();
            }
            "cards-escape" => self.close_cards(),
            "card-open" => match self.card_at_cursor() {
                Some((0, id)) => self.tab_command("select", id),
                Some((_, group)) => self.tab_command("toggle-group", group),
                None => {}
            },
            "card-close" => {
                if let Some((0, id)) = self.card_at_cursor() {
                    self.close_tab(id);
                }
            }
            _ => {}
        }
    }

    pub(super) fn cards_filtered(&self) {
        let shell = self.shell();
        shell.set_card_cursor(0);
        shell.set_card_ring(!shell.get_tab_filter().is_empty());
        self.deal_cards();
        if shell.get_tab_filter().is_empty() {
            shell.set_card_cursor(shell.get_card_active());
        }
    }

    pub(super) fn card_step(&self, by: i32) {
        let shell = self.shell();
        shell.set_card_ring(true);
        shell.set_card_cursor(step(shell.get_card_cursor(), by, shell.get_card_count()));
    }

    /// A card is being dragged and is over another place now.
    pub(super) fn card_moved(&self, id: TabId, to: i32) {
        let delta = {
            let mut places = Vec::new();
            // Rows and places differ by the labels of open groups.
            for (row, r) in self.tab_rows("").into_iter().enumerate() {
                if r.kind == 0 || r.collapsed {
                    places.push((row as i32, r.kind == 0 && r.id == id));
                }
            }
            let from = places.iter().find(|(_, own)| *own).map(|(row, _)| *row);
            let to = usize::try_from(to).ok().and_then(|to| places.get(to)).map(|(row, _)| *row);
            from.zip(to).map(|(from, to)| to - from)
        };
        if let Some(delta) = delta.filter(|d| *d != 0) {
            self.strip.borrow_mut().move_row(id, delta);
            self.sync();
        }
    }

    // ---------------- Pictures ----------------

    /// Keep how the tab's page looks now.
    pub(super) fn take_picture(&self, id: TabId) {
        let view = self.strip.borrow().get(id).filter(|t| may_be_kept(&t.url) && !t.is_home() && t.cover == Cover::None).and_then(|t| t.view.clone());
        let Some(view) = view.filter(|_| !self.is_app()) else { return };
        let (window, runtime) = (self.id, self.services.runtime.handle().clone());
        view.picture(move |picture| {
            runtime.spawn_blocking(move || match pack(&picture) {
                Ok(packed) => windows::on_window(window, move |app| app.keep_picture(id, Arc::new(packed))),
                Err(err) => eprintln!("caliburn: no picture of the page for its card: {err:#}"),
            });
        });
    }

    fn keep_picture(&self, id: TabId, picture: Picture) {
        if let Some(tab) = self.strip.borrow_mut().get_mut(id) {
            tab.picture = Some(picture);
        }
        if self.cards.is_open() {
            // The old one stays on the card until the new one is there.
            if self.cards.pictures.borrow().get(&id).is_some_and(Option::is_some) {
                self.unpack_picture(id);
            } else {
                self.cards.pictures.borrow_mut().remove(&id);
                self.unpack_pictures();
            }
        }
    }

    /// These places are in sight, on cards of this shape.
    pub(super) fn cards_seen(&self, first: i32, last: i32, ratio: f32) {
        if self.cards.ratio.replace(ratio) != ratio {
            self.cards.pictures.borrow_mut().clear();
        }
        self.cards.seen.set((first, last));
        self.unpack_pictures();
    }

    /// Unpack the pictures of the cards in sight, and forget those far away.
    fn unpack_pictures(&self) {
        let (first, last) = self.cards.seen.get();
        let room = last - first + 1;
        if !self.cards.is_open() || self.cards.ratio.get() <= 0.0 {
            return;
        }
        let near: HashSet<TabId> = self
            .cards
            .model
            .iter()
            .filter(|c| c.tab.kind == 0 && (first - room / 2..=last + room / 2).contains(&c.cell))
            .map(|c| c.tab.id)
            .collect();
        self.cards.pictures.borrow_mut().retain(|id, _| near.contains(id));
        for id in near {
            if !self.cards.pictures.borrow().contains_key(&id) {
                self.unpack_picture(id);
            }
        }
    }

    fn unpack_picture(&self, id: TabId) {
        let Some(packed) = self.strip.borrow().get(id).and_then(|t| t.picture.clone()) else { return };
        self.cards.pictures.borrow_mut().entry(id).or_default();
        let (window, ratio) = (self.id, self.cards.ratio.get());
        self.services.runtime.spawn_blocking(move || {
            let Ok(picture) = unpack(&packed).map(|p| fit(&p, ratio)) else { return };
            windows::on_window(window, move |app| app.show_picture(id, picture));
        });
    }

    fn show_picture(&self, id: TabId, picture: SharedPixelBuffer<Rgba8Pixel>) {
        // Scrolled away or closed in the meantime.
        let Some(slot) = self.cards.pictures.borrow_mut().get_mut(&id).map(|p| p.insert(slint::Image::from_rgba8(picture)).clone()) else { return };
        let model = &self.cards.model;
        if let Some((at, mut card)) = model.iter().enumerate().find(|(_, c)| c.tab.kind == 0 && c.tab.id == id) {
            (card.picture, card.has_picture) = (slot, true);
            model.set_row_data(at, card);
        }
    }

    /// What the page of a sleeping tab looked like, until it is awake.
    pub(super) fn picture_while_waking(&self, view: ViewId) -> Option<slint::Image> {
        let (id, packed) = self.strip.borrow_mut().by_view(view).and_then(|t| Some((t.id, t.picture.clone()?)))?;
        if let Some((for_tab, picture)) = &*self.cards.waking.borrow()
            && *for_tab == id
        {
            return Some(picture.clone());
        }
        let picture = slint::Image::from_rgba8(unpack(&packed).ok()?);
        *self.cards.waking.borrow_mut() = Some((id, picture.clone()));
        Some(picture)
    }

    /// The page itself is there.
    pub(super) fn is_awake(&self) {
        self.cards.waking.borrow_mut().take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(id: i32) -> TabRow {
        TabRow { id, ..Default::default() }
    }
    #[test]
    fn the_shadow_is_dark_under_the_card_and_gone_at_its_edge() {
        let shadow = shadow();
        let at = |x: u32, y: u32| shadow.as_slice()[(y * shadow.width() + x) as usize].a;
        let (middle, end) = (shadow.width() / 2, shadow.height() - 1);
        assert_eq!(at(middle, end / 2), 255);
        assert!((100..155).contains(&at(middle, 24)), "half at the edge of the card: {}", at(middle, 24));
        assert!([at(0, 0), at(middle, 0), at(0, end / 2), at(middle, end)].iter().all(|a| *a <= 1));
    }

    fn group(id: i32, collapsed: bool) -> TabRow {
        TabRow { kind: 1, id, collapsed, ..Default::default() }
    }
    fn places(model: &VecModel<Card>) -> Vec<(i32, i32, bool)> {
        model.iter().map(|c| (c.tab.id, c.cell, c.tab.closing)).collect()
    }

    #[test]
    fn every_tab_has_a_place_and_a_closed_group_is_one_card() {
        let none = VecModel::default();
        let cards = deal(vec![tab(1), group(9, false), tab(2), tab(3), group(8, true), tab(4)], &none, &HashSet::new());
        let places: Vec<_> = cards.iter().map(|c| (c.tab.id, c.cell)).collect();
        assert_eq!(places, [(1, 0), (9, 1), (2, 1), (3, 2), (8, 3), (4, 4)], "an open group's label is on its first card");
    }

    #[test]
    fn a_card_belongs_to_its_tab_whatever_the_order() {
        let model = VecModel::default();
        let none = HashSet::new();
        update(&model, deal(vec![tab(1), tab(2), tab(3)], &model, &none));
        update(&model, deal(vec![tab(3), tab(1), tab(2), tab(4)], &model, &none));
        assert_eq!(places(&model), [(1, 1, false), (2, 2, false), (3, 0, false), (4, 3, false)]);
        // Closed: it shrinks where it was while the next one takes its place.
        update(&model, deal(vec![tab(3), tab(2), tab(4)], &model, &HashSet::from([1])));
        assert_eq!(places(&model), [(1, 1, true), (2, 1, false), (3, 0, false), (4, 2, false)]);
        update(&model, deal(vec![tab(3), tab(2), tab(4)], &model, &none));
        assert_eq!(places(&model), [(2, 1, false), (3, 0, false), (4, 2, false)]);
    }

    #[test]
    fn the_keyboard_walks_over_the_cards() {
        // Three columns: 0 1 2 / 3 4 5 / 6
        assert_eq!((step(0, 1, 7), step(6, 1, 7), step(0, -1, 7)), (1, 6, 0));
        assert_eq!((step(1, 3, 7), step(4, -3, 7), step(1, -3, 7)), (4, 1, 1));
        assert_eq!(step(4, 3, 7), 6, "to the last one where there is none below");
        assert_eq!(step(6, 3, 7), 6);
        assert_eq!(step(0, 1, 0), 0);
        assert_eq!(step(5, 1, 3), 2, "some were closed");
    }

    #[test]
    fn a_picture_is_small_to_keep_and_has_round_corners() {
        let mut page = SharedPixelBuffer::<Rgba8Pixel>::new(640, 400);
        page.make_mut_slice().fill(Rgba8Pixel { r: 40, g: 120, b: 200, a: 255 });
        let packed = pack(&page).unwrap();
        assert!(packed.len() < 20_000);
        let back = unpack(&packed).unwrap();
        assert_eq!((back.width(), back.height()), (640, 400));
        let card = fit(&back, 0.5);
        assert_eq!((card.width(), card.height()), (640, 320), "cut off at the bottom");
        let pixel = |x: usize, y: usize| card.as_slice()[y * 640 + x];
        assert_eq!((pixel(0, 0).a, pixel(639, 319).a, pixel(320, 0).a, pixel(320, 160).a), (0, 0, 255, 255));
        assert!(pixel(320, 160).b.abs_diff(200) < 4);
        // Taller than the page was: cut off at the sides instead.
        assert_eq!(fit(&back, 0.8).width(), 500);
    }

    #[test]
    fn passwords_are_not_kept_as_a_picture() {
        assert!(!may_be_kept("caliburn://passwords/"));
        assert!(may_be_kept("https://example.org/passwords"));
    }
}
