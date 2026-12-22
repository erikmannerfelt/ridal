//! Dates and times: the only module that uses the date library (#585).
//!
//! What Ridal reads and writes is decided here and pinned by the tests
//! below, not left to the library's defaults, which differ from one library
//! (and version) to the next. Timestamps in stored documents, NetCDF
//! attributes and the HTTP API are RFC 3339, and dates in sidecars, sources
//! and recipes `YYYY-MM-DD`; a date's text is part of a revision id.
use std::time::SystemTime;

/// A calendar date, without a time zone.
pub type Date = chrono::NaiveDate;

/// An instant, in UTC.
pub type Timestamp = chrono::DateTime<chrono::Utc>;

/// Seconds in a day.
pub const DAY_SECONDS: f64 = 86_400.;

// ---------- Dates ----------

/// A date from its parts, or `None` when there is no such day.
pub fn ymd(year: i32, month: u32, day: u32) -> Option<Date> {
    Date::from_ymd_opt(year, month, day)
}

/// The `day`th day of `year`, from 1.
pub fn year_day(year: i32, day: u32) -> Option<Date> {
    Date::from_yo_opt(year, day)
}

/// The year, month and day of `date`.
pub fn date_parts(date: Date) -> (i32, u32, u32) {
    use chrono::Datelike;
    (date.year(), date.month(), date.day())
}

/// Read a `YYYY-MM-DD` date. Leading zeros may be left out.
pub fn parse_date(text: &str) -> Result<Date, String> {
    Date::parse_from_str(text, "%Y-%m-%d")
        .map_err(|_| format!("{text:?} is not a date written as YYYY-MM-DD"))
}

/// [`parse_date`] for a command line argument, which may have spaces around
/// it.
pub fn parse_date_arg(text: &str) -> Result<Date, String> {
    parse_date(text.trim())
}

/// `date` as `YYYY-MM-DD`.
pub fn format_date(date: Date) -> String {
    date.format("%Y-%m-%d").to_string()
}

/// The date `days` after `date`, or `None` when it is out of range.
pub fn add_days(date: Date, days: i64) -> Option<Date> {
    date.checked_add_signed(chrono::Duration::try_days(days)?)
}

/// How many days `later` is after `earlier`; negative when it is before.
pub fn days_between(earlier: Date, later: Date) -> i64 {
    (later - earlier).num_days()
}

/// A time of day on `date` in UTC, in seconds since the Unix epoch, or `None`
/// when there is no such time.
pub fn utc_seconds(date: Date, hour: u32, minute: u32, second: u32) -> Option<i64> {
    let time = chrono::NaiveTime::from_hms_opt(hour, minute, second)?;
    Some(date.and_time(time).and_utc().timestamp())
}

/// The start of `date` in UTC, in seconds since the Unix epoch.
pub fn midnight_seconds(date: Date) -> f64 {
    date.and_time(chrono::NaiveTime::MIN).and_utc().timestamp() as f64
}

// ---------- Timestamps ----------

/// Now.
pub fn now() -> Timestamp {
    chrono::Utc::now()
}

/// The instant `seconds` after the Unix epoch, or `None` out of range.
pub fn from_unix(seconds: i64) -> Option<Timestamp> {
    Timestamp::from_timestamp(seconds, 0)
}

/// [`from_unix`], in milliseconds.
pub fn from_unix_millis(millis: i64) -> Option<Timestamp> {
    Timestamp::from_timestamp_millis(millis)
}

/// The instant of a file's time.
pub fn from_system_time(time: SystemTime) -> Timestamp {
    time.into()
}

/// Whole seconds since the Unix epoch.
pub fn unix_seconds(at: Timestamp) -> i64 {
    at.timestamp()
}

/// How many seconds `later` is after `earlier`; negative when it is before.
pub fn seconds_between(earlier: Timestamp, later: Timestamp) -> f64 {
    (later - earlier).as_seconds_f64()
}

/// The date of `at` in UTC.
pub fn utc_date(at: Timestamp) -> Date {
    at.date_naive()
}

/// The hour, minute and second of `at` in UTC.
pub fn utc_time_parts(at: Timestamp) -> (u32, u32, u32) {
    use chrono::Timelike;
    (at.hour(), at.minute(), at.second())
}

// ---------- RFC 3339 ----------

/// Read an RFC 3339 timestamp: a whole date and time to the second, with a
/// UTC offset. Other ISO 8601 forms are refused.
///
/// A leap second (`:60`) is read as the second before it; see
/// [`parse_rfc3339_seconds`].
pub fn parse_rfc3339(text: &str) -> Result<Timestamp, String> {
    chrono::DateTime::parse_from_rfc3339(text)
        .map(|at| at.to_utc())
        .map_err(|_| format!("{text:?} is not an RFC 3339 time with a UTC offset"))
}

/// [`parse_rfc3339`] as seconds since the Unix epoch, with the fraction. A
/// leap second is the start of the next minute, so that it stays after the
/// second before it.
pub fn parse_rfc3339_seconds(text: &str) -> Result<f64, String> {
    parse_rfc3339(text).map(seconds)
}

/// Read a date and time without a UTC offset, separated by a `T` or a
/// space, as seconds since the Unix epoch in UTC.
pub fn parse_naive_utc_seconds(text: &str) -> Result<f64, String> {
    ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f"]
        .iter()
        .find_map(|format| chrono::NaiveDateTime::parse_from_str(text, format).ok())
        .map(|naive| seconds(naive.and_utc()))
        .ok_or_else(|| format!("{text:?} is not an ISO 8601 time"))
}

fn seconds(at: Timestamp) -> f64 {
    at.timestamp() as f64 + f64::from(at.timestamp_subsec_nanos()) * 1e-9
}

/// `at` as RFC 3339 with a `+00:00` offset, and 0, 3, 6 or 9 decimals: as
/// few of these as hold it exactly.
pub fn rfc3339(at: Timestamp) -> String {
    at.to_rfc3339()
}

/// [`rfc3339`], with a `Z` for the offset.
pub fn rfc3339_z(at: Timestamp) -> String {
    at.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true)
}

/// `at` as RFC 3339 to the whole second below, with a `Z`.
pub fn rfc3339_z_seconds(at: Timestamp) -> String {
    at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Now, as [`rfc3339`].
pub fn now_rfc3339() -> String {
    rfc3339(now())
}

/// Now as RFC 3339 in the local time zone, with its offset.
pub fn now_local_rfc3339() -> String {
    chrono::Local::now().to_rfc3339()
}

/// Seconds since the Unix epoch as [`rfc3339`]. Before 1970, the fraction
/// is dropped. A time out of range is written as the number it is.
pub fn seconds_to_rfc3339(seconds: f64) -> String {
    let nanos = (seconds.fract() * 1e9) as u32;
    Timestamp::from_timestamp(seconds as i64, nanos).map_or_else(|| seconds.to_string(), rfc3339)
}

/// The `YYYY-MM-DD HH:MM` of an RFC 3339 timestamp, in the time zone it was
/// written in.
pub fn wall_minute(text: &str) -> Option<String> {
    parse_rfc3339(text).ok()?;
    // Valid RFC 3339, so the first 16 characters are the date and time.
    Some(format!("{} {}", text.get(..10)?, text.get(11..16)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    // The expected values here are what Ridal has always read and written.
    // Existing projects, files and revision ids depend on them, so a change
    // of date library has to pass them as they are.

    fn at(seconds: i64, nanos: u32) -> Timestamp {
        Timestamp::from_timestamp(seconds, nanos).unwrap()
    }

    #[test]
    fn timestamps_are_written_as_before() {
        for (seconds, nanos, text) in [
            (0, 0, "1970-01-01T00:00:00"),
            (1_718_706_645, 0, "2024-06-18T10:30:45"),
            (1_718_706_645, 500_000_000, "2024-06-18T10:30:45.500"),
            (1_718_706_645, 120_000, "2024-06-18T10:30:45.000120"),
            (1_718_706_645, 1, "2024-06-18T10:30:45.000000001"),
            (1_718_706_645, 407_887_780, "2024-06-18T10:30:45.407887780"),
            (-1, 500_000_000, "1969-12-31T23:59:59.500"),
            (-62_135_596_801, 0, "0000-12-31T23:59:59"),
        ] {
            let time = at(seconds, nanos);
            assert_eq!(rfc3339(time), format!("{text}+00:00"));
            assert_eq!(rfc3339_z(time), format!("{text}Z"));
            assert_eq!(rfc3339_z_seconds(time), format!("{}Z", &text[..19]));
        }
    }

    #[test]
    fn seconds_are_written_as_before() {
        for (seconds, text) in [
            (1_600_000_000., "2020-09-13T12:26:40+00:00"),
            (1_600_000_000.5, "2020-09-13T12:26:40.500+00:00"),
            (1_600_000_000.25, "2020-09-13T12:26:40.250+00:00"),
            // The fraction of a time before 1970 is dropped.
            (-0.5, "1970-01-01T00:00:00+00:00"),
            (-1.5, "1969-12-31T23:59:59+00:00"),
            (f64::NAN, "1970-01-01T00:00:00+00:00"),
            (1e15, "1000000000000000"),
        ] {
            assert_eq!(seconds_to_rfc3339(seconds), text, "{seconds}");
        }
    }

    #[test]
    fn only_rfc3339_timestamps_are_read() {
        for (text, seconds, precise) in [
            ("2024-06-18T10:30:45Z", 1_718_706_645, 1_718_706_645.),
            ("2024-06-18t10:30:45z", 1_718_706_645, 1_718_706_645.),
            ("2024-06-18 10:30:45Z", 1_718_706_645, 1_718_706_645.),
            ("2024-06-18T10:30:45+02:00", 1_718_699_445, 1_718_699_445.),
            ("2024-06-18T10:30:45-00:00", 1_718_706_645, 1_718_706_645.),
            ("2024-06-18T10:30:45.5Z", 1_718_706_645, 1_718_706_645.5),
            // Decimals past the ninth are cut.
            (
                "2024-06-18T10:30:45.5000000009Z",
                1_718_706_645,
                1_718_706_645.5,
            ),
            // A leap second.
            ("2016-12-31T23:59:60Z", 1_483_228_799, 1_483_228_800.),
            ("2016-12-31T23:59:60.5Z", 1_483_228_799, 1_483_228_800.5),
            ("2017-01-01T01:59:60+02:00", 1_483_228_799, 1_483_228_800.),
        ] {
            assert_eq!(
                unix_seconds(parse_rfc3339(text).unwrap()),
                seconds,
                "{text}"
            );
            assert_eq!(parse_rfc3339_seconds(text).unwrap(), precise, "{text}");
        }
        for text in [
            "",
            "2024-06-18",
            "2024-06-18T10:30:45",
            "2024-06-18T10:30:45+0200",
            "2024-06-18T10:30:45+02",
            "2024-06-18T10:30:45+25:00",
            "2024-06-18T10:30Z",
            "20240618T103045Z",
            "2024-06-18T10:30:45,5Z",
            "2024-06-18T10:30:45.Z",
            "2024-06-18T24:00:00Z",
            "2024-06-18T10:30:61Z",
            "2024-06-18T1:30:45Z",
            "2023-02-29T10:30:45Z",
            "2024-06-18T10:30:45Z[UTC]",
            "2024-06-18T10:30:45+00:00[Europe/Oslo]",
            "+002024-06-18T10:30:45Z",
            " 2024-06-18T10:30:45Z",
            "2024-06-18T10:30:45Z ",
            "2024-06-18T10:30:45é",
        ] {
            assert!(parse_rfc3339(text).is_err(), "{text:?}");
            assert_eq!(wall_minute(text), None, "{text:?}");
        }
    }

    #[test]
    fn times_without_an_offset_are_read_as_utc() {
        for (text, seconds) in [
            ("2024-04-05T10:00:01", 1_712_311_201.),
            ("2024-04-05T10:00:01.25", 1_712_311_201.25),
            ("2024-04-05 10:00:01.5", 1_712_311_201.5),
            ("2024-04-05 10:00:60", 1_712_311_260.),
            ("2024-4-5 1:2:3", 1_712_278_923.),
            ("2024-04-05T10:00:01.2500000009", 1_712_311_201.25),
        ] {
            assert_eq!(parse_naive_utc_seconds(text).unwrap(), seconds, "{text}");
        }
        for text in ["", "2024-04-05", "2024-04-05 10:00", "2024-04-05 10:00:01Z"] {
            assert!(parse_naive_utc_seconds(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn dates_are_read_and_written_as_before() {
        let day = ymd(2024, 4, 5).unwrap();
        assert_eq!(format_date(day), "2024-04-05");
        for text in ["2024-04-05", "2024-4-5", " 2024-04-05"] {
            assert_eq!(parse_date(text).as_ref(), Ok(&day), "{text:?}");
            assert_eq!(parse_date_arg(text).as_ref(), Ok(&day), "{text:?}");
        }
        assert_eq!(parse_date_arg("2024-04-05 "), Ok(day));
        assert_eq!(format_date(parse_date("24-04-05").unwrap()), "0024-04-05");
        for text in [
            "",
            "2024-04-05 ",
            "20240405",
            "2024-04-05T00:00",
            "2024-04-05T10:00:00Z",
            "2024-04-05[u-ca=gregory]",
            "2023-02-29",
            "05/04/2024",
        ] {
            assert!(parse_date(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn calendar_arithmetic() {
        let day = ymd(2005, 9, 4).unwrap();
        assert_eq!(add_days(day, 7168), ymd(2025, 4, 20));
        assert_eq!(add_days(day, -4), ymd(2005, 8, 31));
        assert_eq!(add_days(day, i64::MAX), None);
        assert_eq!(days_between(day, ymd(2025, 4, 20).unwrap()), 7168);
        assert_eq!(days_between(ymd(2025, 4, 20).unwrap(), day), -7168);
        assert_eq!(year_day(2024, 60), ymd(2024, 2, 29));
        assert_eq!(year_day(2023, 366), None);
        assert_eq!(year_day(2023, 0), None);
        assert_eq!(date_parts(day), (2005, 9, 4));
        assert_eq!(midnight_seconds(ymd(2024, 4, 5).unwrap()), 1_712_275_200.);
        let day = ymd(2024, 4, 5).unwrap();
        assert_eq!(utc_seconds(day, 10, 0, 1), Some(1_712_311_201));
        for (hour, minute, second) in [(24, 0, 0), (0, 60, 0), (0, 0, 60), (u32::MAX, 0, 0)] {
            assert_eq!(utc_seconds(day, hour, minute, second), None);
        }
        // Numbers out of a file, which can be anything.
        for (year, month, day) in [(2024, 13, 1), (2024, 0, 1), (2024, 257, 1), (2024, 1, 258)] {
            assert_eq!(ymd(year, month, day), None);
        }
        assert_eq!(ymd(i32::MAX, 1, 1), None);
    }

    #[test]
    fn instants() {
        let time = at(1_718_706_645, 0);
        assert_eq!(from_unix(1_718_706_645), Some(time));
        assert_eq!(from_unix(i64::MAX), None);
        assert_eq!(from_unix_millis(1_718_706_645_000), Some(time));
        assert_eq!(from_unix_millis(-1), Some(at(-1, 999_000_000)));
        assert_eq!(from_unix_millis(i64::MAX), None);
        assert_eq!(utc_date(time), ymd(2024, 6, 18).unwrap());
        assert_eq!(utc_time_parts(time), (10, 30, 45));
        assert_eq!(seconds_between(time, at(1_718_706_647, 500_000_000)), 2.5);
        assert_eq!(seconds_between(at(1_718_706_647, 0), time), -2.);
        let file_time = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_718_706_645);
        assert_eq!(from_system_time(file_time), time);
    }

    #[test]
    fn the_wall_time_is_the_written_one() {
        for (text, shown) in [
            ("2024-06-18T10:30:45.407887786+02:00", "2024-06-18 10:30"),
            ("2024-06-18T00:30:45+02:00", "2024-06-18 00:30"),
            ("2024-06-18 10:30:45Z", "2024-06-18 10:30"),
        ] {
            assert_eq!(wall_minute(text).as_deref(), Some(shown));
        }
    }

    #[test]
    fn now_is_written_with_its_offset() {
        let before = now();
        let utc = now_rfc3339();
        assert!(utc.ends_with("+00:00"), "{utc}");
        // Local time, so only its instant and form are known.
        let local = now_local_rfc3339();
        for text in [&utc, &local] {
            let age = seconds_between(before, parse_rfc3339(text).unwrap());
            assert!((0. ..60.).contains(&age), "{text}");
        }
        assert!(!local.ends_with('Z'), "{local}");
    }
}
