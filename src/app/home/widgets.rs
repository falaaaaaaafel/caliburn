//! What the widgets tell. Only what is on the home screen is looked up, and only while that is in sight.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

use jiff::ZonedDateTime;
use slint::{ComponentHandle, Model, TimerMode, VecModel};

use super::super::{App, model, prompts, update_model, windows};
use super::store::{self, Item, Kind};
use super::{clock, focus, letter_of};
use crate::services::db;
use crate::spaces::SpaceId;
use crate::storage::db::Database;
use crate::storage::topsites_db::site_host;
use crate::system::{memory, notifications, region, weather};
use crate::ui::{
    CalendarDay, CalendarMonth, ClockFace, FocusTimer, Home, HomeDownload, HomeLink, HomeStatistics, HomeTask, WeatherDay, WeatherHour,
    WeatherNow,
};

/// The clock is looked at this often: a computer that wakes up or gets another time zone shows it soon.
const PULSE: Duration = Duration::from_secs(10);
/// What the clock changes.
const BY_THE_CLOCK: [Kind; 4] = [Kind::Clock, Kind::Calendar, Kind::Weather, Kind::Statistics];
/// After a forecast could not be fetched.
const WEATHER_PAUSE: i64 = 300;
/// A forecast from longer ago does not tell what it is like now.
const WEATHER_OLD: i64 = 3 * 3600;
const HOURS: usize = 6;
const MOST_SUGGESTED: usize = 16;
const MOST_RECENT: usize = 9;
const MOST_DOWNLOADS: usize = 6;
/// How far the calendar goes, in months.
const FAR: i32 = 1200;

/// Fills one kind of widget.
type Show = fn(&App);

#[derive(Default)]
struct Sky {
    cache: Option<weather::Cache>,
    loaded: bool,
    fetching: bool,
    failed_at: i64,
}

#[derive(Default)]
pub struct Facts {
    /// The kinds of widgets on the pages in sight.
    in_sight: RefCell<HashSet<Kind>>,
    pulse: slint::Timer,
    focus: Cell<focus::Focus>,
    focus_timer: slint::Timer,
    /// The month in sight, counted from this one.
    month: Cell<i32>,
    sky: RefCell<Sky>,
    measuring: Cell<bool>,
    /// The memory in use as it is shown, in bytes.
    used: Cell<u64>,
    /// The addresses behind the suggestions.
    suggested: RefCell<Vec<String>>,
    tasks: Rc<VecModel<HomeTask>>,
    downloads: Rc<VecModel<HomeDownload>>,
    recent: Rc<VecModel<HomeLink>>,
    links: Rc<VecModel<HomeLink>>,
}

fn today() -> String {
    ZonedDateTime::now().date().to_string()
}

/// A temperature in °C as it is written here.
fn degrees(celsius: i32, fahrenheit: bool) -> String {
    let value = if fahrenheit { (f64::from(celsius) * 1.8 + 32.0).round() as i32 } else { celsius };
    if value < 0 { format!("−{}°", -value) } else { format!("{value}°") }
}

/// What a site is called where there is little room: `news.ycombinator` for `news.ycombinator.com`.
fn name_of(url: &str) -> String {
    let host = site_host(url).unwrap_or_default();
    let ending = psl::suffix_str(&host).map_or(0, str::len);
    match host.get(..host.len().saturating_sub(ending + 1)) {
        Some(name) if ending > 0 && !name.is_empty() && host.parse::<std::net::IpAddr>().is_err() => name.to_string(),
        _ => host,
    }
}

fn weather_now(weather: &weather::Weather, fahrenheit: bool) -> WeatherNow {
    WeatherNow {
        state: 2,
        city: weather.city.as_str().into(),
        temperature: degrees(weather.temp, fahrenheit).into(),
        label: weather.label.as_str().into(),
        icon: weather.icon.as_str().into(),
        high: degrees(weather.high, fahrenheit).into(),
        low: degrees(weather.low, fahrenheit).into(),
    }
}

/// The next hours, by the clock of that city.
fn weather_hours(weather: &weather::Weather, now: i64, fahrenheit: bool, half_days: bool) -> Vec<WeatherHour> {
    let hours = weather.hours_from(now).take(HOURS).enumerate();
    hours
        .map(|(n, hour)| WeatherHour {
            time: if n == 0 { "Now".into() } else { clock::hour(((hour.at + weather.offset).rem_euclid(86400) / 3600) as i8, half_days).into() },
            icon: hour.icon.as_str().into(),
            temperature: degrees(hour.temp, fahrenheit).into(),
        })
        .collect()
}

fn weather_days(weather: &weather::Weather, now: i64, fahrenheit: bool) -> Vec<WeatherDay> {
    let Some(today) = jiff::Timestamp::from_second(now + weather.offset).ok().map(|there| there.strftime("%Y-%m-%d").to_string()) else {
        return Vec::new();
    };
    // Dates written like this are in order as text, too.
    let days: Vec<_> = weather.days.iter().filter(|day| day.date >= today).collect();
    let least = days.iter().map(|day| day.low).min().unwrap_or(0);
    let range = (days.iter().map(|day| day.high).max().unwrap_or(0) - least).max(1) as f32;
    days.into_iter()
        .map(|day| WeatherDay {
            name: match day.date.parse::<jiff::civil::Date>() {
                _ if day.date == today => "Today".into(),
                Ok(date) => clock::weekday_name(date.weekday())[..3].into(),
                Err(_) => Default::default(),
            },
            icon: day.icon.as_str().into(),
            low: degrees(day.low, fahrenheit).into(),
            high: degrees(day.high, fahrenheit).into(),
            from: (day.low - least) as f32 / range,
            to: (day.high - least) as f32 / range,
        })
        .collect()
}

/// `1.2` and `GB`.
fn amount(bytes: u64) -> (String, String) {
    let text = crate::downloads::bytes(bytes);
    let (value, unit) = text.split_once(' ').unwrap_or((&text, ""));
    let whole = value.split_once('.').map_or(value, |(whole, _)| whole);
    (if whole.len() > 1 { whole } else { value }.into(), unit.into())
}

/// 12345 as 12.3k, so that it fits.
fn count(n: u64) -> String {
    match n {
        0..10_000 => n.to_string(),
        10_000..1_000_000 => format!("{:.1}k", (n / 100) as f64 / 10.0),
        _ => format!("{:.1}M", (n / 100_000) as f64 / 10.0),
    }
}

/// Sites that are often visited: one address for each, without those that were hidden and those that have
/// an icon already.
fn suggestions(db: &Database, space: SpaceId, home: &store::Home) -> Vec<String> {
    let mut known = db.hidden_hosts().unwrap_or_default();
    known.extend(home.items().filter(|item| item.kind == Kind::Site).filter_map(|item| site_host(&item.url)));
    let mut found = Vec::new();
    for site in db.shortcut_candidates(space, 200).unwrap_or_default() {
        let Some(host) = site_host(&site.url).filter(|host| !known.contains(host)) else { continue };
        let Ok(url) = url::Url::parse(&site.url) else { continue };
        known.push(host);
        found.push(format!("{}/", url.origin().ascii_serialization()));
        if found.len() == MOST_SUGGESTED {
            break;
        }
    }
    found
}

impl App {
    pub(super) fn connect_widgets(&self) {
        let id = self.id;
        let home = self.ui.global::<Home>();
        let facts = &self.home.facts;
        home.set_tasks(facts.tasks.clone().into());
        home.set_downloads(facts.downloads.clone().into());
        home.set_recent(facts.recent.clone().into());
        home.set_suggested(facts.links.clone().into());
        home.on_write_note(move |item, text| windows::on_window(id, move |app| app.note_written(item, &text)));
        home.on_add_task(move |text| windows::on_window(id, move |app| app.change_tasks(|home| home.add_task(&text))));
    }

    /// There is one of this kind on a page in sight. Only then does it have to be right.
    pub(super) fn has_widget(&self, kind: Kind) -> bool {
        self.home.facts.in_sight.borrow().contains(&kind)
    }

    /// Something may have come into sight, or gone. What has come is filled.
    pub(super) fn look_at_widgets(&self) {
        let mut now = HashSet::new();
        for (surface, half) in self.home.halves.iter().enumerate() {
            if self.home.visible.get() && self.shows_home(surface) {
                let places = half.places.borrow();
                let lying: HashSet<_> = places.iter().filter(|(_, place, _)| place.page == half.page.get()).map(|(id, ..)| *id).collect();
                self.with_home(|home| now.extend(home.items().filter(|item| lying.contains(&item.id)).map(|item| item.kind)));
            }
        }
        if *self.home.facts.in_sight.borrow() == now {
            return;
        }
        let before = self.home.facts.in_sight.replace(now.clone());
        if now.contains(&Kind::Calendar) && !before.contains(&Kind::Calendar) {
            self.home.facts.month.set(0);
        }
        self.fill(|kind| now.contains(&kind) && !before.contains(&kind));
        self.pulse_home();
    }

    /// Those in the gallery, too.
    pub(super) fn fill_all_widgets(&self) {
        self.fill(|_| true);
    }

    fn fill(&self, wanted: impl Fn(Kind) -> bool) {
        let all: [(Kind, Show); 9] = [
            (Kind::Clock, App::show_clocks),
            (Kind::Calendar, App::show_calendar),
            (Kind::Weather, App::show_weather),
            (Kind::Tasks, App::show_tasks),
            (Kind::Focus, App::show_focus),
            (Kind::Downloads, App::show_downloads),
            (Kind::Statistics, App::show_statistics),
            (Kind::Recent, App::show_closed),
            (Kind::Suggested, App::show_suggested),
        ];
        all.iter().filter(|(kind, _)| wanted(*kind)).for_each(|(_, show)| show(self));
    }

    /// What changes by itself is looked at again as long as it is in sight.
    fn pulse_home(&self) {
        if !BY_THE_CLOCK.iter().any(|kind| self.has_widget(*kind)) {
            return self.home.facts.pulse.stop();
        }
        let seconds = ZonedDateTime::now().second().clamp(0, 59) as u64;
        let next = PULSE.min(Duration::from_millis((60 - seconds) * 1000 + 50));
        let id = self.id;
        self.home.facts.pulse.start(TimerMode::SingleShot, next, move || {
            windows::on_window(id, |app| {
                app.fill(|kind| BY_THE_CLOCK.contains(&kind) && app.has_widget(kind));
                app.pulse_home();
            });
        });
    }

    // ---------------- Time ----------------

    fn show_clocks(&self) {
        let home = self.ui.global::<Home>();
        let now = ZonedDateTime::now();
        let half_days = region::half_days();
        let face = |name: &str, note: String, at: &ZonedDateTime| {
            let (hour, minute) = clock::hands(at.hour(), at.minute());
            ClockFace {
                name: name.into(),
                note: note.into(),
                time: clock::time(at.hour(), at.minute(), half_days).into(),
                hour,
                minute,
                night: clock::is_night(at.hour()),
            }
        };
        let own = face("Clock", String::new(), &now);
        if home.get_clock() != own {
            home.set_clock(own);
        }
        let chosen = clock::cities(&self.with_home(|home| home.cities.clone())).0;
        let cities = if chosen.is_empty() { clock::usual_cities(now.time_zone().iana_name()) } else { chosen };
        let faces = cities.iter().filter_map(|(city, zone)| now.in_tz(zone).ok().map(|there| face(city, clock::difference(&now, &there), &there)));
        let faces: Vec<_> = faces.collect();
        if !home.get_world().iter().eq(faces.iter().cloned()) {
            home.set_world(model(faces));
        }
    }

    pub(super) fn ask_for_cities(&self, _clock: i32) {
        let chosen = self.with_home(|home| home.cities.clone());
        let shown = if chosen.is_empty() {
            clock::usual_cities(ZonedDateTime::now().time_zone().iana_name()).into_iter().map(|(city, _)| city).collect::<Vec<_>>().join(", ")
        } else {
            chosen
        };
        let spec = prompts::Spec {
            title: "Cities of the clock".into(),
            message: "Up to four, with commas between them.".into(),
            input: Some(("Cities".into(), shown)),
            accept: "Show".into(),
            reject: "Cancel".into(),
            ..Default::default()
        };
        self.prompt(None, spec, |app, answer| {
            let Some(answer) = answer else { return };
            let (found, unknown) = clock::cities(&answer.input);
            if let Some(city) = unknown.first() {
                app.error(&format!("Caliburn does not know the time in “{city}”. Try a larger city nearby."));
            }
            if found.is_empty() && !unknown.is_empty() {
                return;
            }
            app.with_home(|home| home.cities = found.into_iter().map(|(city, _)| city).collect::<Vec<_>>().join(", "));
            app.home_changed();
            app.show_clocks();
        });
    }

    fn show_calendar(&self) {
        let today = ZonedDateTime::now().date();
        let by = self.home.facts.month.get();
        let Some(shown) = clock::month_from(today, by) else { return };
        let first = region::first_weekday();
        let days = clock::month(shown, today, first).into_iter().map(|day| CalendarDay {
            text: day.number.to_string().into(),
            here: day.number > 0,
            today: day.today,
            weekend: day.weekend,
        });
        let days: Vec<_> = days.collect();
        let home = self.ui.global::<Home>();
        let old = home.get_calendar();
        let title = clock::month_name(shown);
        if old.title == title && old.days.iter().eq(days.iter().cloned()) {
            return;
        }
        home.set_calendar(CalendarMonth {
            title: title.into(),
            year: if shown.year() == today.year() { Default::default() } else { shown.year().to_string().into() },
            letters: model((0..7).map(|day| ["M", "T", "W", "T", "F", "S", "S"][((first + day) % 7) as usize].into()).collect()),
            days: model(days),
            current: by == 0,
            weekday: clock::weekday_name(today.weekday()).into(),
            day: today.day().to_string().into(),
        });
    }

    // ---------------- Focus timer ----------------

    fn show_focus(&self) {
        let now = Instant::now();
        let focus = self.home.facts.focus.get();
        let date = today();
        let rounds = self.with_home(|home| if home.day.date == date { home.day.rounds } else { 0 });
        self.ui.global::<Home>().set_focus_timer(FocusTimer {
            running: focus.is_running(),
            resting: focus.resting,
            begun: focus.has_begun(now),
            part: focus.part_left(now),
            left: focus.text(now).into(),
            rounds: rounds as i32,
        });
        if !focus.is_running() {
            return self.home.facts.focus_timer.stop();
        }
        // In sight it is told every second, else only when the time is up.
        let left = focus.left(now);
        let next = if self.has_widget(Kind::Focus) { Duration::from_nanos(u64::from(left.subsec_nanos()) + 1_000_000) } else { left };
        let id = self.id;
        self.home.facts.focus_timer.start(TimerMode::SingleShot, next.max(Duration::from_millis(20)), move || {
            windows::on_window(id, App::focus_goes_on);
        });
    }

    fn focus_goes_on(&self) {
        let mut focus = self.home.facts.focus.get();
        let ended = focus.advance(Instant::now());
        self.home.facts.focus.set(focus);
        self.show_focus();
        let (title, text) = match ended {
            None => return,
            Some(focus::Ended::Work) => {
                let (date, total) = (today(), self.services.adblock.total_blocked());
                self.with_home(|home| {
                    home.blocked_today(&date, total);
                    home.day.rounds += 1;
                });
                self.home_changed();
                self.show_focus();
                ("Time for a rest", "25 minutes are over. Rest for 5 minutes.")
            }
            Some(focus::Ended::Rest) => ("The rest is over", "Start the next 25 minutes when you are ready."),
        };
        self.services.runtime.spawn(async move {
            if let Err(err) = notifications::show(title, text).await {
                eprintln!("caliburn: the focus timer could not tell you that its time is up: {err}");
            }
        });
        if !self.home.visible.get() {
            self.toast(title);
        }
    }

    // ---------------- Notes and tasks ----------------

    fn note_written(&self, id: i32, text: &str) {
        let cut: String = text.chars().take(store::MOST_TEXT).collect();
        let was_full = self.with_home(|home| {
            let Some(item) = home.get_mut(id) else { return false };
            let was_full = item.text.chars().count() == store::MOST_TEXT;
            item.text.clone_from(&cut);
            was_full
        });
        if cut.len() < text.len() && !was_full {
            self.error("The note is full. What comes after this is not saved.");
        }
        // The same note in the other half of the window.
        for half in &self.home.halves {
            if let Some(row) = half.items.iter().position(|item| item.id == id)
                && let Some(mut item) = half.items.row_data(row)
            {
                item.text = cut.as_str().into();
                half.items.set_row_data(row, item);
            }
        }
        self.home_changed();
    }

    fn change_tasks<T>(&self, change: impl FnOnce(&mut store::Home) -> T) {
        self.with_home(change);
        self.home_changed();
        self.show_tasks();
    }

    fn show_tasks(&self) {
        let tasks = self.with_home(|home| home.tasks.clone());
        self.ui.global::<Home>().set_open_tasks(tasks.iter().filter(|task| !task.done).count() as i32);
        let rows = tasks.into_iter().map(|task| HomeTask { id: task.id, text: task.text.into(), done: task.done });
        update_model(&self.home.facts.tasks, rows.collect());
    }

    // ---------------- Weather ----------------

    /// No request is ever made before the user turned it on.
    pub(super) fn show_weather(&self) {
        if !self.has_widget(Kind::Weather) && self.home.sheet() != 1 {
            return;
        }
        let config = self.services.config();
        let city = config.appearance.newtab_weather_city.trim().to_string();
        let home = self.ui.global::<Home>();
        let state = |state| WeatherNow { state, city: city.as_str().into(), ..Default::default() };
        if !config.appearance.newtab_weather_enabled {
            return home.set_weather(state(0));
        }
        let now = crate::storage::db::now();
        let (current, fetching) = {
            let mut sky = self.home.facts.sky.borrow_mut();
            if !sky.loaded {
                sky.loaded = true;
                sky.cache = weather::load_cache();
            }
            let current = sky.cache.clone().filter(|cache| cache.same_city(&city) && (0..WEATHER_OLD).contains(&(now - cache.fetched_at)));
            let fresh = current.as_ref().is_some_and(|cache| cache.is_fresh(&city, now));
            if !fresh && !sky.fetching && now - sky.failed_at >= WEATHER_PAUSE {
                sky.fetching = true;
                self.fetch_weather(city.clone(), sky.cache.clone());
            }
            (current, sky.fetching)
        };
        let Some(weather) = current.map(|cache| cache.weather) else {
            return home.set_weather(state(if fetching { 1 } else { 3 }));
        };
        let (fahrenheit, half_days) = (region::fahrenheit(), region::half_days());
        home.set_weather(weather_now(&weather, fahrenheit));
        let hours = weather_hours(&weather, now, fahrenheit, half_days);
        if !home.get_hours().iter().eq(hours.iter().cloned()) {
            home.set_hours(model(hours));
        }
        let days = weather_days(&weather, now, fahrenheit);
        if !home.get_days().iter().eq(days.iter().cloned()) {
            home.set_days(model(days));
        }
    }

    fn fetch_weather(&self, city: String, previous: Option<weather::Cache>) {
        let id = self.id;
        self.services.runtime.spawn(async move {
            let result = weather::fetch(&city, previous.as_ref()).await;
            if let Ok(cache) = &result {
                weather::save_cache(cache);
            }
            windows::on_window(id, move |app| {
                {
                    let mut sky = app.home.facts.sky.borrow_mut();
                    sky.fetching = false;
                    match result {
                        Ok(cache) => sky.cache = Some(cache),
                        Err(err) => {
                            eprintln!("caliburn: weather unavailable: {err:#}");
                            sky.failed_at = crate::storage::db::now();
                        }
                    }
                }
                app.show_weather();
            });
        });
    }

    fn weather_on(&self) {
        self.home.facts.sky.borrow_mut().failed_at = 0;
        if self.services.config().appearance.newtab_weather_enabled {
            self.show_weather();
        } else {
            self.services.update_config(|c| c.appearance.newtab_weather_enabled = true);
        }
    }

    fn ask_for_weather_city(&self) {
        let spec = prompts::Spec {
            title: "Weather for another city".into(),
            message: "Open-Meteo, a free service, learns its name and your IP address. Nothing else.".into(),
            input: Some(("City".into(), self.services.config().appearance.newtab_weather_city.clone())),
            accept: "Show".into(),
            reject: "Cancel".into(),
            ..Default::default()
        };
        self.prompt(None, spec, |app, answer| {
            let city: String = answer.map(|answer| answer.input).unwrap_or_default().trim().chars().take(crate::config::NEWTAB_WEATHER_CITY_MAX).collect();
            if city.is_empty() {
                return;
            }
            app.home.facts.sky.borrow_mut().failed_at = 0;
            app.services.update_config(|c| {
                c.appearance.newtab_weather_enabled = true;
                c.appearance.newtab_weather_city = city;
            });
        });
    }

    // ---------------- Downloads and Caliburn itself ----------------

    /// Some download went on, came or ended.
    pub(in crate::app) fn home_downloads_changed(&self) {
        if self.has_widget(Kind::Downloads) {
            self.show_downloads();
        }
    }

    fn show_downloads(&self) {
        let rows = self.services.downloads.rows(MOST_DOWNLOADS).into_iter().map(|row| HomeDownload {
            id: row.id as i32,
            detail: row.detail().into(),
            progress: row.progress(),
            running: matches!(row.state, "active" | "queued" | "paused"),
            failed: matches!(row.state, "failed" | "canceled"),
            name: row.name.into(),
        });
        update_model(&self.home.facts.downloads, rows.collect());
    }

    /// How many tabs there are and how many of them sleep.
    pub(in crate::app) fn count_tabs(&self) {
        if !self.has_widget(Kind::Statistics) && self.home.sheet() != 1 {
            return;
        }
        let (sleeping, tabs) = {
            let strip = self.strip.borrow();
            let sleeping = strip.all().filter(|tab| tab.view.is_none() && !tab.is_home()).count();
            (sleeping, strip.all().count())
        };
        let home = self.ui.global::<Home>();
        home.set_statistics(HomeStatistics {
            sleeping: sleeping.to_string().into(),
            tabs_note: if tabs == 1 { "of 1 tab".into() } else { format!("of {tabs} tabs").into() },
            ..home.get_statistics()
        });
    }

    fn show_statistics(&self) {
        let (date, total) = (today(), self.services.adblock.total_blocked());
        let (blocked, begins) = self.with_home(|home| home.blocked_today(&date, total));
        if begins {
            self.home_changed();
        }
        self.count_tabs();
        let home = self.ui.global::<Home>();
        home.set_statistics(HomeStatistics { blocked: count(blocked).into(), blocked_note: "today".into(), ..home.get_statistics() });
        if self.home.facts.measuring.replace(true) {
            return;
        }
        // Looking at every process takes a few milliseconds.
        let id = self.id;
        self.services.runtime.spawn_blocking(move || {
            let (used, all) = (memory::used_by_caliburn(), memory::Memory::now().map_or(0, |memory| memory.total));
            windows::on_window(id, move |app| {
                app.home.facts.measuring.set(false);
                // A megabyte more or less is not worth drawing.
                if used.abs_diff(app.home.facts.used.get()) * 100 < used {
                    return;
                }
                app.home.facts.used.set(used);
                let home = app.ui.global::<Home>();
                let (value, unit) = amount(used);
                let part = used as f32 / all.max(1) as f32;
                let note = if all == 0 { String::new() } else { format!("{:.0}% of {}", part * 100.0, crate::downloads::bytes(all)) };
                home.set_statistics(HomeStatistics {
                    memory: value.into(),
                    memory_unit: unit.into(),
                    memory_part: part,
                    memory_note: note.into(),
                    ..home.get_statistics()
                });
            });
        });
    }

    // ---------------- Links ----------------

    pub(super) fn show_recent(&self) {
        if self.has_widget(Kind::Recent) {
            self.show_closed();
        }
    }

    fn show_closed(&self) {
        let closed: Vec<_> = {
            let (closed, space) = (self.closed.borrow(), self.space());
            closed.iter().enumerate().rev().filter(|(_, one)| one.space == space).take(MOST_RECENT).map(|(n, one)| (n, one.tab.title.clone(), one.tab.url.clone())).collect()
        };
        let links = closed.into_iter().map(|(n, title, url)| {
            let place = site_host(&url).unwrap_or_default();
            let icon = self.icon_of(&url);
            HomeLink {
                id: n as i32,
                letter: letter_of(&place),
                title: if title.trim().is_empty() { if place.is_empty() { url } else { place.clone() } } else { title }.into(),
                place: place.into(),
                has_icon: icon.is_some(),
                icon: icon.unwrap_or_default(),
                ..Default::default()
            }
        });
        update_model(&self.home.facts.recent, links.collect());
    }

    pub(super) fn show_suggestions_widget(&self) {
        if self.has_widget(Kind::Suggested) {
            self.show_suggested();
        }
    }

    fn show_suggested(&self) {
        let found = {
            let space = self.space();
            self.with_home(|home| suggestions(&db(), space, home))
        };
        let shown = self.has_widget(Kind::Suggested);
        let links = found.iter().enumerate().map(|(n, url)| {
            if shown {
                self.ask_for_icon(url);
            }
            let tile = self.tile_of(url);
            HomeLink { id: n as i32, title: name_of(url).into(), letter: tile.letter, tile: tile.picture, ..Default::default() }
        });
        update_model(&self.home.facts.links, links.collect());
        *self.home.facts.suggested.borrow_mut() = found;
    }

    pub(in crate::app) fn run_suggestion_menu(&self, url: &str, command: &str) {
        match command {
            "open-tab" => self.open_tab(url, true),
            "open-background" => self.open_tab(url, false),
            "keep" => {
                self.add_item(Item::site(url, ""));
                self.show_suggestions_widget();
            }
            "hide" => {
                let Some(host) = site_host(url) else { return };
                if let Err(err) = db().hide_host(&host) {
                    return self.error(&format!("{err:#}"));
                }
                self.show_suggestions_widget();
                self.toast_with(&format!("{host} will not be suggested again."), "Undo", move |app| {
                    if let Err(err) = db().unhide_host(&host) {
                        app.error(&format!("{err:#}"));
                    }
                    app.show_suggestions_widget();
                });
            }
            _ => {}
        }
    }

    // ---------------- By name ----------------

    pub(super) fn widget_do(&self, name: &str, number: i32) {
        let facts = &self.home.facts;
        let suggested = || facts.suggested.borrow().get(number.max(0) as usize).cloned();
        match name {
            "weather-on" => self.weather_on(),
            "weather-city" => self.ask_for_weather_city(),
            "weather-off" => self.services.update_config(|c| c.appearance.newtab_weather_enabled = false),
            "month" => {
                facts.month.set(if number == 0 { 0 } else { (facts.month.get() + number.signum()).clamp(-FAR, FAR) });
                self.show_calendar();
            }
            "tick-task" => self.change_tasks(|home| home.tick_task(number)),
            "clear-tasks" => self.change_tasks(|home| home.tasks.retain(|task| !task.done)),
            "focus-toggle" | "focus-reset" => {
                let mut focus = facts.focus.get();
                if name == "focus-toggle" { focus.toggle(Instant::now()) } else { focus.reset() }
                facts.focus.set(focus);
                self.show_focus();
            }
            "downloads" => self.open_page("downloads"),
            "reopen" => self.reopen_closed_at(number.max(0) as usize),
            "suggestion" => {
                if let Some(url) = suggested() {
                    // The click may have been the first one in this half of the window.
                    windows::on_window(self.id, move |app| {
                        app.leave_for(app.active_id(), &url, super::Cover::Home);
                        app.ui.invoke_focus_page();
                    });
                }
            }
            "suggestion-aside" => {
                if let Some(url) = suggested() {
                    self.open_tab(&url, false);
                }
            }
            "suggestion-menu" => {
                if let Some(url) = suggested() {
                    self.open_suggestion_menu(url);
                }
            }
            _ => {}
        }
    }

    /// Enter on a widget does what its largest button does.
    pub(super) fn press_widget(&self, kind: Kind) {
        match kind {
            Kind::Focus => self.widget_do("focus-toggle", 0),
            Kind::Downloads => self.widget_do("downloads", 0),
            Kind::Weather if self.ui.global::<Home>().get_weather().state != 2 => self.weather_on(),
            Kind::Music => {
                if let Some(song) = self.shell().get_media().row_data(0) {
                    self.item("media-toggle", &song.view.to_string());
                }
            }
            Kind::Recent if !self.closed.borrow().is_empty() => self.reopen_closed(),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spaces::FIRST;

    fn forecast() -> weather::Weather {
        // Midnight of the 15th of December 2026, a Tuesday, in a place three hours ahead of UTC.
        let day = 1_797_282_000;
        weather::Weather {
            city: "Denizli".into(),
            temp: -3,
            high: 10,
            low: -7,
            icon: "snow".into(),
            label: "Snow".into(),
            offset: 10800,
            hours: (0..12).map(|n| weather::Hour { at: day + 3600 * n, icon: "snow".into(), temp: n as i32 - 4 }).collect(),
            days: [("2026-12-15", 0, 10), ("2026-12-16", -10, 5), ("2026-12-17", 5, 5)]
                .map(|(date, low, high)| weather::Day { date: date.into(), icon: "rain".into(), low, high })
                .to_vec(),
        }
    }

    #[test]
    fn a_site_goes_without_the_end_of_its_name() {
        let names = ["https://www.kompas.com/a", "https://news.bbc.co.uk/", "https://me.github.io/", "http://localhost:80/", "http://10.0.0.1/", "about:blank"];
        assert_eq!(names.map(name_of), ["kompas", "news.bbc", "me", "localhost", "10.0.0.1", ""]);
    }

    #[test]
    fn a_forecast_is_told_by_the_citys_clock() {
        let weather = forecast();
        let now = 1_797_282_000 + 2 * 3600 + 60;
        let hours = weather_hours(&weather, now, false, false);
        assert_eq!(hours.iter().map(|hour| hour.time.as_str()).collect::<Vec<_>>(), ["Now", "03:00", "04:00", "05:00", "06:00", "07:00"]);
        assert_eq!((hours[0].temperature.as_str(), hours[2].temperature.as_str()), ("−2°", "0°"));
        assert_eq!(weather_hours(&weather, now, true, true)[1].time, "3 AM");
        let days = weather_days(&weather, now, false);
        assert_eq!(days.iter().map(|day| day.name.as_str()).collect::<Vec<_>>(), ["Today", "Wed", "Thu"]);
        assert_eq!((days[1].from, days[1].to, days[0].from, days[0].to), (0.0, 0.75, 0.5, 1.0));
        // Shortly after midnight yesterday is over.
        assert_eq!(weather_days(&weather, now + 86400, false).len(), 2);
        assert_eq!(weather_now(&weather, true).low, "19°");
    }

    #[test]
    fn numbers_fit_into_their_place() {
        assert_eq!([degrees(0, false), degrees(-40, true), degrees(21, true)], ["0°", "−40°", "70°"]);
        assert_eq!(amount(1_240_000_000), ("1.2".into(), "GB".into()));
        assert_eq!(amount(384_700_000), ("384".into(), "MB".into()));
        assert_eq!([count(0), count(9999), count(12_345), count(2_360_000)], ["0", "9999", "12.3k", "2.3M"]);
    }

    #[test]
    fn suggestions_are_what_is_visited_often_and_not_there_yet() {
        let db = Database::open_in_memory().unwrap();
        for (url, visits) in
            [("https://often.test/deep?q=1", 5), ("https://often.test/", 4), ("https://there.test/x", 3), ("https://hidden.test/", 2), ("http://www.once.test:8080/", 1)]
        {
            (0..visits).for_each(|_| db.record_visit(FIRST, url, "").unwrap());
        }
        db.hide_host("hidden.test").unwrap();
        let mut home = store::Home::default();
        home.add(Item::site("https://www.there.test/", ""), 0);
        assert_eq!(suggestions(&db, FIRST, &home), ["https://often.test/", "http://www.once.test:8080/"]);
    }
}
