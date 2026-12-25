//! Weather for the home screen, from Open-Meteo (free, no API key).
//!
//! The only hosts contacted are `geocoding-api.open-meteo.com` and
//! `api.open-meteo.com`, and only while the widget is enabled. The result is
//! cached in `~/.cache/caliburn/weather.json` for 30 minutes, so a new tab never
//! waits for the network.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};

const GEOCODE_URL: &str = "https://geocoding-api.open-meteo.com/v1/search";
const FORECAST_URL: &str = "https://api.open-meteo.com/v1/forecast";
const TIMEOUT: Duration = Duration::from_secs(8);
/// How long a fetched forecast is reused.
pub const CACHE_SECS: i64 = 30 * 60;

/// What the widget shows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Weather {
    pub city: String,
    /// Current, high and low temperatures in °C, rounded.
    pub temp: i32,
    pub high: i32,
    pub low: i32,
    /// The name of a picture in `ui/widgets.slint` (see [`condition`]).
    pub icon: String,
    pub label: String,
    /// How far the city's clocks are ahead of UTC, in seconds.
    #[serde(default)]
    pub offset: i64,
    #[serde(default)]
    pub hours: Vec<Hour>,
    #[serde(default)]
    pub days: Vec<Day>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hour {
    /// When it begins, in seconds since 1970, UTC.
    pub at: i64,
    pub icon: String,
    pub temp: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Day {
    /// Like `2026-12-15`.
    pub date: String,
    pub icon: String,
    pub low: i32,
    pub high: i32,
}

impl Weather {
    /// The hour it is at `now`, and those after it.
    pub fn hours_from(&self, now: i64) -> impl Iterator<Item = &Hour> {
        self.hours.iter().filter(move |hour| hour.at + 3600 > now)
    }
}

/// The cached result and what it was looked up for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cache {
    /// The city as the user typed it.
    pub query: String,
    pub lat: f64,
    pub lon: f64,
    pub fetched_at: i64,
    pub weather: Weather,
}

impl Cache {
    /// Fresh enough to show without a request: same city, under 30 minutes old.
    pub fn is_fresh(&self, city: &str, now: i64) -> bool {
        self.same_city(city) && (0..CACHE_SECS).contains(&(now - self.fetched_at))
    }

    pub fn same_city(&self, city: &str) -> bool {
        self.query.trim().to_lowercase() == city.trim().to_lowercase()
    }
}

pub fn cache_path() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(|| PathBuf::from(".cache")).join("caliburn").join("weather.json")
}

pub fn load_cache() -> Option<Cache> {
    serde_json::from_slice(&std::fs::read(cache_path()).ok()?).ok()
}

pub fn save_cache(cache: &Cache) {
    let path = cache_path();
    let Some(dir) = path.parent() else { return };
    let tmp = path.with_extension("json.tmp");
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        std::fs::write(&tmp, serde_json::to_vec(cache).unwrap_or_default())?;
        std::fs::rename(&tmp, &path)
    };
    if let Err(err) = write() {
        eprintln!("caliburn: could not save the weather cache: {err}");
    }
}

/// Icon id and label for a WMO weather code.
pub fn condition(code: i64, is_day: bool) -> (&'static str, &'static str) {
    let (icon, label) = match code {
        0 => (if is_day { "clear-day" } else { "clear-night" }, "Clear"),
        1 | 2 => (if is_day { "partly-day" } else { "partly-night" }, if code == 1 { "Mostly clear" } else { "Partly cloudy" }),
        3 => ("cloudy", "Cloudy"),
        45 | 48 => ("fog", "Fog"),
        51..=57 => ("drizzle", "Drizzle"),
        61..=67 | 80..=82 => ("rain", "Rain"),
        71..=77 | 85 | 86 => ("snow", "Snow"),
        95..=99 => ("thunder", "Thunderstorm"),
        _ => ("cloudy", "Cloudy"),
    };
    (icon, label)
}

/// `(display name, latitude, longitude)` of the first geocoding result.
pub fn parse_geocode(json: &serde_json::Value) -> Option<(String, f64, f64)> {
    let first = json.get("results")?.as_array()?.first()?;
    Some((first.get("name")?.as_str()?.to_string(), first.get("latitude")?.as_f64()?, first.get("longitude")?.as_f64()?))
}

pub fn parse_forecast(json: &serde_json::Value, city: &str) -> Option<Weather> {
    let current = json.get("current")?;
    let daily = json.get("daily")?;
    let temp = current.get("temperature_2m")?.as_f64()?;
    let code = current.get("weather_code")?.as_i64()?;
    let is_day = current.get("is_day").and_then(|d| d.as_i64()).unwrap_or(1) != 0;
    let high = daily.get("temperature_2m_max")?.as_array()?.first()?.as_f64()?;
    let low = daily.get("temperature_2m_min")?.as_array()?.first()?.as_f64()?;
    let (icon, label) = condition(code, is_day);
    let offset = json.get("utc_offset_seconds").and_then(serde_json::Value::as_i64).unwrap_or(0);
    Some(Weather {
        city: city.to_string(),
        temp: temp.round() as i32,
        high: high.round() as i32,
        low: low.round() as i32,
        icon: icon.into(),
        label: label.into(),
        offset,
        hours: parse_hours(json).unwrap_or_default(),
        days: parse_days(json, offset).unwrap_or_default(),
    })
}

/// The lists that Open-Meteo sends, one entry of each for an hour or a day. A forecast without them is
/// still a forecast.
fn parse_hours(json: &serde_json::Value) -> Option<Vec<Hour>> {
    let hourly = json.get("hourly")?;
    let list = |name: &str| hourly.get(name)?.as_array();
    let (times, temps, codes, light) = (list("time")?, list("temperature_2m")?, list("weather_code")?, list("is_day")?);
    let hours = times.iter().zip(temps).zip(codes.iter().zip(light)).filter_map(|((time, temp), (code, light))| {
        let (icon, _) = condition(code.as_i64()?, light.as_i64()? != 0);
        Some(Hour { at: time.as_i64()?, icon: icon.into(), temp: temp.as_f64()?.round() as i32 })
    });
    Some(hours.collect())
}

fn parse_days(json: &serde_json::Value, offset: i64) -> Option<Vec<Day>> {
    let daily = json.get("daily")?;
    let list = |name: &str| daily.get(name)?.as_array();
    let (times, codes, highs, lows) = (list("time")?, list("weather_code")?, list("temperature_2m_max")?, list("temperature_2m_min")?);
    let days = times.iter().zip(codes).zip(highs.iter().zip(lows)).filter_map(|((time, code), (high, low))| {
        // The moment the day begins there.
        let begins = jiff::Timestamp::from_second(time.as_i64()? + offset).ok()?;
        Some(Day {
            date: begins.strftime("%Y-%m-%d").to_string(),
            icon: condition(code.as_i64()?, true).0.into(),
            low: low.as_f64()?.round() as i32,
            high: high.as_f64()?.round() as i32,
        })
    });
    Some(days.collect())
}

/// Look up `city` (reusing the coordinates in `previous` when it is the same
/// city) and fetch the forecast for the next days.
pub async fn fetch(city: &str, previous: Option<&Cache>) -> Result<Cache> {
    let client = super::plain_client(TIMEOUT)?;
    let (name, lat, lon) = match previous.filter(|c| c.same_city(city)) {
        Some(c) => (c.weather.city.clone(), c.lat, c.lon),
        None => {
            let json: serde_json::Value = client
                .get(GEOCODE_URL)
                .query(&[("name", city), ("count", "1"), ("language", "en"), ("format", "json")])
                .send()
                .await
                .context("could not reach Open-Meteo")?
                .error_for_status()?
                .json()
                .await?;
            parse_geocode(&json).ok_or_else(|| anyhow!("no place named {city:?}"))?
        }
    };
    let json: serde_json::Value = client
        .get(FORECAST_URL)
        .query(&[
            ("latitude", lat.to_string()),
            ("longitude", lon.to_string()),
            ("current", "temperature_2m,weather_code,is_day".into()),
            ("hourly", "temperature_2m,weather_code,is_day".into()),
            ("forecast_hours", "12".into()),
            ("daily", "weather_code,temperature_2m_max,temperature_2m_min".into()),
            ("forecast_days", "5".into()),
            ("timeformat", "unixtime".into()),
            ("timezone", "auto".into()),
        ])
        .send()
        .await
        .context("could not reach Open-Meteo")?
        .error_for_status()?
        .json()
        .await?;
    let weather = parse_forecast(&json, &name).ok_or_else(|| anyhow!("unexpected forecast response"))?;
    Ok(Cache { query: city.trim().to_string(), lat, lon, fetched_at: crate::storage::db::now(), weather })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cache(fetched_at: i64) -> Cache {
        Cache {
            query: "Denizli".into(),
            lat: 37.78,
            lon: 29.09,
            fetched_at,
            weather: Weather {
                city: "Denizli".into(),
                temp: 5,
                high: 10,
                low: 2,
                icon: "cloudy".into(),
                label: "Cloudy".into(),
                offset: 0,
                hours: Vec::new(),
                days: Vec::new(),
            },
        }
    }

    #[test]
    fn open_meteo_responses_parse() {
        let geo = json!({"results": [{"id": 1, "name": "Denizli", "latitude": 37.7765, "longitude": 29.0864, "country": "Turkey"}]});
        assert_eq!(parse_geocode(&geo), Some(("Denizli".into(), 37.7765, 29.0864)));
        assert_eq!(parse_geocode(&json!({"generationtime_ms": 0.2})), None, "no results key = unknown place");
        assert_eq!(parse_geocode(&json!({"results": []})), None);

        let forecast = json!({
            "current": {"time": "2026-12-15T12:00", "temperature_2m": 4.6, "weather_code": 61, "is_day": 1},
            "daily": {"temperature_2m_max": [9.6], "temperature_2m_min": [1.5]}
        });
        let w = parse_forecast(&forecast, "Denizli").unwrap();
        assert_eq!((w.temp, w.high, w.low), (5, 10, 2));
        assert_eq!((w.icon.as_str(), w.label.as_str()), ("rain", "Rain"));
        assert!(parse_forecast(&json!({"current": {}}), "x").is_none());
        let negative = json!({"current": {"temperature_2m": -3.4, "weather_code": 0, "is_day": 0},
                              "daily": {"temperature_2m_max": [-1.0], "temperature_2m_min": [-6.5]}});
        let w = parse_forecast(&negative, "Oslo").unwrap();
        assert_eq!((w.temp, w.high, w.low, w.icon.as_str()), (-3, -1, -7, "clear-night"));
    }

    #[test]
    fn the_next_hours_and_days_are_read() {
        // Midnight of the 15th of December 2026 in a place three hours ahead of UTC.
        let day = 1_797_282_000;
        let forecast = json!({
            "utc_offset_seconds": 10800,
            "current": {"temperature_2m": 4.6, "weather_code": 0, "is_day": 1},
            "hourly": {"time": [day, day + 3600, day + 7200], "temperature_2m": [4.4, 3.5, -0.6], "weather_code": [0, 61, 3], "is_day": [0, 0, 1]},
            "daily": {"time": [day, day + 86400], "weather_code": [3, 71], "temperature_2m_max": [9.6, 1.2], "temperature_2m_min": [1.5, -7.0]}
        });
        let w = parse_forecast(&forecast, "Denizli").unwrap();
        assert_eq!(w.days[0], Day { date: "2026-12-15".into(), icon: "cloudy".into(), low: 2, high: 10 });
        assert_eq!((w.days.len(), w.days[1].date.as_str()), (2, "2026-12-16"));
        let from = |now| w.hours_from(now).map(|hour| (hour.icon.as_str(), hour.temp)).collect::<Vec<_>>();
        assert_eq!(from(day + 60), [("clear-night", 4), ("rain", 4), ("cloudy", -1)]);
        assert_eq!(from(day + 3600), [("rain", 4), ("cloudy", -1)]);
        assert!(from(day + 86400).is_empty());
        // What an older Caliburn stored has neither.
        let old: Weather = serde_json::from_value(json!({"city": "X", "temp": 1, "high": 2, "low": 0, "icon": "fog", "label": "Fog"})).unwrap();
        assert!(old.hours.is_empty() && old.days.is_empty());
    }

    #[test]
    fn wmo_codes_map_to_icons() {
        assert_eq!(condition(0, true).0, "clear-day");
        assert_eq!(condition(2, false).0, "partly-night");
        assert_eq!(condition(3, true).0, "cloudy");
        assert_eq!(condition(45, true).0, "fog");
        assert_eq!(condition(53, true).0, "drizzle");
        assert_eq!(condition(81, true).0, "rain");
        assert_eq!(condition(75, true).0, "snow");
        assert_eq!(condition(96, true).0, "thunder");
        assert_eq!(condition(1234, true).0, "cloudy", "unknown codes fall back");
    }

    #[test]
    fn cache_freshness() {
        let c = cache(1_000);
        assert!(c.is_fresh("Denizli", 1_000 + 29 * 60));
        assert!(!c.is_fresh("Denizli", 1_000 + 31 * 60));
        assert!(c.is_fresh("  denizli ", 1_000 + 60), "the city compares case-insensitively");
        assert!(!c.is_fresh("Izmir", 1_000 + 60), "another city is never fresh");
        assert!(!c.is_fresh("Denizli", 500), "a cache from the future is stale");
    }
}
