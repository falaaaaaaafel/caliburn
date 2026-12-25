//! What the user put on the home screen, as it is stored with the profile.

use serde::{Deserialize, Deserializer, Serialize};

use super::grid::{ItemId, Pages, Span};
use crate::config::{Appearance, NEWTAB_DIM_DEFAULT, NewTabTheme, clamp_dim};
use crate::spaces::{FIRST, SpaceId, own_key};
use crate::storage::db::Database;
use crate::storage::topsites_db::site_host;

const KEY: &str = "home";
/// What could not be read, or not all of it, stays here as it was.
const KEPT: &str = "home-unread";
/// Enough for anybody, and it keeps a broken file from filling the memory.
const MOST_ITEMS: usize = 240;
const MOST_TASKS: usize = 200;
pub const MOST_TEXT: usize = 20_000;
const MOST_WORDS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Site,
    Clock,
    Weather,
    Calendar,
    Notes,
    Tasks,
    Focus,
    Music,
    Downloads,
    Statistics,
    Recent,
    Suggested,
    /// Of a newer Caliburn.
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Size {
    #[default]
    Icon,
    Small,
    Medium,
    Large,
}

impl Size {
    pub const WIDGETS: [Size; 3] = [Size::Small, Size::Medium, Size::Large];

    pub fn span(self) -> Span {
        let (columns, rows) = match self {
            Size::Icon => (1, 1),
            Size::Small => (2, 2),
            Size::Medium => (4, 2),
            Size::Large => (4, 4),
        };
        Span { columns, rows }
    }

    pub fn name(self) -> &'static str {
        match self {
            Size::Icon => "Icon",
            Size::Small => "Small",
            Size::Medium => "Medium",
            Size::Large => "Large",
        }
    }
}

impl Kind {
    /// In the order of the gallery.
    pub const WIDGETS: [Kind; 11] = [
        Kind::Clock,
        Kind::Calendar,
        Kind::Weather,
        Kind::Notes,
        Kind::Tasks,
        Kind::Focus,
        Kind::Music,
        Kind::Downloads,
        Kind::Statistics,
        Kind::Suggested,
        Kind::Recent,
    ];

    pub fn sizes(self) -> &'static [Size] {
        use Size::*;
        match self {
            Kind::Site => &[Icon],
            Kind::Unknown => &[],
            Kind::Weather | Kind::Notes | Kind::Tasks => &[Small, Medium, Large],
            Kind::Clock | Kind::Calendar | Kind::Focus | Kind::Music | Kind::Statistics => &[Small, Medium],
            Kind::Downloads | Kind::Recent | Kind::Suggested => &[Medium, Large],
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::Site => "Site",
            Kind::Clock => "Clock",
            Kind::Weather => "Weather",
            Kind::Calendar => "Calendar",
            Kind::Notes => "Notes",
            Kind::Tasks => "Tasks",
            Kind::Focus => "Focus timer",
            Kind::Music => "Music",
            Kind::Downloads => "Downloads",
            Kind::Statistics => "Caliburn",
            Kind::Recent => "Recently closed",
            Kind::Suggested => "Suggestions",
            Kind::Unknown => "",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Kind::Site | Kind::Unknown => "",
            Kind::Clock => "The time here, or in four cities.",
            Kind::Weather => "Now, the next hours and the next days. Open-Meteo learns the city and your IP address.",
            Kind::Calendar => "This month at a glance.",
            Kind::Notes => "Write something down. It stays on this computer.",
            Kind::Tasks => "A list to tick off. It stays on this computer.",
            Kind::Focus => "25 minutes of work, 5 minutes of rest.",
            Kind::Music => "What plays in any tab, and the buttons for it.",
            Kind::Downloads => "How far your downloads are.",
            Kind::Statistics => "Memory, sleeping tabs and blocked trackers.",
            Kind::Recent => "Tabs you closed a moment ago.",
            Kind::Suggested => "Sites you often visit.",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Item {
    #[serde(skip)]
    pub id: ItemId,
    pub kind: Kind,
    #[serde(deserialize_with = "known_size")]
    pub size: Size,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// What is written on a note.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
}

/// A size that is unknown here costs nobody his notes.
fn known_size<'de, D: Deserializer<'de>>(from: D) -> Result<Size, D::Error> {
    Ok(serde_json::from_value(serde_json::Value::deserialize(from)?).unwrap_or_default())
}

/// What was taken away, with all that is needed to put it back.
pub struct Removed {
    pub item: Item,
    page: usize,
    at: usize,
    /// Its page went with it.
    alone: bool,
}

impl Item {
    pub fn site(url: &str, title: &str) -> Self {
        Self { kind: Kind::Site, url: url.into(), title: title.into(), ..Self::default() }
    }

    pub fn widget(kind: Kind, size: Size) -> Self {
        Self { kind, size, ..Self::default() }
    }

    /// The name under the icon.
    pub fn label(&self) -> String {
        if self.kind != Kind::Site {
            return self.kind.name().into();
        }
        let title = self.title.trim();
        if title.is_empty() { site_host(&self.url).unwrap_or_default() } else { title.into() }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Task {
    #[serde(skip)]
    pub id: i32,
    pub text: String,
    pub done: bool,
}

/// How many requests were blocked when the day began.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Day {
    pub date: String,
    pub blocked_before: u64,
    /// Finished stretches of the focus timer.
    pub rounds: u32,
}

/// What is behind the icons. The settings have that of the first space, where it was before there were
/// others; the home screen of every other space has its own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    pub theme: NewTabTheme,
    /// Caliburn's own copy of the chosen picture, by its name in the profile's folder.
    pub picture: Option<String>,
    pub dim: f32,
}

impl Default for Look {
    fn default() -> Self {
        Self { theme: NewTabTheme::default(), picture: None, dim: NEWTAB_DIM_DEFAULT }
    }
}

impl Look {
    pub fn of(settings: &Appearance) -> Self {
        Self { theme: settings.newtab_theme, picture: settings.newtab_wallpaper_path.clone(), dim: settings.newtab_wallpaper_dim }
    }

    pub fn put(self, settings: &mut Appearance) {
        settings.newtab_theme = self.theme;
        settings.newtab_wallpaper_path = self.picture;
        settings.newtab_wallpaper_dim = self.dim;
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Home {
    pub pages: Vec<Vec<Item>>,
    pub tasks: Vec<Task>,
    /// Those of the wide clock, with commas between them; empty stands for the usual ones.
    pub cities: String,
    pub day: Day,
    pub look: Look,
    #[serde(skip)]
    last_id: ItemId,
}

fn cut(text: &mut String, most: usize) {
    if let Some((at, _)) = text.char_indices().nth(most) {
        text.truncate(at);
    }
}

impl Home {
    /// The stored one, or one made from the shortcuts of the old New Tab page. After an error there may be
    /// one that this did not see: do not save another in its place.
    pub fn load(db: &Database, space: SpaceId) -> anyhow::Result<Self> {
        let first = || Self { pages: if space == FIRST { first_pages(first_sites(db)) } else { pages_of_a_space() }, ..Self::default() };
        let mut home = match db.setting(&own_key(KEY, space))? {
            None => first(),
            Some(json) => {
                let read = serde_json::from_str::<Self>(&json);
                if read.as_ref().map_or(true, |home| home.items().any(|item| item.kind == Kind::Unknown)) {
                    db.set_setting(&own_key(KEPT, space), &json)?;
                }
                read.unwrap_or_else(|err| {
                    eprintln!("caliburn: the home screen cannot be read and starts anew; the old one is kept as {KEPT}: {err}");
                    first()
                })
            }
        };
        home.tidy();
        Ok(home)
    }

    pub fn save(&self, db: &Database, space: SpaceId) -> anyhow::Result<()> {
        db.set_setting(&own_key(KEY, space), &serde_json::to_string(self)?)
    }

    /// Only what can be shown, with a number for each thing.
    fn tidy(&mut self) {
        self.look.dim = clamp_dim(self.look.dim);
        // Only a file that was put there for this.
        self.look.picture.take_if(|name| !name.starts_with("wallpaper-") || name.contains(['/', '\\']));
        let mut room = MOST_ITEMS;
        for page in &mut self.pages {
            page.retain(|item| item.kind != Kind::Unknown && (item.kind != Kind::Site || site_host(&item.url).is_some()));
            page.truncate(room);
            room -= page.len();
        }
        for task in &mut self.tasks {
            cut(&mut task.text, MOST_WORDS);
        }
        self.tasks.retain(|task| !task.text.trim().is_empty());
        self.tasks.truncate(MOST_TASKS);
        for item in self.pages.iter_mut().flatten() {
            if !item.kind.sizes().contains(&item.size) {
                item.size = item.kind.sizes()[0];
            }
            cut(&mut item.text, MOST_TEXT);
            self.last_id += 1;
            item.id = self.last_id;
        }
        for task in &mut self.tasks {
            self.last_id += 1;
            task.id = self.last_id;
        }
        self.drop_empty_pages();
    }

    fn drop_empty_pages(&mut self) {
        self.pages.retain(|page| !page.is_empty());
    }

    pub fn items(&self) -> impl Iterator<Item = &Item> {
        self.pages.iter().flatten()
    }

    pub fn get(&self, id: ItemId) -> Option<&Item> {
        self.items().find(|item| item.id == id)
    }

    pub fn get_mut(&mut self, id: ItemId) -> Option<&mut Item> {
        self.pages.iter_mut().flatten().find(|item| item.id == id)
    }

    /// For [`super::grid::pack`], without `held`.
    pub fn spans(&self, held: Option<ItemId>) -> Pages {
        let page = |page: &Vec<Item>| page.iter().filter(|item| Some(item.id) != held).map(|item| (item.id, item.size.span())).collect();
        self.pages.iter().map(page).collect()
    }

    /// Put it at the end of a page; `None` if the home screen is full.
    pub fn add(&mut self, mut item: Item, page: usize) -> Option<ItemId> {
        if self.items().count() >= MOST_ITEMS {
            return None;
        }
        self.last_id += 1;
        item.id = self.last_id;
        let id = item.id;
        if self.pages.is_empty() {
            self.pages.push(Vec::new());
        }
        let page = page.min(self.pages.len() - 1);
        self.pages[page].push(item);
        Some(id)
    }

    /// Its page and its place in that.
    pub fn place(&self, id: ItemId) -> Option<(usize, usize)> {
        self.pages.iter().enumerate().find_map(|(page, items)| Some((page, items.iter().position(|item| item.id == id)?)))
    }

    /// What was removed comes back to where it was, with its number.
    pub fn put_back(&mut self, removed: Removed) {
        let page = removed.page.min(self.pages.len());
        if removed.alone || page == self.pages.len() {
            self.pages.insert(page, Vec::new());
        }
        let at = removed.at.min(self.pages[page].len());
        self.pages[page].insert(at, removed.item);
    }

    pub fn remove(&mut self, id: ItemId) -> Option<Removed> {
        let (page, at) = self.place(id)?;
        let item = self.pages[page].remove(at);
        let alone = self.pages[page].is_empty();
        self.drop_empty_pages();
        Some(Removed { item, page, at, alone })
    }

    /// Put `id` to index `at` of `page`, both counted without it. Its old page may be empty for as long
    /// as it is dragged; see [`Self::spans`].
    pub fn move_to(&mut self, id: ItemId, page: usize, at: usize) {
        let mut found = None;
        for items in &mut self.pages {
            if let Some(from) = items.iter().position(|item| item.id == id) {
                found = Some(items.remove(from));
            }
        }
        let Some(item) = found else { return };
        while self.pages.len() <= page {
            self.pages.push(Vec::new());
        }
        let at = at.min(self.pages[page].len());
        self.pages[page].insert(at, item);
        self.drop_empty_pages();
    }

    // ---------------- Tasks ----------------

    pub fn add_task(&mut self, text: &str) -> bool {
        let mut text = text.trim().to_string();
        cut(&mut text, MOST_WORDS);
        if text.is_empty() || self.tasks.len() >= MOST_TASKS {
            return false;
        }
        self.last_id += 1;
        // Before those that are done.
        let at = self.tasks.iter().position(|task| task.done).unwrap_or(self.tasks.len());
        self.tasks.insert(at, Task { id: self.last_id, text, done: false });
        true
    }

    pub fn tick_task(&mut self, id: i32) {
        if let Some(task) = self.tasks.iter_mut().find(|task| task.id == id) {
            task.done = !task.done;
        }
    }

    // ---------------- Today ----------------

    /// How many of `total` were blocked today. True if the day has just begun and has to be stored.
    pub fn blocked_today(&mut self, date: &str, total: u64) -> (u64, bool) {
        let begins = self.day.date != date || self.day.blocked_before > total;
        if begins {
            let rounds = if self.day.date == date { self.day.rounds } else { 0 };
            self.day = Day { date: date.into(), blocked_before: total, rounds };
        }
        (total - self.day.blocked_before, begins)
    }
}

/// The shortcuts of an older version. Who has been to many sites, or brought them along from another
/// browser, gets those in place of the examples.
fn first_sites(db: &Database) -> Vec<Item> {
    const ENOUGH: usize = 8;
    let mut hosts: Vec<String> = db.hidden_hosts().unwrap_or_default();
    let mut often = Vec::new();
    for site in db.shortcut_candidates(FIRST, 200).unwrap_or_default() {
        if let Some(host) = site_host(&site.url).filter(|host| !hosts.contains(host))
            && let Ok(url) = url::Url::parse(&site.url)
        {
            hosts.push(host);
            often.push(Item::site(&format!("{}/", url.origin().ascii_serialization()), ""));
        }
    }
    if often.len() >= ENOUGH
        && let Err(err) = db.retire_default_pins()
    {
        eprintln!("caliburn: the example sites stay: {err:#}");
    }
    let mut sites: Vec<Item> = db.pins().unwrap_or_default().into_iter().map(|pin| Item::site(&pin.url, &pin.title)).collect();
    if often.len() >= ENOUGH {
        let known: Vec<_> = sites.iter().filter_map(|item| site_host(&item.url)).collect();
        often.retain(|item| site_host(&item.url).is_none_or(|host| !known.contains(&host)));
        often.truncate((2 * ENOUGH).saturating_sub(sites.len()).min(ENOUGH));
        sites.extend(often);
    }
    sites
}

/// What somebody sees who has not changed anything yet.
fn first_pages(sites: Vec<Item>) -> Vec<Vec<Item>> {
    let mut page = vec![
        Item::widget(Kind::Clock, Size::Small),
        Item::widget(Kind::Calendar, Size::Small),
        Item::widget(Kind::Weather, Size::Medium),
        Item::widget(Kind::Statistics, Size::Medium),
    ];
    page.extend(sites);
    page.extend([
        Item::widget(Kind::Tasks, Size::Medium),
        Item::widget(Kind::Focus, Size::Small),
        Item::widget(Kind::Notes, Size::Small),
        Item::widget(Kind::Music, Size::Medium),
    ]);
    vec![page]
}

/// The home screen of a new space. It knows nothing of the other ones: its sites come with its history.
fn pages_of_a_space() -> Vec<Vec<Item>> {
    vec![vec![
        Item::widget(Kind::Clock, Size::Small),
        Item::widget(Kind::Calendar, Size::Small),
        Item::widget(Kind::Tasks, Size::Medium),
        Item::widget(Kind::Suggested, Size::Medium),
        Item::widget(Kind::Notes, Size::Small),
        Item::widget(Kind::Focus, Size::Small),
    ]]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(home: &Home) -> Vec<Vec<ItemId>> {
        home.pages.iter().map(|page| page.iter().map(|item| item.id).collect()).collect()
    }

    #[test]
    fn sites_that_are_known_take_the_place_of_the_examples() {
        let db = Database::open_in_memory().unwrap();
        db.seed_default_pins().unwrap();
        db.record_visit(FIRST, "https://first.test/a", "").unwrap();
        let sites = |db: &Database| first_sites(db).iter().map(|item| item.url.clone()).collect::<Vec<_>>();
        assert!(sites(&db).iter().any(|url| url.contains("wikipedia")) && !sites(&db).iter().any(|url| url.contains("first.test")));
        for n in 0..12 {
            db.record_visit(FIRST, &format!("https://site{n}.test/page"), "").unwrap();
            db.record_visit(FIRST, &format!("https://site{n}.test/another"), "").unwrap();
        }
        let known = sites(&db);
        assert_eq!(known.len(), 8);
        assert!(known.iter().all(|url| url.ends_with(".test/")), "{known:?}");
    }

    #[test]
    fn a_new_profile_starts_with_widgets_and_the_shortcuts() {
        let db = Database::open_in_memory().unwrap();
        db.seed_default_pins().unwrap();
        let home = Home::load(&db, FIRST).unwrap();
        let has = |kind| home.items().any(|item| item.kind == kind);
        assert!(has(Kind::Clock) && has(Kind::Weather) && has(Kind::Music));
        let sites = home.items().filter(|item| item.kind == Kind::Site).count();
        assert_eq!(sites, crate::storage::topsites_db::DEFAULT_PINS.len());
        let mut all: Vec<_> = home.items().map(|item| item.id).collect();
        all.dedup();
        assert_eq!(all.len(), home.items().count(), "every number is given once");
    }

    #[test]
    fn it_is_stored_and_read_again() {
        let db = Database::open_in_memory().unwrap();
        let mut home = Home::load(&db, FIRST).unwrap();
        home.pages = vec![vec![Item::site("https://a.test/", "A")], vec![Item { text: "milk".into(), ..Item::widget(Kind::Notes, Size::Large) }]];
        assert!(home.add_task(" write  ") && !home.add_task("   "));
        home.save(&db, FIRST).unwrap();
        let again = Home::load(&db, FIRST).unwrap();
        assert_eq!(again.pages[1][0].text, "milk");
        assert_eq!((again.pages[0][0].label().as_str(), again.tasks[0].text.as_str()), ("A", "write"));
        assert_eq!(ids(&again), [[1], [2]]);
        // An empty home screen is a choice, too.
        home.pages.clear();
        home.save(&db, FIRST).unwrap();
        assert_eq!(Home::load(&db, FIRST).unwrap().items().count(), 0);
    }

    #[test]
    fn what_cannot_be_shown_is_left_out() {
        let db = Database::open_in_memory().unwrap();
        let json = r#"{"pages": [[{"kind": "site", "url": "javascript:alert(1)"}, {"kind": "teleport", "size": "small"},
            {"kind": "site", "url": "https://ok.test/", "size": "large"}, {"kind": "clock", "size": "large"}], []], "more": 1}"#;
        db.set_setting(KEY, json).unwrap();
        let home = Home::load(&db, FIRST).unwrap();
        let kinds: Vec<_> = home.items().map(|item| (item.kind, item.size)).collect();
        assert_eq!(kinds, [(Kind::Site, Size::Icon), (Kind::Clock, Size::Small)]);
        db.set_setting(KEY, "{").unwrap();
        assert!(Home::load(&db, FIRST).unwrap().items().count() > 0, "a broken one starts anew");
        assert_eq!(db.setting(KEPT).unwrap().as_deref(), Some("{"), "and is kept");
    }

    #[test]
    fn a_newer_caliburn_costs_nobody_his_notes() {
        let db = Database::open_in_memory().unwrap();
        let json = r#"{"pages": [[{"kind": "notes", "size": "huge", "text": "Milk"}, {"kind": "notes", "size": 7, "text": "Eggs"}]], "tasks": [{"text": "Post"}]}"#;
        db.set_setting(KEY, json).unwrap();
        let home = Home::load(&db, FIRST).unwrap();
        assert_eq!(home.items().map(|item| (item.text.as_str(), item.size)).collect::<Vec<_>>(), [("Milk", Size::Small), ("Eggs", Size::Small)]);
        assert_eq!((home.tasks.len(), db.setting(KEPT).unwrap()), (1, None));
        // A kind that nobody knows here cannot be shown. It is not lost either.
        let json = r#"{"pages": [[{"kind": "teleport", "text": "Mars"}]]}"#;
        db.set_setting(KEY, json).unwrap();
        assert_eq!(Home::load(&db, FIRST).unwrap().items().count(), 0);
        assert_eq!(db.setting(KEPT).unwrap().as_deref(), Some(json));
    }

    #[test]
    fn what_was_removed_comes_back_to_its_place() {
        let site = |n: i32| Item { id: n, ..Item::site(&format!("https://{n}.test/"), "") };
        let whole = Home { pages: vec![vec![site(1), site(2)], vec![site(3)], vec![site(4)]], last_id: 4, ..Home::default() };
        for id in 1..=4 {
            let mut home = whole.clone();
            let removed = home.remove(id).unwrap();
            assert!(home.get(id).is_none());
            home.put_back(removed);
            assert_eq!(ids(&home), ids(&whole), "{id}");
        }
        // There may be fewer pages by then.
        let mut home = whole.clone();
        let (last, third) = (home.remove(4).unwrap(), home.remove(3).unwrap());
        home.put_back(last);
        home.put_back(third);
        assert_eq!(ids(&home), [vec![1, 2], vec![3], vec![4]]);
    }

    #[test]
    fn things_move_between_pages_and_empty_pages_go() {
        let mut home = Home { pages: vec![vec![Item::site("https://a.test/", ""), Item::site("https://b.test/", "")], vec![Item::site("https://c.test/", "")]], ..Home::default() };
        home.tidy();
        assert_eq!(ids(&home), [vec![1, 2], vec![3]]);
        home.move_to(3, 0, 1);
        assert_eq!(ids(&home), [vec![1, 3, 2]]);
        home.move_to(1, 1, 0);
        assert_eq!(ids(&home), [vec![3, 2], vec![1]]);
        assert_eq!(home.remove(1).unwrap().item.url, "https://a.test/");
        assert_eq!(ids(&home), [[3, 2]]);
        assert_eq!(home.add(Item::widget(Kind::Clock, Size::Small), 7), Some(4));
        assert_eq!(ids(&home), [[3, 2, 4]]);
        home.move_to(99, 0, 0);
        assert_eq!(ids(&home), [[3, 2, 4]]);
    }

    #[test]
    fn new_tasks_come_before_done_ones() {
        let mut home = Home::default();
        home.add_task("a");
        home.tick_task(1);
        home.add_task("b");
        assert_eq!(home.tasks.iter().map(|t| (t.text.as_str(), t.done)).collect::<Vec<_>>(), [("b", false), ("a", true)]);
    }

    #[test]
    fn the_counter_starts_again_every_day() {
        let mut home = Home::default();
        assert_eq!(home.blocked_today("2026-12-24", 100), (0, true));
        assert_eq!(home.blocked_today("2026-12-24", 130), (30, false));
        assert_eq!(home.blocked_today("2026-12-25", 150), (0, true));
        assert_eq!(home.blocked_today("2026-12-25", 20), (0, true), "the counter was reset");
    }
}
