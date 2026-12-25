//! Where things lie on the home screen. Only arithmetic: nothing here knows a window.
//!
//! The user's order is what is stored: pages, each a list. Where that puts everything follows from
//! the window: the first free place that is large enough, row by row. So the same home screen suits
//! a wide window, half of one and a small laptop.

pub type ItemId = i32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Span {
    pub columns: i32,
    pub rows: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Place {
    pub page: i32,
    pub column: i32,
    pub row: i32,
}

/// The cells of a pane, in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub cell: f32,
    pub columns: i32,
    pub rows: i32,
    /// Of the first cell, in the pane.
    pub left: f32,
    pub top: f32,
}

/// What stays free: the dots and the address bar are at the bottom.
const ABOVE: f32 = 20.0;
const BELOW: f32 = 104.0;
const BESIDE: f32 = 28.0;
/// A cell grows with the window, within these.
const SMALLEST: f32 = 92.0;
const LARGEST: f32 = 128.0;

impl Grid {
    pub fn of(width: f32, height: f32) -> Self {
        let (wide, high) = (width - 2.0 * BESIDE, height - ABOVE - BELOW);
        let cell = (wide / 12.0).min(high / 6.0).clamp(SMALLEST, LARGEST).floor();
        // An even number: widgets are two or four columns wide.
        let columns = ((wide / cell) as i32 / 2 * 2).clamp(4, 14);
        let rows = ((high / cell) as i32).clamp(2, 7);
        let left = ((width - columns as f32 * cell) / 2.0).round();
        let top = (ABOVE + ((high - rows as f32 * cell) / 2.0).clamp(0.0, 48.0)).round();
        Self { cell, columns, rows, left, top }
    }

    /// The largest size not above `span` that there is room for.
    pub fn fit(&self, span: Span) -> Span {
        if span.columns > self.columns || span.rows > self.rows { Span { columns: span.columns.min(4), rows: 2 } } else { span }
    }

    /// The middle of a place, in its page.
    fn middle(&self, place: Place, span: Span) -> (f32, f32) {
        let at = |start: f32, cell: i32, cells: i32| start + (cell as f32 + cells as f32 / 2.0) * self.cell;
        (at(self.left, place.column, span.columns), at(self.top, place.row, span.rows))
    }
}

/// One page while it is being filled.
struct Sheet {
    columns: i32,
    rows: i32,
    taken: Vec<bool>,
}

impl Sheet {
    fn new(grid: &Grid) -> Self {
        Self { columns: grid.columns, rows: grid.rows, taken: vec![false; (grid.columns * grid.rows) as usize] }
    }

    fn cells(&self, column: i32, row: i32, span: Span) -> impl Iterator<Item = usize> + use<> {
        let columns = self.columns;
        (row..row + span.rows).flat_map(move |r| (column..column + span.columns).map(move |c| (r * columns + c) as usize))
    }

    /// The first place that is free. What is wider than an icon begins at an even column, so that two
    /// widgets always fit beside each other.
    fn take(&mut self, span: Span) -> Option<(i32, i32)> {
        let step = if span.columns > 1 { 2 } else { 1 };
        let found = (0..=self.rows - span.rows)
            .flat_map(|row| (0..=self.columns - span.columns).step_by(step).map(move |column| (column, row)))
            .find(|(column, row)| self.cells(*column, *row, span).all(|cell| !self.taken[cell]))?;
        self.cells(found.0, found.1, span).for_each(|cell| self.taken[cell] = true);
        Some(found)
    }
}

pub type Pages = Vec<Vec<(ItemId, Span)>>;

/// The place of everything, and how many pages that takes. What a page has no room for begins the next
/// one; pages without anything are left out.
pub fn pack(pages: &[Vec<(ItemId, Span)>], grid: &Grid) -> (Vec<(ItemId, Place)>, i32) {
    let mut places = Vec::new();
    let mut page = 0;
    let mut left_over: Vec<(ItemId, Span)> = Vec::new();
    for items in pages {
        let mut waiting = std::mem::take(&mut left_over);
        waiting.extend(items);
        if !waiting.is_empty() {
            left_over = fill(waiting, grid, page, &mut places);
            page += 1;
        }
    }
    while !left_over.is_empty() {
        left_over = fill(left_over, grid, page, &mut places);
        page += 1;
    }
    (places, page.max(1))
}

/// Fill one page; the answer is what did not fit.
fn fill(items: Vec<(ItemId, Span)>, grid: &Grid, page: i32, places: &mut Vec<(ItemId, Place)>) -> Vec<(ItemId, Span)> {
    let mut sheet = Sheet::new(grid);
    let mut rest = Vec::new();
    for (id, span) in items {
        match sheet.take(grid.fit(span)) {
            Some((column, row)) => places.push((id, Place { page, column, row })),
            None => rest.push((id, span)),
        }
    }
    rest
}

/// `held` is being dragged and its middle is at (x, y) of the page in sight: where in the stored order
/// does it have to go, to come to lie closest to that? `pages` is without it.
pub fn target(pages: &[Vec<(ItemId, Span)>], held: (ItemId, Span), grid: &Grid, page: i32, x: f32, y: f32) -> (usize, usize) {
    let mut best: Option<(f32, usize, usize)> = None;
    let span = grid.fit(held.1);
    // One more than there are: a page of its own.
    for at_page in 0..=pages.len() {
        for at in 0..=pages.get(at_page).map_or(0, Vec::len) {
            let mut tried = pages.to_vec();
            if at_page == pages.len() {
                tried.push(Vec::new());
            }
            tried[at_page].insert(at, held);
            let Some((_, place)) = pack(&tried, grid).0.into_iter().find(|(id, _)| *id == held.0) else { continue };
            let (mx, my) = grid.middle(place, span);
            let far = (mx - x).hypot(my - y) + (place.page - page).abs() as f32 * 1e5;
            if best.is_none_or(|(least, ..)| far < least - 0.5) {
                best = Some((far, at_page, at));
            }
        }
    }
    best.map_or((0, 0), |(_, at_page, at)| (at_page, at))
}

/// The neighbour of `from` in a direction: what is closest that way, where a detour to the side counts
/// more than the way itself. On to the next page if there is nothing.
pub fn neighbour(places: &[(ItemId, Place, Span)], from: ItemId, dx: i32, dy: i32) -> Option<ItemId> {
    let middle = |place: &Place, span: &Span| (place.column as f32 + span.columns as f32 / 2.0, place.row as f32 + span.rows as f32 / 2.0);
    let (_, here, span) = places.iter().find(|(id, ..)| *id == from)?;
    let (x, y) = middle(here, span);
    let edge = (span.columns * dx.abs() + span.rows * dy.abs()) as f32 / 2.0;
    let cost = |place: &Place, span: &Span| {
        let (to_x, to_y) = middle(place, span);
        let along = (to_x - x) * dx as f32 + (to_y - y) * dy as f32;
        let aside = ((to_x - x) * dy as f32).abs() + ((to_y - y) * dx as f32).abs();
        (along >= edge).then_some(along + 2.5 * aside)
    };
    let on_page = places.iter().filter(|(id, place, _)| *id != from && place.page == here.page);
    let closest = on_page.filter_map(|(id, place, span)| Some((*id, cost(place, span)?))).min_by(|a, b| a.1.total_cmp(&b.1));
    closest.map(|(id, _)| id).or_else(|| {
        let beyond = places.iter().filter(|(_, place, _)| dx != 0 && place.page == here.page + dx);
        // The edge the way leads over, at about the same height.
        let edge = |place: &Place| if dx > 0 { place.column } else { -place.column };
        beyond.min_by_key(|(_, place, _)| (edge(place), (place.row - here.row).abs())).map(|(id, ..)| *id)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ICON: Span = Span { columns: 1, rows: 1 };
    const SMALL: Span = Span { columns: 2, rows: 2 };
    const MEDIUM: Span = Span { columns: 4, rows: 2 };
    const LARGE: Span = Span { columns: 4, rows: 4 };

    fn grid(columns: i32, rows: i32) -> Grid {
        Grid { cell: 100.0, columns, rows, left: 0.0, top: 0.0 }
    }

    fn placed(pages: &[Vec<(ItemId, Span)>], grid: &Grid) -> Vec<(ItemId, i32, i32, i32)> {
        pack(pages, grid).0.into_iter().map(|(id, p)| (id, p.page, p.column, p.row)).collect()
    }

    #[test]
    fn every_window_has_a_grid_that_fits() {
        for width in (320..4000).step_by(37) {
            for height in (380..2300).step_by(41) {
                let grid = Grid::of(width as f32, height as f32);
                assert!(grid.columns % 2 == 0 && grid.cell >= SMALLEST && grid.cell <= LARGEST, "{width}x{height}: {grid:?}");
                if width >= 440 {
                    assert!(grid.left >= 0.0 && grid.left + grid.columns as f32 * grid.cell <= width as f32, "{width}x{height}: {grid:?}");
                }
                if height >= 330 {
                    assert!(grid.top + grid.rows as f32 * grid.cell <= height as f32 - 60.0, "{width}x{height}: {grid:?}");
                }
            }
        }
        let usual = Grid::of(1280.0, 780.0);
        assert_eq!((usual.columns, usual.rows), (12, 6));
    }

    #[test]
    fn things_lie_in_reading_order_without_overlap() {
        let page = vec![(1, SMALL), (2, MEDIUM), (3, ICON), (4, ICON), (5, SMALL)];
        assert_eq!(placed(&[page], &grid(8, 6)), [(1, 0, 0, 0), (2, 0, 2, 0), (3, 0, 6, 0), (4, 0, 7, 0), (5, 0, 6, 1)]);
    }

    #[test]
    fn what_does_not_fit_begins_the_next_page() {
        let pages = [vec![(1, LARGE), (2, LARGE), (3, ICON)], vec![(4, ICON)]];
        assert_eq!(placed(&pages, &grid(4, 5)), [(1, 0, 0, 0), (3, 0, 0, 4), (2, 1, 0, 0), (4, 1, 0, 4)]);
        assert_eq!(pack(&pages, &grid(4, 5)).1, 2);
        // Without room for a large one it becomes a medium one instead of getting lost.
        assert_eq!(placed(&[vec![(1, LARGE), (2, ICON)]], &grid(4, 3)), [(1, 0, 0, 0), (2, 0, 0, 2)]);
    }

    #[test]
    fn nothing_is_ever_lost() {
        let page: Vec<_> = (0..90).map(|n| (n, [ICON, SMALL, MEDIUM, LARGE][n as usize * 7 % 4])).collect();
        for (columns, rows) in [(4, 2), (4, 3), (6, 4), (12, 6), (14, 7)] {
            let grid = grid(columns, rows);
            let (places, pages) = pack(&[page.clone(), Vec::new(), page.iter().map(|(n, s)| (n + 100, *s)).collect()], &grid);
            assert_eq!(places.len(), 180);
            let mut seen = std::collections::HashSet::new();
            for (id, place) in &places {
                let span = grid.fit(page[*id as usize % 100].1);
                assert!(place.page < pages && place.column + span.columns <= columns && place.row + span.rows <= rows);
                for c in 0..span.columns {
                    for r in 0..span.rows {
                        assert!(seen.insert((place.page, place.column + c, place.row + r)), "two things in one cell");
                    }
                }
            }
        }
    }

    #[test]
    fn a_dragged_thing_goes_where_the_pointer_is() {
        let grid = grid(6, 4);
        let pages = vec![vec![(1, ICON), (2, ICON), (3, ICON)]];
        let held = (9, ICON);
        assert_eq!(target(&pages, held, &grid, 0, 50.0, 50.0), (0, 0));
        assert_eq!(target(&pages, held, &grid, 0, 160.0, 40.0), (0, 1));
        assert_eq!(target(&pages, held, &grid, 0, 500.0, 300.0), (0, 3), "the end is closest");
        assert_eq!(target(&pages, held, &grid, 1, 50.0, 50.0), (1, 0), "a new page");
    }

    #[test]
    fn the_arrow_keys_go_to_what_is_there() {
        let grid = grid(6, 4);
        let items = [(1, SMALL), (2, ICON), (3, ICON), (4, SMALL)];
        let spans: std::collections::HashMap<_, _> = items.into_iter().collect();
        let (places, _) = pack(&[items.to_vec(), vec![(5, ICON)]], &grid);
        let places: Vec<_> = places.into_iter().map(|(id, place)| (id, place, *spans.get(&id).unwrap_or(&ICON))).collect();
        assert_eq!(neighbour(&places, 1, 1, 0), Some(2));
        assert_eq!(neighbour(&places, 2, 1, 0), Some(3));
        assert_eq!(neighbour(&places, 2, -1, 0), Some(1));
        assert_eq!(neighbour(&places, 4, 1, 0), Some(5), "the next page");
        assert_eq!(neighbour(&places, 5, -1, 0), Some(4), "and back");
        assert_eq!(neighbour(&places, 1, 0, -1), None);
    }
}
