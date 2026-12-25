//! What is written differently where the user lives. Caliburn speaks English only, but the time, the
//! week and the temperature are those of the region the system is set to.

/// `id_ID.UTF-8` is in `ID`; `C.UTF-8` is nowhere.
fn region_of(locale: &str) -> Option<String> {
    let region = locale.split(['.', '@']).next()?.split_once('_')?.1;
    (region.len() == 2 && region.bytes().all(|b| b.is_ascii_uppercase())).then(|| region.to_string())
}

/// The region for `kind`, like `LC_TIME`.
fn region(kind: &str) -> Option<String> {
    ["LC_ALL", kind, "LANG"].iter().find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty())).and_then(|locale| region_of(&locale))
}

fn is_one_of(region: Option<String>, regions: &str) -> bool {
    region.is_some_and(|region| regions.split(' ').any(|one| one == region))
}

/// 3 PM instead of 15:00.
pub fn half_days() -> bool {
    is_one_of(region("LC_TIME"), "AU BD CA CO EG IN JO KR MX MY NZ PH PK SA US")
}

/// The first day of the week, counted from Monday as 0.
pub fn first_weekday() -> i8 {
    first_weekday_in(region("LC_TIME"))
}

fn first_weekday_in(region: Option<String>) -> i8 {
    const SUNDAY: &str = "AR AU BD BR BW BZ CA CN CO DO GT HK HN ID IL IN JM JP KE KR MM MO MT MX MZ NI NP PA PE PH PK PR PT PY SA SG SV TH TT TW US VE YE ZA ZW";
    if is_one_of(region.clone(), SUNDAY) {
        6
    } else if is_one_of(region, "AE AF BH DJ DZ EG IQ IR JO KW LY OM QA SD SY") {
        5
    } else {
        0
    }
}

pub fn fahrenheit() -> bool {
    is_one_of(region("LC_MEASUREMENT"), "BS BZ KY LR PR PW US")
}

#[cfg(test)]
#[test]
fn a_locale_names_its_region() {
    assert_eq!(region_of("id_ID.UTF-8").as_deref(), Some("ID"));
    assert_eq!(region_of("sr_RS@latin").as_deref(), Some("RS"));
    for nowhere in ["C.UTF-8", "POSIX", "en", "", "eo_001"] {
        assert_eq!(region_of(nowhere), None, "{nowhere}");
    }
    let first = |region: &str| first_weekday_in(Some(region.into()));
    assert_eq!((first("DE"), first("ID"), first("US"), first("EG"), first_weekday_in(None)), (0, 6, 6, 5, 0));
}
