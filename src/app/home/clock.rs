//! The time here and elsewhere, and the days of a month.

use std::sync::LazyLock;

use jiff::ZonedDateTime;
use jiff::civil::{Date, Weekday};

/// How many cities the wide clock shows.
pub const CITIES: usize = 4;
const USUAL: [&str; 4] = ["London", "New York", "Tokyo", "Sydney"];

/// Large cities that share the zone of another one.
const ELSEWHERE: [(&str, &str); 42] = [
    ("Abu Dhabi", "Asia/Dubai"),
    ("Atlanta", "America/New_York"),
    ("Austin", "America/Chicago"),
    ("Bali", "Asia/Makassar"),
    ("Bandung", "Asia/Jakarta"),
    ("Bangalore", "Asia/Kolkata"),
    ("Barcelona", "Europe/Madrid"),
    ("Beijing", "Asia/Shanghai"),
    ("Boston", "America/New_York"),
    ("Cape Town", "Africa/Johannesburg"),
    ("Chennai", "Asia/Kolkata"),
    ("Cologne", "Europe/Berlin"),
    ("Dallas", "America/Chicago"),
    ("Delhi", "Asia/Kolkata"),
    ("Denpasar", "Asia/Makassar"),
    ("Edinburgh", "Europe/London"),
    ("Frankfurt", "Europe/Berlin"),
    ("Geneva", "Europe/Zurich"),
    ("Hamburg", "Europe/Berlin"),
    ("Hanoi", "Asia/Ho_Chi_Minh"),
    ("Houston", "America/Chicago"),
    ("Islamabad", "Asia/Karachi"),
    ("Kyoto", "Asia/Tokyo"),
    ("Las Vegas", "America/Los_Angeles"),
    ("Medan", "Asia/Jakarta"),
    ("Miami", "America/New_York"),
    ("Milan", "Europe/Rome"),
    ("Montreal", "America/Toronto"),
    ("Mumbai", "Asia/Kolkata"),
    ("Munich", "Europe/Berlin"),
    ("New Delhi", "Asia/Kolkata"),
    ("Osaka", "Asia/Tokyo"),
    ("Philadelphia", "America/New_York"),
    ("Rio de Janeiro", "America/Sao_Paulo"),
    ("San Diego", "America/Los_Angeles"),
    ("San Francisco", "America/Los_Angeles"),
    ("Seattle", "America/Los_Angeles"),
    ("St Petersburg", "Europe/Moscow"),
    ("Surabaya", "Asia/Jakarta"),
    ("Tel Aviv", "Asia/Jerusalem"),
    ("Washington", "America/New_York"),
    ("Yogyakarta", "Asia/Jakarta"),
];

/// The names of all zones this computer knows.
static ZONES: LazyLock<Vec<String>> = LazyLock::new(|| jiff::tz::db().available().map(|name| name.as_str().to_string()).collect());

/// `America/New_York` is New York.
pub fn city_of(zone: &str) -> String {
    zone.rsplit('/').next().unwrap_or(zone).replace('_', " ")
}

/// The time zone of a city, and how the city is written.
pub fn zone_of(city: &str) -> Option<(String, String)> {
    let city = city.split_whitespace().collect::<Vec<_>>().join(" ");
    let is_it = |name: &str| name.eq_ignore_ascii_case(&city);
    if let Some((name, zone)) = ELSEWHERE.iter().find(|(name, _)| is_it(name)) {
        return Some((name.to_string(), zone.to_string()));
    }
    // `Etc/GMT+5` and names without a continent are no cities.
    let zone = ZONES.iter().find(|zone| zone.contains('/') && !zone.starts_with("Etc/") && is_it(&city_of(zone)))?;
    Some((city_of(zone), zone.clone()))
}

/// The cities as they were typed, with commas between them. The second part is what nobody knows.
pub fn cities(text: &str) -> (Vec<(String, String)>, Vec<String>) {
    let (mut found, mut unknown) = (Vec::new(), Vec::new());
    for city in text.split([',', ';', '\n']).map(str::trim).filter(|city| !city.is_empty()) {
        match zone_of(city) {
            Some(city) if !found.contains(&city) => found.push(city),
            Some(_) => {}
            None => unknown.push(city.to_string()),
        }
    }
    found.truncate(CITIES);
    (found, unknown)
}

/// The place this computer is set to, and well-known ones far from each other.
pub fn usual_cities(here: Option<&str>) -> Vec<(String, String)> {
    let here = here.filter(|zone| zone.contains('/') && !zone.starts_with("Etc/")).map(|zone| (city_of(zone), zone.to_string()));
    let others = USUAL.iter().filter_map(|city| zone_of(city)).filter(|(_, zone)| here.as_ref().is_none_or(|(_, here)| here != zone));
    here.iter().cloned().chain(others).take(CITIES).collect()
}

/// 15:04, or 3:04 PM.
pub fn time(hour: i8, minute: i8, half_days: bool) -> String {
    if half_days { format!("{}:{minute:02} {}", (hour + 11) % 12 + 1, half(hour)) } else { format!("{hour}:{minute:02}") }
}

/// 15:00, or 3 PM.
pub fn hour(hour: i8, half_days: bool) -> String {
    if half_days { format!("{} {}", (hour + 11) % 12 + 1, half(hour)) } else { format!("{hour:02}:00") }
}

fn half(hour: i8) -> &'static str {
    if hour < 12 { "AM" } else { "PM" }
}

/// Where the hands are, as parts of a full turn.
pub fn hands(hour: i8, minute: i8) -> (f32, f32) {
    let minute = f32::from(minute) / 60.0;
    ((f32::from(hour % 12) + minute) / 12.0, minute)
}

pub fn is_night(hour: i8) -> bool {
    !(6..18).contains(&hour)
}

/// How a city's time differs from here: `+7 h`, `Tomorrow +9 h`.
pub fn difference(here: &ZonedDateTime, there: &ZonedDateTime) -> String {
    let seconds = there.offset().seconds() - here.offset().seconds();
    let day = match there.date().cmp(&here.date()) {
        std::cmp::Ordering::Less => "Yesterday ",
        std::cmp::Ordering::Equal => "",
        std::cmp::Ordering::Greater => "Tomorrow ",
    };
    if seconds == 0 {
        return "Today".into();
    }
    let (sign, minutes) = (if seconds < 0 { '−' } else { '+' }, seconds.abs() / 60);
    let part = if minutes % 60 == 0 { String::new() } else { format!(":{:02}", minutes % 60) };
    format!("{day}{sign}{}{part} h", minutes / 60)
}

/// One field of a month's sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Day {
    /// 0 before the first and after the last day.
    pub number: i8,
    pub today: bool,
    pub weekend: bool,
}

/// The first day of the month that is `by` months from today's.
pub fn month_from(today: Date, by: i32) -> Option<Date> {
    let months = i32::from(today.year()) * 12 + i32::from(today.month()) - 1 + by;
    Date::new(i16::try_from(months.div_euclid(12)).ok()?, months.rem_euclid(12) as i8 + 1, 1).ok()
}

/// The weeks of a month, each beginning with `first`, counted from Monday as 0.
pub fn month(shown: Date, today: Date, first: i8) -> Vec<Day> {
    let before = (shown.first_of_month().weekday().to_monday_zero_offset() - first).rem_euclid(7);
    let fields = (before + shown.days_in_month() + 6) / 7 * 7;
    (0..fields)
        .map(|field| {
            let number = field - before + 1;
            let there = (1..=shown.days_in_month()).contains(&number);
            Day {
                number: if there { number } else { 0 },
                today: there && (shown.year(), shown.month(), number) == (today.year(), today.month(), today.day()),
                weekend: (first + field) % 7 > 4,
            }
        })
        .collect()
}

pub fn weekday_name(day: Weekday) -> &'static str {
    ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"][day.to_monday_zero_offset() as usize]
}

pub fn month_name(date: Date) -> &'static str {
    const NAMES: [&str; 12] =
        ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    NAMES[date.month() as usize - 1]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_is_written_as_people_do() {
        assert_eq!([time(0, 5, false), time(15, 4, false)], ["0:05", "15:04"]);
        assert_eq!([time(0, 5, true), time(12, 0, true), time(15, 4, true)], ["12:05 AM", "12:00 PM", "3:04 PM"]);
        assert_eq!([hour(0, true), hour(13, true), hour(9, false)], ["12 AM", "1 PM", "09:00"]);
        assert_eq!(hands(15, 0), (0.25, 0.0));
        assert_eq!(hands(6, 30), (6.5 / 12.0, 0.5));
        assert!(is_night(5) && !is_night(6) && !is_night(17) && is_night(18));
    }

    #[test]
    fn cities_are_found_by_their_name() {
        assert_eq!(zone_of(" new  york "), Some(("New York".into(), "America/New_York".into())));
        assert_eq!(zone_of("Bandung"), Some(("Bandung".into(), "Asia/Jakarta".into())));
        assert_eq!((zone_of("Atlantis"), zone_of("GMT+5"), zone_of("")), (None, None, None));
        let (found, unknown) = cities("Tokyo, tokyo; Paris,,Atlantis, Berlin, Rome, Cairo");
        assert_eq!(found.iter().map(|(city, _)| city.as_str()).collect::<Vec<_>>(), ["Tokyo", "Paris", "Berlin", "Rome"]);
        assert_eq!(unknown, ["Atlantis"]);
        for (city, zone) in ELSEWHERE {
            assert!(jiff::tz::db().get(zone).is_ok(), "{city} in {zone}");
        }
    }

    #[test]
    fn the_wide_clock_begins_here() {
        let names = |here| usual_cities(here).into_iter().map(|(city, _)| city).collect::<Vec<_>>();
        assert_eq!(names(Some("Asia/Jakarta")), ["Jakarta", "London", "New York", "Tokyo"]);
        assert_eq!(names(Some("Europe/London")), ["London", "New York", "Tokyo", "Sydney"]);
        assert_eq!(names(None).len(), CITIES);
    }

    #[test]
    fn a_difference_says_the_day_too() {
        let here = jiff::civil::date(2026, 12, 15).at(20, 0, 0, 0).in_tz("Asia/Jakarta").unwrap();
        let there = |zone: &str| difference(&here, &here.in_tz(zone).unwrap());
        assert_eq!(there("Asia/Jakarta"), "Today");
        assert_eq!(there("Europe/London"), "−7 h");
        assert_eq!(there("Asia/Kolkata"), "−1:30 h");
        assert_eq!(there("Pacific/Auckland"), "Tomorrow +6 h");
        let morning = jiff::civil::date(2026, 12, 15).at(6, 0, 0, 0).in_tz("Asia/Jakarta").unwrap();
        assert_eq!(difference(&morning, &morning.in_tz("America/New_York").unwrap()), "Yesterday −12 h");
    }

    #[test]
    fn a_month_is_laid_out_in_weeks() {
        let today = jiff::civil::date(2026, 12, 15);
        let days = month(today.first_of_month(), today, 0);
        // The 1st of December 2026 is a Tuesday.
        assert_eq!((days.len(), days[0].number, days[1].number, days[31].number), (35, 0, 1, 31));
        assert_eq!(days.iter().filter(|day| day.today).map(|day| day.number).collect::<Vec<_>>(), [15]);
        assert!(days[5].weekend && days[6].weekend && !days[7].weekend);
        let american = month(today.first_of_month(), today, 6);
        assert_eq!((american[2].number, american[0].weekend, american[1].weekend), (1, true, false));
        // Another month has no today, and February 2027 fits four weeks exactly.
        let february = month(month_from(today, 2).unwrap(), today, 0);
        assert_eq!(february.len(), 28);
        assert!(february.iter().all(|day| day.number > 0 && !day.today));
        assert_eq!(month_from(today, 1), Some(jiff::civil::date(2027, 1, 1)));
        assert_eq!(month_from(today, -12), Some(jiff::civil::date(2025, 12, 1)));
        assert_eq!(month_from(today, i32::MAX / 2), None);
    }
}
