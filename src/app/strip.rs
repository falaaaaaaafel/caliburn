//! The tab strip as data: order, pins, groups, split view and the session.
//!
//! Invariants kept by [`Strip::tidy`]: pinned tabs come first and are never
//! grouped; the tabs of a group are neighbours; a group without tabs is gone.
//!
//! `tabs`, `groups`, `active` and `split` are those of the space in front, so what is
//! listed is never of another one. The other spaces' tabs are set aside. They are found by
//! their number or their page, because their pages may go on: play music, use the camera.

use std::collections::HashSet;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::cef_engine::view::{Geometry, Start, ViewKind};
use crate::cef_engine::{View, ViewId};
use crate::spaces::SpaceId;

pub const GROUP_COLORS: [(u8, u8, u8); 8] = [
    (0x1a, 0x73, 0xe8),
    (0xd9, 0x30, 0x25),
    (0xb0, 0x6f, 0x00),
    (0x18, 0x80, 0x38),
    (0xd0, 0x18, 0x84),
    (0x93, 0x34, 0xe6),
    (0x00, 0x7b, 0x83),
    (0x5f, 0x63, 0x68),
];

pub type TabId = i32;
pub type GroupId = i32;

pub struct Tab {
    pub id: TabId,
    /// It began at the home screen, so that is where Back ends.
    pub from_home: bool,
    /// What is seen in place of the page until it has drawn something.
    pub cover: Cover,
    /// When the covered page began to replace the one before it.
    pub committed: Option<Instant>,
    /// None while the tab sleeps or was not opened since the session was restored.
    pub view: Option<View>,
    pub url: String,
    /// The user asked for this address now, and it has not been opened yet.
    pub asked: bool,
    /// It comes from a page of another space.
    pub outside: bool,
    /// What it leads to in another space, for the user to decide on.
    pub offer: Option<super::assigned::Offer>,
    /// The sites that were offered already.
    pub offered: HashSet<String>,
    pub title: String,
    pub icon: Option<slint::Image>,
    /// An icon is being looked for: the tab shows a globe, not a letter.
    pub icon_pending: bool,
    /// The icon URL being fetched, or already shown, for this page.
    pub icon_url: Option<String>,
    pub pinned: bool,
    pub muted: bool,
    pub group: Option<GroupId>,
    pub opener: Option<TabId>,
    pub loading: bool,
    pub progress: f32,
    pub back: bool,
    pub forward: bool,
    pub crashed: bool,
    pub cursor: crate::cef_engine::client::Cursor,
    pub last_used: Instant,
    /// Scroll position to return to after waking up.
    pub scroll: Option<(f64, f64)>,
    pub fullscreen: bool,
    /// The page ends above the address bar, see `bar.rs`.
    pub docked: bool,
    pub blocked_popup: Option<String>,
    pub readable: bool,
    /// The page links a Web App Manifest.
    pub manifest: bool,
    pub certificate: Option<Certificate>,
    pub status: String,
    /// A user name typed on the first page of a two-page sign-in.
    pub login_user: String,
    /// Asked to close; waiting for the page's answer.
    pub closing: bool,
    /// The host of the page, if it resembles the known site beside it and the user has not said that
    /// it is right.
    pub imitates: Option<(String, String)>,
    /// What the page looked like when it was last in front.
    pub picture: Option<super::cards::Picture>,
}

/// What a pane shows for a page that was opened from the home screen and is not there yet.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Cover {
    #[default]
    None,
    /// Still the home screen.
    Home,
    /// The icon that was clicked, grown to the size of the page.
    Icon,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Certificate {
    /// Chromium trusts it.
    pub valid: bool,
    /// Why it was refused, when it was.
    pub problem: String,
    pub details: crate::cef_engine::certs::Details,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub id: GroupId,
    pub title: String,
    pub color: usize,
    pub collapsed: bool,
}

impl Tab {
    pub fn new(url: &str) -> Self {
        Self {
            id: 0,
            view: None,
            url: url.to_string(),
            asked: false,
            outside: false,
            offer: None,
            offered: HashSet::new(),
            title: String::new(),
            icon: None,
            icon_pending: false,
            icon_url: None,
            pinned: false,
            muted: false,
            group: None,
            opener: None,
            from_home: false,
            cover: Cover::None,
            committed: None,
            loading: false,
            progress: 0.0,
            back: false,
            forward: false,
            crashed: false,
            cursor: Default::default(),
            last_used: Instant::now(),
            scroll: None,
            fullscreen: false,
            docked: false,
            blocked_popup: None,
            readable: false,
            manifest: false,
            certificate: None,
            status: String::new(),
            login_user: String::new(),
            closing: false,
            imitates: None,
            picture: None,
        }
    }

    /// The tab is at the home screen, which is no page.
    pub fn is_home(&self) -> bool {
        self.cover == Cover::None && self.url.starts_with("caliburn://newtab")
    }

    /// What is needed to open it again.
    pub fn saved(&self) -> SavedTab {
        SavedTab {
            url: self.url.clone(),
            title: self.title.clone(),
            pinned: self.pinned,
            muted: self.muted,
            group: self.group,
            outside: self.outside,
        }
    }

    /// Open its page.
    pub fn open(&mut self, space: SpaceId, geometry: Geometry, window: u32) -> View {
        let start = Start {
            url: &self.url,
            from_home: self.from_home,
            asked: std::mem::take(&mut self.asked),
            outside: std::mem::take(&mut self.outside),
        };
        let view = View::open(ViewKind::Tab, space, start, geometry, window);
        self.view = Some(view.clone());
        (self.loading, self.crashed) = (true, false);
        view
    }

    /// The home screen is what is seen of it.
    pub fn shows_home(&self) -> bool {
        self.is_home() || self.cover == Cover::Home
    }

    /// Its first page was asked for, and nothing of that has arrived.
    pub fn is_opening(&self) -> bool {
        self.cover != Cover::None && self.committed.is_none()
    }

    /// Back to the home screen. What was found out about the last page is forgotten.
    pub fn go_home(&mut self) {
        let old = std::mem::replace(self, Self::new(super::NEW_TAB));
        (self.id, self.view, self.from_home) = (old.id, old.view, old.from_home);
        (self.pinned, self.muted, self.group, self.opener) = (old.pinned, old.muted, old.group, old.opener);
        (self.back, self.forward, self.closing) = (old.back, old.forward, old.closing);
    }

    pub fn label(&self) -> String {
        // Every page is about:blank for a moment before it begins to load.
        if !self.title.is_empty() && self.title != self.url && self.title != "about:blank" {
            return self.title.clone();
        }
        match self.url.as_str() {
            "" | "about:blank" => "New Tab".into(),
            url if url.starts_with("caliburn://newtab") => "New Tab".into(),
            url => Some(crate::services::host_of(url)).filter(|h| !h.is_empty()).unwrap_or_else(|| url.to_string()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    Group(GroupId),
    Tab(TabId),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedTab {
    pub url: String,
    pub title: String,
    pub pinned: bool,
    pub muted: bool,
    pub group: Option<GroupId>,
    /// See [`Tab::outside`]: it has not been opened yet.
    pub outside: bool,
}

/// What is stored in the database to reopen the window as it was.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub tabs: Vec<SavedTab>,
    pub groups: Vec<Group>,
    pub active: usize,
    /// Indices of the two tabs of the split view.
    pub split: Option<(usize, usize)>,
}

impl Session {
    /// What of the saved session a new window starts with: all of it, or
    /// only the pinned tabs, which are there either way.
    pub fn at_startup(self, restore: bool) -> Self {
        if restore {
            return self;
        }
        Self { tabs: self.tabs.into_iter().filter(|t| t.pinned).collect(), ..Self::default() }
    }
}

/// Whether closing a window's last tab closes the window. An app window has no
/// use for a home screen, so it always does.
pub fn last_tab_closes_window(app_window: bool, close_window_with_last_tab: bool) -> bool {
    app_window || close_window_with_last_tab
}

#[derive(Default)]
pub struct Strip {
    pub tabs: Vec<Tab>,
    pub groups: Vec<Group>,
    pub active: TabId,
    pub split: Option<(TabId, TabId)>,
    space: SpaceId,
    aside: Vec<Side>,
    last_id: i32,
}

/// The tabs of a space that is not in front.
#[derive(Default)]
struct Side {
    space: SpaceId,
    tabs: Vec<Tab>,
    groups: Vec<Group>,
    active: TabId,
    split: Option<(TabId, TabId)>,
}

impl Strip {
    pub fn new(space: SpaceId) -> Self {
        Self { space, ..Self::default() }
    }

    fn next_id(&mut self) -> i32 {
        self.last_id += 1;
        self.last_id
    }

    /// The space in front.
    pub fn space(&self) -> SpaceId {
        self.space
    }

    /// Bring a space to the front. The one that was there takes its place aside.
    pub fn enter(&mut self, space: SpaceId) {
        if space == self.space {
            return;
        }
        let at = self.aside.iter().position(|side| side.space == space).unwrap_or_else(|| {
            self.aside.push(Side { space, ..Side::default() });
            self.aside.len() - 1
        });
        let side = &mut self.aside[at];
        std::mem::swap(&mut self.space, &mut side.space);
        std::mem::swap(&mut self.tabs, &mut side.tabs);
        std::mem::swap(&mut self.groups, &mut side.groups);
        std::mem::swap(&mut self.active, &mut side.active);
        std::mem::swap(&mut self.split, &mut side.split);
    }

    /// Do something in a space as if it were in front.
    pub fn within<T>(&mut self, space: SpaceId, f: impl FnOnce(&mut Self) -> T) -> T {
        let front = self.space;
        self.enter(space);
        let result = f(self);
        self.enter(front);
        result
    }

    /// Forget a space that is not in front. Its tabs are given back.
    pub fn forget(&mut self, space: SpaceId) -> Vec<Tab> {
        let at = self.aside.iter().position(|side| side.space == space);
        at.map(|at| self.aside.remove(at).tabs).unwrap_or_default()
    }

    /// The tabs of all spaces.
    pub fn all(&self) -> impl Iterator<Item = &Tab> {
        self.tabs.iter().chain(self.aside.iter().flat_map(|side| &side.tabs))
    }

    pub fn all_mut(&mut self) -> impl Iterator<Item = &mut Tab> {
        self.tabs.iter_mut().chain(self.aside.iter_mut().flat_map(|side| &mut side.tabs))
    }

    /// Each space that has or had tabs, with them and the one that is in front there.
    pub fn sides(&self) -> impl Iterator<Item = (SpaceId, &[Tab], TabId)> {
        let front = std::iter::once((self.space, self.tabs.as_slice(), self.active));
        front.chain(self.aside.iter().map(|side| (side.space, side.tabs.as_slice(), side.active)))
    }

    pub fn space_of(&self, id: TabId) -> Option<SpaceId> {
        self.sides().find(|(_, tabs, _)| tabs.iter().any(|t| t.id == id)).map(|(space, ..)| space)
    }

    /// Its place among the tabs of the space in front.
    pub fn index(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    /// A tab of any space.
    pub fn get(&self, id: TabId) -> Option<&Tab> {
        self.all().find(|t| t.id == id)
    }

    pub fn get_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        self.all_mut().find(|t| t.id == id)
    }

    /// The tab with this page, in any space.
    pub fn by_view(&mut self, view: ViewId) -> Option<&mut Tab> {
        self.all_mut().find(|t| t.view.as_ref().is_some_and(|v| v.id == view))
    }

    pub fn active_tab(&self) -> Option<&Tab> {
        self.get(self.active)
    }

    pub fn group(&self, id: GroupId) -> Option<&Group> {
        self.groups.iter().find(|g| g.id == id)
    }

    pub fn group_mut(&mut self, id: GroupId) -> Option<&mut Group> {
        self.groups.iter_mut().find(|g| g.id == id)
    }

    /// Add `tab`: next to its opener (after the opener's other children), or at the end. A page and
    /// what it opens stay in their space; anything else goes to the one in front.
    pub fn insert(&mut self, tab: Tab) -> TabId {
        let own = tab.view.as_ref().map(|v| v.space).or_else(|| tab.opener.and_then(|o| self.space_of(o)));
        self.insert_in(own.unwrap_or(self.space), tab)
    }

    pub fn insert_in(&mut self, space: SpaceId, tab: Tab) -> TabId {
        self.within(space, |strip| strip.insert_here(tab))
    }

    fn insert_here(&mut self, mut tab: Tab) -> TabId {
        let id = self.next_id();
        tab.id = id;
        let at = match tab.opener.and_then(|o| self.index(o)) {
            Some(opener) => {
                if tab.group.is_none() && !tab.pinned {
                    tab.group = self.tabs[opener].group;
                }
                let children = self.tabs[opener + 1..].iter().take_while(|t| t.opener == tab.opener).count();
                opener + 1 + children
            }
            None => self.tabs.len(),
        };
        self.tabs.insert(at, tab);
        self.tidy();
        id
    }

    /// Put the tab `id` at position `at`, as far as pins and groups allow.
    pub fn move_to(&mut self, id: TabId, at: usize) {
        if let Some(from) = self.index(id) {
            let tab = self.tabs.remove(from);
            self.tabs.insert(at.min(self.tabs.len()), tab);
            self.tidy();
        }
    }

    /// Take a tab out; the last value is the tab that should be shown instead. In a space that is not in
    /// front that has already happened.
    pub fn remove(&mut self, id: TabId) -> Option<(usize, Tab, Option<TabId>)> {
        let (front, space) = (self.space, self.space_of(id)?);
        self.within(space, |strip| {
            let removed = strip.remove_here(id);
            if let Some((.., next)) = &removed
                && front != space
                && strip.active == id
            {
                strip.active = next.unwrap_or_default();
            }
            removed
        })
    }

    fn remove_here(&mut self, id: TabId) -> Option<(usize, Tab, Option<TabId>)> {
        let index = self.index(id)?;
        let partner = self.split.and_then(|(a, b)| if a == id { Some(b) } else if b == id { Some(a) } else { None });
        if partner.is_some() {
            self.split = None;
        }
        let tab = self.tabs.remove(index);
        let next = partner
            .or_else(|| tab.opener.filter(|o| self.index(*o).is_some() && self.tabs.get(index).is_none_or(|t| t.opener != tab.opener)))
            .or_else(|| self.tabs.get(index).or_else(|| self.tabs.last()).map(|t| t.id));
        self.tidy();
        Some((index, tab, next))
    }

    pub fn tidy(&mut self) {
        for tab in &mut self.tabs {
            if tab.pinned {
                tab.group = None;
            }
        }
        self.groups.retain(|g| self.tabs.iter().any(|t| t.group == Some(g.id)));
        for tab in &mut self.tabs {
            if tab.group.is_some_and(|id| !self.groups.iter().any(|g| g.id == id)) {
                tab.group = None;
            }
        }
        let mut rest = std::mem::take(&mut self.tabs);
        let mut out: Vec<Tab> = Vec::with_capacity(rest.len());
        out.extend(rest.extract_if(.., |t| t.pinned));
        while !rest.is_empty() {
            let first = rest.remove(0);
            let group = first.group;
            out.push(first);
            if group.is_some() {
                out.extend(rest.extract_if(.., |t| t.group == group));
            }
        }
        self.tabs = out;
        if let Some((a, b)) = self.split
            && (a == b || self.index(a).is_none() || self.index(b).is_none())
        {
            self.split = None;
        }
    }

    /// What the strip shows. Collapsed groups show the active tab only.
    pub fn rows(&self, filter: &str) -> Vec<Row> {
        let filter = filter.trim().to_lowercase();
        let mut rows = Vec::new();
        let mut current = None;
        for tab in &self.tabs {
            if !filter.is_empty() {
                if tab.title.to_lowercase().contains(&filter) || tab.url.to_lowercase().contains(&filter) {
                    rows.push(Row::Tab(tab.id));
                }
                continue;
            }
            if tab.group != current {
                current = tab.group;
                rows.extend(current.map(Row::Group));
            }
            let collapsed = current.and_then(|g| self.group(g)).is_some_and(|g| g.collapsed);
            if !collapsed || tab.id == self.active {
                rows.push(Row::Tab(tab.id));
            }
        }
        rows
    }

    /// Drop a tab `delta` rows away from where it is. Between two tabs of a
    /// group (or right after the group's label) it joins the group.
    pub fn move_row(&mut self, id: TabId, delta: i32) {
        let mut rows = self.rows("");
        let Some(from) = rows.iter().position(|r| *r == Row::Tab(id)) else { return };
        rows.remove(from);
        let to = (from as i32 + delta).clamp(0, rows.len() as i32) as usize;
        let Some(pinned) = self.get(id).map(|t| t.pinned) else { return };
        let group_of = |row: Option<&Row>| match row {
            Some(Row::Group(g)) => Some(*g),
            Some(Row::Tab(t)) => self.get(*t).and_then(|t| t.group),
            None => None,
        };
        let before = to.checked_sub(1).and_then(|i| rows.get(i));
        let after = rows.get(to);
        let own = self.get(id).and_then(|t| t.group);
        let left = group_of(before);
        let right = match after {
            Some(Row::Tab(_)) => group_of(after),
            _ => None,
        };
        let open = |g: GroupId| self.group(g).is_some_and(|g| !g.collapsed);
        let group = match (before, left, right) {
            _ if pinned => None,
            (Some(Row::Group(g)), ..) if open(*g) => Some(*g),
            (_, Some(l), Some(r)) if l == r => Some(l),
            // At the edge of its own group a tab stays in it.
            (_, Some(l), _) if own == Some(l) => own,
            _ => None,
        };
        // The neighbour to stand behind: hidden tabs of a collapsed group count as its label.
        let anchor = match before {
            Some(Row::Tab(t)) => Some(*t),
            Some(Row::Group(g)) if group != Some(*g) => self.tabs.iter().rfind(|t| t.group == Some(*g)).map(|t| t.id),
            Some(Row::Group(_)) | None => None,
        };
        let start = match before {
            Some(Row::Group(g)) => self.tabs.iter().position(|t| t.group == Some(*g) && t.id != id),
            _ => Some(0),
        };
        let Some(index) = self.index(id) else { return };
        let mut tab = self.tabs.remove(index);
        tab.group = group;
        let at = match anchor {
            Some(anchor) => self.index(anchor).map_or(self.tabs.len(), |i| i + 1),
            None => start.map_or(index, |s| if s > index { s - 1 } else { s }),
        };
        self.tabs.insert(at.min(self.tabs.len()), tab);
        self.tidy();
    }

    pub fn new_group(&mut self, tabs: &[TabId]) -> GroupId {
        let id = self.next_id();
        let color = (0..GROUP_COLORS.len()).find(|c| !self.groups.iter().any(|g| g.color == *c)).unwrap_or(0);
        self.groups.push(Group { id, title: String::new(), color, collapsed: false });
        for tab in tabs {
            if let Some(tab) = self.get_mut(*tab) {
                tab.group = Some(id);
                tab.pinned = false;
            }
        }
        self.tidy();
        id
    }

    /// The tabs on screen, left to right.
    pub fn panes(&self) -> Vec<TabId> {
        match self.split {
            Some((a, b)) if a == self.active || b == self.active => vec![a, b],
            _ => self.index(self.active).map(|_| self.active).into_iter().collect(),
        }
    }

    /// The tab `step` places from the active one, going round; hidden tabs are skipped.
    pub fn neighbour(&self, step: i32) -> Option<TabId> {
        let visible: Vec<TabId> = self.rows("").into_iter().filter_map(|r| if let Row::Tab(t) = r { Some(t) } else { None }).collect();
        let at = visible.iter().position(|t| *t == self.active)? as i32;
        visible.get((at + step).rem_euclid(visible.len() as i32) as usize).copied()
    }

    /// The tabs the island shows at rest: the one in front, then its nearest neighbours in their order.
    pub fn seats(&self, neighbours: usize) -> Vec<TabId> {
        let visible: Vec<TabId> = self.rows("").into_iter().filter_map(|r| if let Row::Tab(t) = r { Some(t) } else { None }).collect();
        let Some(at) = visible.iter().position(|t| *t == self.active) else { return Vec::new() };
        let count = (neighbours + 1).min(visible.len());
        let from = at.saturating_sub(count / 2).min(visible.len() - count);
        let others = visible[from..from + count].iter().copied().filter(|t| *t != self.active);
        std::iter::once(self.active).chain(others).collect()
    }

    pub fn save(&self) -> Session {
        let index = |id| self.index(id);
        Session {
            tabs: self.tabs.iter().map(Tab::saved).collect(),
            groups: self.groups.clone(),
            active: index(self.active).unwrap_or(0),
            split: self.split.and_then(|(a, b)| Some((index(a)?, index(b)?))),
        }
    }

    /// Add the tabs of a saved session, asleep. Returns the tab that was active.
    pub fn restore(&mut self, session: Session) -> Option<TabId> {
        let groups: Vec<(GroupId, GroupId)> = session
            .groups
            .into_iter()
            .map(|g| {
                let id = self.next_id();
                self.groups.push(Group { id, color: g.color % GROUP_COLORS.len(), ..g.clone() });
                (g.id, id)
            })
            .collect();
        let ids: Vec<TabId> = session
            .tabs
            .into_iter()
            .map(|saved| {
                let id = self.next_id();
                let group = saved.group.and_then(|g| groups.iter().find(|(old, _)| *old == g)).map(|(_, new)| *new);
                let url = if saved.url.is_empty() { super::NEW_TAB.to_string() } else { saved.url };
                self.tabs.push(Tab { id, title: saved.title, pinned: saved.pinned, muted: saved.muted, group, outside: saved.outside, ..Tab::new(&url) });
                id
            })
            .collect();
        if let Some((a, b)) = session.split
            && let (Some(a), Some(b)) = (ids.get(a), ids.get(b))
        {
            self.split = Some((*a, *b));
        }
        self.tidy();
        ids.get(session.active).or(ids.first()).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strip(n: i32) -> Strip {
        let mut s = Strip::default();
        for i in 1..=n {
            s.insert(Tab { title: format!("t{i}"), ..Tab::new(&format!("https://{i}.test/")) });
        }
        s.active = 1;
        s
    }
    fn ids(s: &Strip) -> Vec<TabId> {
        s.tabs.iter().map(|t| t.id).collect()
    }

    #[test]
    fn pins_lead_and_groups_stay_together() {
        let mut s = strip(5);
        let g = s.new_group(&[2, 4]);
        assert_eq!(ids(&s), [1, 2, 4, 3, 5]);
        s.get_mut(5).unwrap().pinned = true;
        s.get_mut(4).unwrap().pinned = true;
        s.tidy();
        assert_eq!(ids(&s), [4, 5, 1, 2, 3]);
        assert_eq!(s.get(4).unwrap().group, None);
        assert!(s.group(g).is_some());
        s.remove(2);
        assert!(s.groups.is_empty(), "an empty group disappears");
    }

    #[test]
    fn rows_hide_collapsed_groups_but_never_the_active_tab() {
        let mut s = strip(4);
        let g = s.new_group(&[2, 3]);
        assert_eq!(s.rows(""), [Row::Tab(1), Row::Group(g), Row::Tab(2), Row::Tab(3), Row::Tab(4)]);
        s.group_mut(g).unwrap().collapsed = true;
        assert_eq!(s.rows(""), [Row::Tab(1), Row::Group(g), Row::Tab(4)]);
        assert_eq!(s.neighbour(1), Some(4));
        s.active = 3;
        assert_eq!(s.rows(""), [Row::Tab(1), Row::Group(g), Row::Tab(3), Row::Tab(4)]);
        assert_eq!(s.rows("T2"), [Row::Tab(2)]);
    }

    #[test]
    fn the_island_shows_the_nearest_neighbours() {
        let mut s = strip(9);
        s.active = 5;
        assert_eq!(s.seats(4), [5, 3, 4, 6, 7]);
        s.active = 1;
        assert_eq!(s.seats(4), [1, 2, 3, 4, 5]);
        s.active = 9;
        assert_eq!(s.seats(4), [9, 5, 6, 7, 8]);
        assert_eq!(s.seats(0), [9]);
        let mut s = strip(2);
        s.active = 2;
        assert_eq!(s.seats(4), [2, 1]);
        s.active = 77;
        assert!(s.seats(4).is_empty());
    }

    #[test]
    fn dragging_moves_joins_and_leaves_groups() {
        let mut s = strip(4);
        s.move_row(1, 2);
        assert_eq!(ids(&s), [2, 3, 1, 4]);
        s.move_row(1, -2);
        assert_eq!(ids(&s), [1, 2, 3, 4]);
        let g = s.new_group(&[2, 3]);
        // Rows: 1 G 2 3 4. Past the label: into the group, first.
        s.move_row(1, 1);
        assert_eq!((ids(&s), s.get(1).unwrap().group), (vec![1, 2, 3, 4], Some(g)));
        // Rows: G 1 2 3 4. To the very end: out of it.
        s.move_row(1, 4);
        assert_eq!((ids(&s), s.get(1).unwrap().group), (vec![2, 3, 4, 1], None));
        // Rows: G 2 3 4 1. Before the label: out and in front.
        s.move_row(3, -2);
        assert_eq!((ids(&s), s.get(3).unwrap().group), (vec![3, 2, 4, 1], None));
        s.group_mut(g).unwrap().collapsed = true;
        s.active = 1;
        // Rows: 3 G(2) 4 1. Past a collapsed group: behind its hidden tabs.
        s.move_row(3, 1);
        assert_eq!((ids(&s), s.get(3).unwrap().group), (vec![2, 3, 4, 1], None));
    }

    #[test]
    fn closing_returns_to_a_sensible_tab() {
        let mut s = strip(3);
        let child = s.insert(Tab { opener: Some(1), ..Tab::new("x") });
        let second = s.insert(Tab { opener: Some(1), ..Tab::new("y") });
        assert_eq!(ids(&s), [1, child, second, 2, 3], "children follow their opener in order");
        assert_eq!(s.remove(child).unwrap().2, Some(second));
        assert_eq!(s.remove(second).unwrap().2, Some(1), "back to the opener");
        assert_eq!(s.remove(3).unwrap().2, Some(2));
        s.split = Some((1, 2));
        assert_eq!(s.remove(1).unwrap().2, Some(2));
        assert_eq!(s.split, None);
        assert_eq!(s.remove(2).unwrap().2, None);
    }

    #[test]
    fn a_space_shows_only_its_own_tabs_and_keeps_them() {
        let mut s = Strip { space: 1, ..strip(3) };
        let g = s.new_group(&[2, 3]);
        (s.active, s.split) = (2, Some((2, 3)));
        s.enter(5);
        assert_eq!((s.space(), s.tabs.len(), s.active, s.split, s.groups.len()), (5, 0, 0, None, 0));
        let new = s.insert(Tab::new("https://work.test/"));
        s.active = new;
        assert_eq!((s.rows("").len(), s.rows("t2").len(), s.neighbour(1), s.seats(4)), (1, 0, Some(new), vec![new]));
        assert!(new > g, "numbers are never used twice, whichever the space");
        // Its page may still be of interest: it plays, it records.
        assert_eq!((s.space_of(2), s.space_of(new), s.space_of(99)), (Some(1), Some(5), None));
        assert!(s.get(2).is_some() && s.index(2).is_none());
        assert_eq!(s.all().count(), 4);
        s.enter(1);
        assert_eq!((ids(&s), s.active, s.split, s.group(g).is_some()), (vec![1, 2, 3], 2, Some((2, 3)), true));
    }

    #[test]
    fn what_a_page_opens_stays_in_its_space() {
        let mut s = Strip { space: 1, ..strip(2) };
        s.enter(5);
        let child = s.insert(Tab { opener: Some(1), ..Tab::new("https://child.test/") });
        assert_eq!((s.space_of(child), s.tabs.len(), s.space()), (Some(1), 0, 5));
        // Closed while its space is not in front: the space already knows what comes next.
        assert_eq!(s.remove(1).unwrap().2, Some(child));
        assert_eq!(s.within(1, |s| (s.active, ids(s))), (child, vec![child, 2]));
        assert_eq!(s.remove(child).unwrap().2, Some(2));
        assert_eq!(s.remove(2).unwrap().2, None);
        assert_eq!(s.within(1, |s| (s.active, s.tabs.len())), (0, 0));
        assert!(s.remove(2).is_none());
    }

    #[test]
    fn a_forgotten_space_gives_its_tabs_back() {
        let mut s = Strip { space: 1, ..strip(2) };
        s.enter(5);
        assert_eq!(s.forget(1).len(), 2);
        assert!(s.forget(1).is_empty() && s.forget(5).is_empty() && s.space_of(1).is_none());
    }

    #[test]
    fn closing_the_last_tab_follows_the_setting() {
        assert!(last_tab_closes_window(false, true));
        assert!(!last_tab_closes_window(false, false));
        assert!(last_tab_closes_window(true, true) && last_tab_closes_window(true, false));
    }

    #[test]
    fn startup_restores_the_session_or_only_pinned_tabs() {
        let tab = |url: &str, pinned| SavedTab { url: url.into(), pinned, ..Default::default() };
        let saved = Session { tabs: vec![tab("https://pin.test/", true), tab("https://a.test/", false)], active: 1, split: Some((0, 1)), ..Default::default() };
        let all = saved.clone().at_startup(true);
        assert_eq!((all.tabs.len(), all.active, all.split), (2, 1, Some((0, 1))));
        let fresh = saved.at_startup(false);
        assert_eq!(fresh.tabs.iter().map(|t| t.url.as_str()).collect::<Vec<_>>(), ["https://pin.test/"]);
        assert_eq!((fresh.active, fresh.split), (0, None));
        assert!(Strip::default().restore(Session::default().at_startup(false)).is_none());
    }

    #[test]
    fn a_session_survives_saving() {
        let mut s = strip(4);
        let g = s.new_group(&[2, 3]);
        s.group_mut(g).unwrap().title = "Work".into();
        s.get_mut(4).unwrap().pinned = true;
        s.tidy();
        s.active = 3;
        s.split = Some((3, 1));
        let json = serde_json::to_string(&s.save()).unwrap();
        let mut back = strip(0);
        let active = back.restore(serde_json::from_str(&json).unwrap()).unwrap();
        back.active = active;
        let titles = |s: &Strip| s.tabs.iter().map(|t| (t.title.clone(), t.pinned, t.group.is_some())).collect::<Vec<_>>();
        assert_eq!(titles(&back), titles(&s));
        assert_eq!(back.active_tab().unwrap().title, "t3");
        assert_eq!(back.groups[0].title, "Work");
        assert_eq!(back.panes().len(), 2);
        assert!(Strip::default().restore(Session::default()).is_none());
    }
}
