//! Calendar maths for recurring tasks (port of src/shared/schedule-date.js).
//! The renderer keeps its own JS copy for the "Next:" hint; both must agree.

use chrono::{Datelike, Days, Months, NaiveDate};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Days,
    Weeks,
    Months,
    Years,
}

impl Unit {
    pub fn parse(s: &str) -> Option<Unit> {
        match s {
            "days" => Some(Unit::Days),
            "weeks" => Some(Unit::Weeks),
            "months" => Some(Unit::Months),
            "years" => Some(Unit::Years),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Unit::Days => "days",
            Unit::Weeks => "weeks",
            Unit::Months => "months",
            Unit::Years => "years",
        }
    }
}

pub fn iso_of(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

/// Strictly accepts `YYYY-MM-DD` naming a real calendar date.
pub fn parse_iso(s: &str) -> Option<NaiveDate> {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let digits = |r: std::ops::Range<usize>| -> Option<u32> {
        let part = &s[r];
        if part.bytes().all(|c| c.is_ascii_digit()) { part.parse().ok() } else { None }
    };
    let (y, m, d) = (digits(0..4)?, digits(5..7)?, digits(8..10)?);
    NaiveDate::from_ymd_opt(y as i32, m, d)
}

pub fn is_iso_date(s: &str) -> bool {
    parse_iso(s).is_some()
}

/// Adds whole months, clamping the day to the target month's last day
/// (31 Jan + 1 month = 28/29 Feb).
fn add_months_clamped(d: NaiveDate, months: u64) -> Option<NaiveDate> {
    // chrono's checked_add_months already clamps to the last valid day.
    d.checked_add_months(Months::new(u32::try_from(months).ok()?))
}

/// The k-th occurrence (k >= 0), counting the start date as k = 0.
pub fn occurrence_at(start: NaiveDate, every: u32, unit: Unit, k: u64) -> Option<NaiveDate> {
    if every < 1 {
        return None;
    }
    let steps = k.checked_mul(every as u64)?;
    match unit {
        Unit::Days => start.checked_add_days(Days::new(steps)),
        Unit::Weeks => start.checked_add_days(Days::new(steps.checked_mul(7)?)),
        Unit::Months => add_months_clamped(start, steps),
        Unit::Years => add_months_clamped(start, steps.checked_mul(12)?),
    }
}

/// Index of the latest occurrence on or before `today`, or None if none.
pub fn occurrence_index(start: NaiveDate, every: u32, unit: Unit, today: NaiveDate) -> Option<u64> {
    if start > today || every < 1 {
        return None;
    }
    let every64 = every as i64;
    let mut k: i64 = match unit {
        Unit::Days | Unit::Weeks => {
            let step = every64 * if unit == Unit::Weeks { 7 } else { 1 };
            let days = (today - start).num_days();
            return Some((days / step).max(0) as u64);
        }
        Unit::Months => {
            let months = (today.year() as i64 - start.year() as i64) * 12
                + (today.month() as i64 - start.month() as i64);
            months.div_euclid(every64)
        }
        Unit::Years => (today.year() as i64 - start.year() as i64).div_euclid(every64),
    };
    k = k.max(0);
    let at = |k: i64| occurrence_at(start, every, unit, k as u64);
    // Clamping a short month (or 29 February) can put the candidate after today.
    while k > 0 && at(k).is_none_or(|d| d > today) {
        k -= 1;
    }
    while at(k + 1).is_some_and(|d| d <= today) {
        k += 1;
    }
    Some(k as u64)
}

pub fn latest_occurrence(start: NaiveDate, every: u32, unit: Unit, today: NaiveDate) -> Option<NaiveDate> {
    let k = occurrence_index(start, every, unit, today)?;
    occurrence_at(start, every, unit, k)
}

/// First occurrence on or after today (today itself counts).
pub fn next_occurrence(start: NaiveDate, every: u32, unit: Unit, today: NaiveDate) -> Option<NaiveDate> {
    if start >= today {
        return Some(start);
    }
    let k = occurrence_index(start, every, unit, today)?;
    let current = occurrence_at(start, every, unit, k)?;
    if current == today {
        return Some(current);
    }
    occurrence_at(start, every, unit, k + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        parse_iso(s).unwrap()
    }
    fn latest(start: &str, every: u32, unit: &str, today: &str) -> Option<String> {
        latest_occurrence(d(start), every, Unit::parse(unit).unwrap(), d(today)).map(iso_of)
    }

    #[test]
    fn parse_iso_is_strict() {
        assert!(is_iso_date("2024-02-29"));
        assert!(!is_iso_date("2023-02-29"));
        assert!(!is_iso_date("2024-2-29"));
        assert!(!is_iso_date("2024-02-29 "));
        assert!(!is_iso_date("+024-02-01"));
        assert!(!is_iso_date(""));
    }

    #[test]
    fn month_end_clamps_without_drift() {
        let s = d("2025-01-31");
        let at = |k| iso_of(occurrence_at(s, 1, Unit::Months, k).unwrap());
        assert_eq!(at(1), "2025-02-28");
        assert_eq!(at(2), "2025-03-31");
        assert_eq!(at(13), "2026-02-28");
        assert_eq!(latest("2025-01-31", 1, "months", "2025-02-28").as_deref(), Some("2025-02-28"));
        assert_eq!(latest("2025-01-31", 1, "months", "2025-03-30").as_deref(), Some("2025-02-28"));
        assert_eq!(latest("2025-01-31", 1, "months", "2025-03-31").as_deref(), Some("2025-03-31"));
    }

    #[test]
    fn leap_day_yearly() {
        assert_eq!(latest("2024-02-29", 1, "years", "2025-02-27").as_deref(), Some("2024-02-29"));
        assert_eq!(latest("2024-02-29", 1, "years", "2025-02-28").as_deref(), Some("2025-02-28"));
        assert_eq!(latest("2024-02-29", 1, "years", "2028-03-01").as_deref(), Some("2028-02-29"));
    }

    #[test]
    fn days_weeks_and_future_start() {
        assert_eq!(latest("2026-12-20", 1, "days", "2026-12-18"), None);
        assert_eq!(latest("2026-12-18", 1, "days", "2026-12-18").as_deref(), Some("2026-12-18"));
        assert_eq!(latest("2026-03-01", 2, "weeks", "2026-03-30").as_deref(), Some("2026-03-29"));
        // Across the EU/US DST change: whole days, no off-by-one.
        assert_eq!(latest("2026-03-20", 1, "weeks", "2026-04-02").as_deref(), Some("2026-03-27"));
        assert_eq!(latest("2026-01-01", 3, "days", "2026-01-09").as_deref(), Some("2026-01-07"));
    }

    #[test]
    fn next_occurrence_counts_today() {
        let n = |s, e, u, t| next_occurrence(d(s), e, Unit::parse(u).unwrap(), d(t)).map(iso_of);
        assert_eq!(n("2026-12-25", 1, "weeks", "2026-12-18").as_deref(), Some("2026-12-25"));
        assert_eq!(n("2026-12-04", 1, "weeks", "2026-12-18").as_deref(), Some("2026-12-18"));
        assert_eq!(n("2026-12-04", 1, "weeks", "2026-12-19").as_deref(), Some("2026-12-25"));
        assert_eq!(n("2025-01-31", 1, "months", "2025-03-01").as_deref(), Some("2025-03-31"));
    }

    /// Parity with the JS implementation; fixture generated by
    /// tests/gen-schedule-fixture.js from ui/schedule-date.js.
    #[test]
    fn matches_js_fixture() {
        let text = include_str!("../tests/schedule-fixture.json");
        let cases: Vec<serde_json::Value> = serde_json::from_str(text).unwrap();
        assert!(cases.len() >= 500);
        for c in cases {
            let start = d(c["startDate"].as_str().unwrap());
            let every = c["every"].as_u64().unwrap() as u32;
            let unit = Unit::parse(c["unit"].as_str().unwrap()).unwrap();
            let today = d(c["today"].as_str().unwrap());
            let got = latest_occurrence(start, every, unit, today).map(iso_of);
            assert_eq!(got.as_deref(), c["latest"].as_str(), "latest {c}");
            let got = next_occurrence(start, every, unit, today).map(iso_of);
            assert_eq!(got.as_deref(), c["next"].as_str(), "next {c}");
        }
    }
}
