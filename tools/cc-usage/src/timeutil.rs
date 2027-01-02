//! Small, allocation-free time helpers. Parsing ISO-8601 by hand is far faster
//! than going through a date-time library, which matters when scanning hundreds of MB.
//!
//! The only thing asked of jiff is the system time zone's UTC offset at an instant; the calendar
//! arithmetic and the formatting are done here.

use jiff::{Timestamp, tz::TimeZone};
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

/// Days since 1970-01-01 for a proleptic Gregorian date.
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (i64::from(m) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "doy-in-month is 1..=31 and the month 1..=12 by construction of the algorithm"
)]
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 0 = Sunday .. 6 = Saturday, for a day number since the epoch.
#[expect(clippy::cast_possible_truncation, reason = "rem_euclid(7) is 0..=6")]
pub fn weekday(day: i64) -> u32 {
    (day + 4).rem_euclid(7) as u32
}

/// Parse `YYYY-MM-DDTHH:MM:SS[.fff](Z|±HH:MM)` into epoch seconds (UTC).
pub fn parse_iso(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b' ') {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        let mut n = 0i64;
        for &c in &b[r] {
            if !c.is_ascii_digit() {
                return None;
            }
            n = n * 10 + i64::from(c - b'0');
        }
        Some(n)
    };
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, se) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 60 {
        return None;
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "mo is checked to 1..=12 and d to 1..=31 just above"
    )]
    let mut ts = days_from_civil(y, mo as u32, d as u32) * 86_400 + h * 3600 + mi * 60 + se;
    // Skip fractional seconds, then apply an explicit offset if present.
    let mut i = 19;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i + 5 < b.len() && (b[i] == b'+' || b[i] == b'-') {
        let sign = if b[i] == b'+' { 1 } else { -1 };
        let digits = [b[i + 1], b[i + 2], b[i + 4], b[i + 5]];
        if b[i + 3] != b':' || !digits.iter().all(u8::is_ascii_digit) {
            return None;
        }
        let oh = i64::from(digits[0] - b'0') * 10 + i64::from(digits[1] - b'0');
        let om = i64::from(digits[2] - b'0') * 10 + i64::from(digits[3] - b'0');
        if oh > 23 || om > 59 {
            return None;
        }
        ts -= sign * (oh * 3600 + om * 60);
    }
    Some(ts)
}

/// Now, in epoch seconds (UTC).
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

/// The system time zone: `$TZ` if it is set and names a zone, else the zone `/etc/localtime` points
/// at, else UTC. jiff caches the answer for a few minutes, so this is cheap to call per frame.
fn system_zone() -> TimeZone {
    // A `$TZ` that names no zone is an error to jiff; ignore the variable then, as libc does.
    TimeZone::try_system()
        .or_else(|_| TimeZone::try_system_with_tz_env(None))
        .unwrap_or(TimeZone::UTC)
}

/// Seconds east of UTC in `tz` at `ts`, or `None` for an instant jiff cannot represent.
fn offset_in(tz: &TimeZone, ts: i64) -> Option<i64> {
    let t = Timestamp::from_second(ts).ok()?;
    Some(i64::from(tz.to_offset(t).seconds()))
}

/// Converts UTC timestamps to local calendar days, memoising the UTC offset
/// per 15-minute bucket so a million conversions cost a handful of lookups.
pub struct LocalDays {
    tz: TimeZone,
    memo: HashMap<i64, i64>,
}

impl Default for LocalDays {
    /// In the system time zone.
    fn default() -> Self {
        Self::in_zone(system_zone())
    }
}

impl LocalDays {
    fn in_zone(tz: TimeZone) -> Self {
        Self {
            tz,
            memo: HashMap::new(),
        }
    }

    pub fn offset_secs(&mut self, ts: i64) -> i64 {
        let tz = &self.tz;
        *self
            .memo
            .entry(ts.div_euclid(900))
            .or_insert_with(|| offset_in(tz, ts).unwrap_or(0))
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "timestamps come from 4-digit-year ISO strings or the clock, so the day number is within about +-3.7 million"
    )]
    pub fn day(&mut self, ts: i64) -> i32 {
        (ts + self.offset_secs(ts)).div_euclid(86_400) as i32
    }
}

pub fn today() -> i32 {
    LocalDays::default().day(now())
}

/// `MM-DD` for a day number.
pub fn fmt_md(day: i32) -> String {
    let (_, m, d) = civil_from_days(i64::from(day));
    format!("{m:02}-{d:02}")
}

/// `YYYY-MM-DD` for a day number.
pub fn fmt_ymd(day: i32) -> String {
    let (y, m, d) = civil_from_days(i64::from(day));
    format!("{y:04}-{m:02}-{d:02}")
}

pub const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// `(month, day, hour, minute)` on the wall clock in `tz` at `ts`.
fn wall_clock(tz: &TimeZone, ts: i64) -> Option<(u32, u32, i64, i64)> {
    let local = ts + offset_in(tz, ts)?;
    let (_, m, d) = civil_from_days(local.div_euclid(86_400));
    let secs = local.rem_euclid(86_400);
    Some((m, d, secs / 3600, secs % 3600 / 60))
}

fn fmt_hm_in(tz: &TimeZone, ts: i64) -> String {
    match wall_clock(tz, ts) {
        Some((_, _, h, mi)) => format!("{h:02}:{mi:02}"),
        None => String::from("--:--"),
    }
}

fn fmt_dt_in(tz: &TimeZone, ts: i64) -> String {
    match wall_clock(tz, ts) {
        Some((m, d, h, mi)) => format!("{m:02}-{d:02} {h:02}:{mi:02}"),
        None => String::from("-"),
    }
}

/// `HH:MM` in local time.
pub fn fmt_local_hm(ts: i64) -> String {
    fmt_hm_in(&system_zone(), ts)
}

/// `MM-DD HH:MM` in local time.
pub fn fmt_local_dt(ts: i64) -> String {
    fmt_dt_in(&system_zone(), ts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_roundtrip() {
        for d in [-1000i64, 0, 365, 11_000, 20_000, 20_762] {
            let (y, m, dd) = civil_from_days(d);
            assert_eq!(days_from_civil(y, m, dd), d);
        }
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(20_762), (2026, 11, 5));
    }

    #[test]
    fn weekday_known() {
        assert_eq!(weekday(0), 4); // 1970-01-01 was a Thursday
        assert_eq!(weekday(days_from_civil(2026, 11, 5)), 4); // Thursday
    }

    #[test]
    fn iso_parsing() {
        assert_eq!(parse_iso("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso("1970-01-02T00:00:01.999Z"), Some(86_401));
        assert_eq!(parse_iso("1970-01-01T01:00:00+01:00"), Some(0));
        assert_eq!(parse_iso("1970-01-01T00:00:00-05:30"), Some(19_800));
        assert_eq!(parse_iso("garbage"), None);
        assert_eq!(parse_iso("2026-13-01T00:00:00Z"), None);
    }

    #[test]
    fn iso_offset_is_validated() {
        assert_eq!(parse_iso("2026-11-05T10:00:00+0x:00"), None);
        assert_eq!(parse_iso("2026-11-05T10:00:00+01-00"), None);
        assert_eq!(parse_iso("2026-11-05T10:00:00+25:00"), None);
        assert_eq!(parse_iso("2026-11-05T10:00:00+01:60"), None);
        assert_eq!(
            parse_iso("2026-11-05T10:00:00 01:00"),
            Some(parse_iso("2026-11-05T10:00:00Z").unwrap())
        );
        assert_eq!(
            parse_iso("2026-11-05T10:00:00+23:59"),
            Some(parse_iso("2026-11-05T10:00:00Z").unwrap() - (23 * 3600 + 59 * 60))
        );
    }

    #[test]
    fn parse_iso_rejects_non_numeric_fields() {
        assert!(parse_iso("2026-11-05T10:00:00Z").is_some());
        assert_eq!(parse_iso("2026-1x-05T10:00:00Z"), None);
        assert_eq!(parse_iso("2026-11-05T1o:00:00Z"), None);
        assert_eq!(parse_iso("not a timestamp at all"), None);
        assert_eq!(parse_iso(""), None);
    }

    #[test]
    fn local_time_formats_have_the_documented_shape() {
        let ts = parse_iso("2026-11-05T10:30:00Z").unwrap();
        let hm = fmt_local_hm(ts);
        assert_eq!(hm.len(), 5);
        assert_eq!(&hm[2..3], ":");
        let dt = fmt_local_dt(ts);
        assert_eq!(dt.len(), 11);
        assert_eq!((&dt[2..3], &dt[5..6], &dt[8..9]), ("-", " ", ":"));
        assert!(dt.ends_with(&hm), "the date form ends with the clock form: {dt} / {hm}");
    }

    /// A zone from a POSIX rule, so these tests need no zoneinfo database and no `$TZ`.
    fn zone(rule: &str) -> TimeZone {
        TimeZone::posix(rule).unwrap()
    }

    const NEW_YORK: &str = "EST5EDT,M3.2.0,M11.1.0";
    const LONDON: &str = "GMT0BST,M3.5.0/1,M10.5.0";
    const KOLKATA: &str = "IST-5:30";
    const LORD_HOWE: &str = "<+1030>-10:30<+11>-11,M10.1.0,M4.1.0";

    /// (offset, `MM-DD HH:MM`, local day as `YYYY-MM-DD`) of a UTC instant in a zone.
    fn local(rule: &str, iso: &str) -> (i64, String, String) {
        let (tz, ts) = (zone(rule), parse_iso(iso).unwrap());
        let mut days = LocalDays::in_zone(tz.clone());
        let dt = fmt_dt_in(&tz, ts);
        assert_eq!(
            fmt_hm_in(&tz, ts),
            dt[6..],
            "the clock form is the tail of the date form"
        );
        (days.offset_secs(ts), dt, fmt_ymd(days.day(ts)))
    }

    fn expect(rule: &str, iso: &str, offset: i64, dt: &str, day: &str) {
        assert_eq!(
            local(rule, iso),
            (offset, dt.to_string(), day.to_string()),
            "{rule} at {iso}"
        );
    }

    #[test]
    fn new_york_springs_forward_and_falls_back() {
        // 2026-03-08: 02:00 EST becomes 03:00 EDT at 07:00 UTC.
        expect(NEW_YORK, "2026-03-08T06:59:59Z", -18_000, "03-08 01:59", "2026-03-08");
        expect(NEW_YORK, "2026-03-08T07:00:00Z", -14_400, "03-08 03:00", "2026-03-08");
        // 2026-11-01: 02:00 EDT becomes 01:00 EST at 06:00 UTC, so 01:xx happens twice.
        expect(NEW_YORK, "2026-11-01T05:30:00Z", -14_400, "11-01 01:30", "2026-11-01");
        expect(NEW_YORK, "2026-11-01T05:59:59Z", -14_400, "11-01 01:59", "2026-11-01");
        expect(NEW_YORK, "2026-11-01T06:00:00Z", -18_000, "11-01 01:00", "2026-11-01");
        expect(NEW_YORK, "2026-11-01T06:30:00Z", -18_000, "11-01 01:30", "2026-11-01");
    }

    #[test]
    fn new_york_days_turn_at_local_midnight_in_both_seasons() {
        expect(NEW_YORK, "2026-07-01T03:59:59Z", -14_400, "06-30 23:59", "2026-06-30");
        expect(NEW_YORK, "2026-07-01T04:00:00Z", -14_400, "07-01 00:00", "2026-07-01");
        expect(NEW_YORK, "2026-01-01T04:59:59Z", -18_000, "12-31 23:59", "2025-12-31");
        expect(NEW_YORK, "2026-01-01T05:00:00Z", -18_000, "01-01 00:00", "2026-01-01");
        // The short and the long day each stay one calendar day.
        expect(NEW_YORK, "2026-03-09T03:59:59Z", -14_400, "03-08 23:59", "2026-03-08");
        expect(NEW_YORK, "2026-11-02T04:59:59Z", -18_000, "11-01 23:59", "2026-11-01");
    }

    #[test]
    fn london_changes_at_one_utc() {
        expect(LONDON, "2026-03-29T00:59:59Z", 0, "03-29 00:59", "2026-03-29");
        expect(LONDON, "2026-03-29T01:00:00Z", 3600, "03-29 02:00", "2026-03-29");
        expect(LONDON, "2026-10-25T00:59:59Z", 3600, "10-25 01:59", "2026-10-25");
        expect(LONDON, "2026-10-25T01:00:00Z", 0, "10-25 01:00", "2026-10-25");
        // In summer the local day starts an hour before the UTC one.
        expect(LONDON, "2026-06-30T22:59:59Z", 3600, "06-30 23:59", "2026-06-30");
        expect(LONDON, "2026-06-30T23:00:00Z", 3600, "07-01 00:00", "2026-07-01");
    }

    #[test]
    fn utc_and_zones_off_the_hour() {
        expect("UTC0", "2026-11-05T23:59:59Z", 0, "11-05 23:59", "2026-11-05");
        expect("UTC0", "2026-11-06T00:00:00Z", 0, "11-06 00:00", "2026-11-06");
        expect("UTC0", "1969-12-31T23:59:59Z", 0, "12-31 23:59", "1969-12-31");
        expect(KOLKATA, "2026-11-05T18:29:59Z", 19_800, "11-05 23:59", "2026-11-05");
        expect(KOLKATA, "2026-11-05T18:30:00Z", 19_800, "11-06 00:00", "2026-11-06");
        // Lord Howe Island moves its clocks by half an hour.
        expect(LORD_HOWE, "2026-04-04T14:59:59Z", 39_600, "04-05 01:59", "2026-04-05");
        expect(LORD_HOWE, "2026-04-04T15:00:00Z", 37_800, "04-05 01:30", "2026-04-05");
        expect(LORD_HOWE, "2026-10-03T15:29:59Z", 37_800, "10-04 01:59", "2026-10-04");
        expect(LORD_HOWE, "2026-10-03T15:30:00Z", 39_600, "10-04 02:30", "2026-10-04");
    }

    #[test]
    fn the_offset_is_looked_up_once_per_quarter_hour() {
        let mut days = LocalDays::in_zone(zone(NEW_YORK));
        let ts = parse_iso("2026-03-08T06:45:00Z").unwrap();
        assert_eq!(ts % 900, 0);
        for t in ts..ts + 900 {
            assert_eq!(days.offset_secs(t), -18_000);
        }
        assert_eq!(days.offset_secs(ts + 900), -14_400);
        assert_eq!(days.memo.len(), 2);
    }

    #[test]
    fn instants_out_of_range_get_placeholders() {
        let tz = zone(NEW_YORK);
        for ts in [i64::MAX, i64::MIN, 400_000_000_000] {
            assert_eq!(fmt_hm_in(&tz, ts), "--:--");
            assert_eq!(fmt_dt_in(&tz, ts), "-");
            assert_eq!(offset_in(&tz, ts), None);
        }
        assert_eq!(LocalDays::in_zone(tz).offset_secs(400_000_000_000), 0);
    }

    #[test]
    fn now_is_after_this_was_written() {
        assert!(now() > parse_iso("2027-01-01T00:00:00Z").unwrap());
    }
}
