//! Dates and times: the only module that uses the date library (#585).
//!
//! What Ridal reads and writes is decided here and pinned by the tests
//! below, not left to the library's defaults, which differ from one library
//! (and version) to the next. Timestamps in stored documents, NetCDF
//! attributes and the HTTP API are RFC 3339, and dates in sidecars, sources
//! and recipes `YYYY-MM-DD`; a date's text is part of a revision id.
use std::time::SystemTime;

use jiff::tz::Offset;

/// A calendar date, without a time zone.
pub type Date = jiff::civil::Date;

/// An instant, in UTC.
pub type Timestamp = jiff::Timestamp;

/// Seconds in a day.
pub const DAY_SECONDS: f64 = 86_400.;

const UNIX_DAY: Date = Date::constant(1970, 1, 1);

// ---------- Dates ----------

/// A date from its parts, or `None` when there is no such day.
pub fn ymd(year: i32, month: u32, day: u32) -> Option<Date> {
    // Checked, since the parts can be any numbers out of a file.
    Date::new(
        year.try_into().ok()?,
        month.try_into().ok()?,
        day.try_into().ok()?,
    )
    .ok()
}

/// The `day`th day of `year`, from 1.
pub fn year_day(year: i32, day: u32) -> Option<Date> {
    add_days(ymd(year, 1, 1)?, i64::from(day) - 1).filter(|date| i32::from(date.year()) == year)
}

/// The year, month and day of `date`.
pub fn date_parts(date: Date) -> (i32, u32, u32) {
    // A month and a day are never negative.
    (date.year().into(), date.month() as u32, date.day() as u32)
}

/// Read a `YYYY-MM-DD` date. Leading zeros may be left out.
pub fn parse_date(text: &str) -> Result<Date, String> {
    // Not `str::parse`, which also takes `20240405` and a date with a time.
    Date::strptime("%Y-%m-%d", text)
        .map_err(|_| format!("{text:?} is not a date written as YYYY-MM-DD"))
}

/// [`parse_date`] for a command line argument, which may have spaces around
/// it.
pub fn parse_date_arg(text: &str) -> Result<Date, String> {
    parse_date(text.trim())
}

/// `date` as `YYYY-MM-DD`.
pub fn format_date(date: Date) -> String {
    let (year, month, day) = date_parts(date);
    let sign = if year < 0 { "-" } else { "" };
    format!("{sign}{:04}-{month:02}-{day:02}", year.abs())
}

/// The date `days` after `date`, or `None` when it is out of range.
pub fn add_days(date: Date, days: i64) -> Option<Date> {
    let days = jiff::Span::new().try_days(days).ok()?;
    date.checked_add(days).ok()
}

/// How many days `later` is after `earlier`; negative when it is before.
pub fn days_between(earlier: Date, later: Date) -> i64 {
    later.duration_since(earlier).as_hours() / 24
}

/// A time of day on `date` in UTC, in seconds since the Unix epoch, or `None`
/// when there is no such time.
pub fn utc_seconds(date: Date, hour: u32, minute: u32, second: u32) -> Option<i64> {
    let time = hour < 24 && minute < 60 && second < 60;
    time.then(|| {
        days_between(UNIX_DAY, date) * 86_400
            + i64::from(hour) * 3600
            + i64::from(minute) * 60
            + i64::from(second)
    })
}

/// The start of `date` in UTC, in seconds since the Unix epoch.
pub fn midnight_seconds(date: Date) -> f64 {
    days_between(UNIX_DAY, date) as f64 * DAY_SECONDS
}

// ---------- Timestamps ----------

/// Now.
pub fn now() -> Timestamp {
    Timestamp::now()
}

/// The instant `seconds` after the Unix epoch, or `None` out of range, which
/// ends with the year 9999.
pub fn from_unix(seconds: i64) -> Option<Timestamp> {
    Timestamp::from_second(seconds).ok()
}

/// [`from_unix`], in milliseconds.
pub fn from_unix_millis(millis: i64) -> Option<Timestamp> {
    Timestamp::from_millisecond(millis).ok()
}

/// The instant of a file's time. One out of range is the nearest in it.
pub fn from_system_time(time: SystemTime) -> Timestamp {
    Timestamp::try_from(time).unwrap_or(if time < SystemTime::UNIX_EPOCH {
        Timestamp::MIN
    } else {
        Timestamp::MAX
    })
}

/// Whole seconds since the Unix epoch, rounded down.
pub fn unix_seconds(at: Timestamp) -> i64 {
    // The library rounds towards the epoch, with a negative fraction.
    at.as_second() - i64::from(at.subsec_nanosecond() < 0)
}

/// How many seconds `later` is after `earlier`; negative when it is before.
pub fn seconds_between(earlier: Timestamp, later: Timestamp) -> f64 {
    later.duration_since(earlier).as_secs_f64()
}

/// The date of `at` in UTC.
pub fn utc_date(at: Timestamp) -> Date {
    Offset::UTC.to_datetime(at).date()
}

/// The hour, minute and second of `at` in UTC.
pub fn utc_time_parts(at: Timestamp) -> (u32, u32, u32) {
    let time = Offset::UTC.to_datetime(at);
    // None of them is ever negative.
    (
        time.hour() as u32,
        time.minute() as u32,
        time.second() as u32,
    )
}

// ---------- RFC 3339 ----------

/// Read an RFC 3339 timestamp: a whole date and time to the second, with a
/// UTC offset. Other ISO 8601 forms are refused.
///
/// A leap second (`:60`) is read as the second before it; see
/// [`parse_rfc3339_seconds`].
pub fn parse_rfc3339(text: &str) -> Result<Timestamp, String> {
    read_rfc3339(text)
        .and_then(|read| Timestamp::new(read.seconds, read.nanos).ok())
        .ok_or_else(|| not_rfc3339(text))
}

/// [`parse_rfc3339`] as seconds since the Unix epoch, with the fraction. A
/// leap second is the start of the next minute, so that it stays after the
/// second before it.
pub fn parse_rfc3339_seconds(text: &str) -> Result<f64, String> {
    let read = read_rfc3339(text).ok_or_else(|| not_rfc3339(text))?;
    Ok((read.seconds + i64::from(read.leap)) as f64 + f64::from(read.nanos) * 1e-9)
}

fn not_rfc3339(text: &str) -> String {
    format!("{text:?} is not an RFC 3339 time with a UTC offset")
}

struct Rfc3339 {
    /// Since the Unix epoch. For a leap second, those of the second before.
    seconds: i64,
    nanos: i32,
    leap: bool,
}

/// `text` as RFC 3339, field by field. Not the library's own parser, which
/// takes more of ISO 8601 than has ever been accepted here (`20240618T10Z`,
/// `+02`, `[Europe/Oslo]`) and does not tell a leap second.
fn read_rfc3339(text: &str) -> Option<Rfc3339> {
    let bytes = text.as_bytes();
    let number = |from: usize, digits: usize| -> Option<u32> {
        let field = bytes.get(from..from + digits)?;
        field.iter().try_fold(0, |n, b| {
            b.is_ascii_digit().then(|| n * 10 + u32::from(b - b'0'))
        })
    };
    let separators = [(4, "-"), (7, "-"), (10, "Tt "), (13, ":"), (16, ":")];
    if !separators
        .iter()
        .all(|(at, any)| bytes.get(*at).is_some_and(|b| any.as_bytes().contains(b)))
    {
        return None;
    }
    let date = ymd(number(0, 4)? as i32, number(5, 2)?, number(8, 2)?)?;
    let second = number(17, 2)?;
    let leap = second == 60;
    let local = utc_seconds(
        date,
        number(11, 2)?,
        number(14, 2)?,
        second - u32::from(leap),
    )?;

    let mut rest = &bytes[19..];
    let mut nanos = 0;
    if let Some(decimals) = rest.strip_prefix(b".") {
        let count = decimals.iter().take_while(|b| b.is_ascii_digit()).count();
        if count == 0 {
            return None;
        }
        nanos = first_nine_decimals(&decimals[..count]);
        rest = &decimals[count..];
    }
    let from = text.len() - rest.len();
    let offset = match rest {
        [b'Z' | b'z'] => 0,
        [sign @ (b'+' | b'-'), _, _, b':', _, _] => {
            let (hours, minutes) = (number(from + 1, 2)?, number(from + 4, 2)?);
            if hours > 23 || minutes > 59 {
                return None;
            }
            let offset = i64::from(hours * 3600 + minutes * 60);
            if *sign == b'-' {
                -offset
            } else {
                offset
            }
        }
        _ => return None,
    };
    Some(Rfc3339 {
        seconds: local - offset,
        nanos,
        leap,
    })
}

/// The nanoseconds that the ASCII digits after a decimal point stand for.
/// Those past the ninth are cut.
fn first_nine_decimals(digits: &[u8]) -> i32 {
    (0..9).fold(0, |n, i| {
        n * 10 + i32::from(digits.get(i).map_or(0, |b| b - b'0'))
    })
}

/// Read a date and time without a UTC offset, separated by a `T` or a
/// space, as seconds since the Unix epoch in UTC.
pub fn parse_naive_utc_seconds(text: &str) -> Result<f64, String> {
    read_naive(text).ok_or_else(|| format!("{text:?} is not an ISO 8601 time"))
}

fn read_naive(text: &str) -> Option<f64> {
    let (whole, nanos) = match text.split_once('.') {
        None => (text, 0),
        Some((whole, decimals)) => {
            if decimals.is_empty() || !decimals.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            (whole, first_nine_decimals(decimals.as_bytes()))
        }
    };
    let time = ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M:%S"]
        .iter()
        .find_map(|format| jiff::civil::DateTime::strptime(format, whole).ok())?;
    let seconds = Offset::UTC.to_timestamp(time).ok()?.as_second();
    // Read as the second before it, as in `parse_rfc3339_seconds`.
    let leap = whole.ends_with(":60");
    Some((seconds + i64::from(leap)) as f64 + f64::from(nanos) * 1e-9)
}

/// The date and time of `at` in UTC to the whole second below, without an
/// offset.
fn date_and_time(at: Timestamp) -> String {
    let (hour, minute, second) = utc_time_parts(at);
    let date = format_date(utc_date(at));
    format!("{date}T{hour:02}:{minute:02}:{second:02}")
}

/// The decimals of a second in `at`, with their point: none, 3, 6 or 9, as
/// few of these as hold it exactly.
fn decimals(at: Timestamp) -> String {
    let nanos = Offset::UTC.to_datetime(at).subsec_nanosecond();
    match nanos {
        0 => String::new(),
        n if n % 1_000_000 == 0 => format!(".{:03}", n / 1_000_000),
        n if n % 1000 == 0 => format!(".{:06}", n / 1000),
        n => format!(".{n:09}"),
    }
}

/// `at` as RFC 3339 with a `+00:00` offset, and 0, 3, 6 or 9 decimals: as
/// few of these as hold it exactly.
pub fn rfc3339(at: Timestamp) -> String {
    format!("{}{}+00:00", date_and_time(at), decimals(at))
}

/// [`rfc3339`], with a `Z` for the offset.
pub fn rfc3339_z(at: Timestamp) -> String {
    format!("{}{}Z", date_and_time(at), decimals(at))
}

/// `at` as RFC 3339 to the whole second below, with a `Z`.
pub fn rfc3339_z_seconds(at: Timestamp) -> String {
    format!("{}Z", date_and_time(at))
}

/// Now, as [`rfc3339`].
pub fn now_rfc3339() -> String {
    rfc3339(now())
}

/// Now as RFC 3339 in the local time zone, with its offset.
pub fn now_local_rfc3339() -> String {
    let at = now();
    local_rfc3339(at, jiff::tz::TimeZone::system().to_offset(at))
}

/// `at` as RFC 3339 with `offset`, to the whole minute, and decimals as
/// [`rfc3339`].
fn local_rfc3339(at: Timestamp, offset: Offset) -> String {
    let minutes = offset.seconds() / 60;
    let sign = if minutes < 0 { '-' } else { '+' };
    let time = offset.to_datetime(at);
    let (hour, minute, second) = (time.hour(), time.minute(), time.second());
    format!(
        "{}T{hour:02}:{minute:02}:{second:02}{}{sign}{:02}:{:02}",
        format_date(time.date()),
        decimals(at),
        minutes.abs() / 60,
        minutes.abs() % 60,
    )
}

/// Seconds since the Unix epoch as [`rfc3339`]. Before 1970, the fraction
/// is dropped. A time out of range, after the year 9999, is written as the
/// number it is.
pub fn seconds_to_rfc3339(seconds: f64) -> String {
    let nanos = (seconds.fract().max(0.) * 1e9) as i32;
    Timestamp::new(seconds as i64, nanos).map_or_else(|_| seconds.to_string(), rfc3339)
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
        Timestamp::from_second(seconds)
            .and_then(|at| at.checked_add(jiff::SignedDuration::from_nanos(nanos.into())))
            .unwrap()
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
            // Before 1970, whole seconds are still those below.
            ("1969-12-31T23:59:58.5Z", -2, -1.5),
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

    #[test]
    fn a_time_after_the_year_9999_is_a_number() {
        // Milliseconds read as seconds, such as from a damaged file.
        assert_eq!(seconds_to_rfc3339(1_718_706_645_000.), "1718706645000");
        assert_eq!(from_unix(1_718_706_645_000), None);
    }

    #[test]
    fn local_times_carry_their_offset() {
        let time = at(1_718_706_645, 500_000_000);
        for (seconds, text) in [
            (0, "2024-06-18T10:30:45.500+00:00"),
            (7200, "2024-06-18T12:30:45.500+02:00"),
            (-12_600, "2024-06-18T07:00:45.500-03:30"),
            (50_400, "2024-06-19T00:30:45.500+14:00"),
        ] {
            let offset = Offset::from_seconds(seconds).unwrap();
            assert_eq!(local_rfc3339(time, offset), text);
        }
    }
}
