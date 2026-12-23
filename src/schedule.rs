//! The next start of a task that runs at fixed times.

use crate::model::{Start, When};
use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};

pub fn parse_time(s: &str) -> Option<NaiveTime> {
    NaiveTime::parse_from_str(s.trim(), "%H:%M").or_else(|_| NaiveTime::parse_from_str(s.trim(), "%H:%M:%S")).ok()
}

/// A time that the change to summer time leaves out is moved to the first one after it.
fn local(dt: NaiveDateTime) -> Option<DateTime<Local>> {
    (0..=4).find_map(|n| Local.from_local_datetime(&(dt + chrono::Duration::minutes(30 * n))).earliest())
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let (ny, nm) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
    NaiveDate::from_ymd_opt(ny, nm, 1).and_then(|d| d.pred_opt()).map(|d| d.day()).unwrap_or(28)
}

fn is_day(s: &Start, d: NaiveDate) -> bool {
    match s.when {
        When::Arrival => false,
        When::Weekly => s.days[d.weekday().num_days_from_monday() as usize],
        When::Monthly => d.day() == s.month_day.clamp(1, 31).min(days_in_month(d.year(), d.month())),
    }
}

/// The next start strictly after `after`; `None` for tasks that wait for files or have no
/// day or no valid time.
pub fn next_start(s: &Start, after: DateTime<Local>) -> Option<DateTime<Local>> {
    let time = parse_time(&s.time)?;
    let mut d = after.date_naive();
    for _ in 0..=62 {
        if is_day(s, d) {
            if let Some(t) = local(d.and_time(time)).filter(|t| *t > after) {
                return Some(t);
            }
        }
        d = d.succ_opt()?;
    }
    None
}

/// Whether the start noted earlier has passed and still belongs to the schedule.
pub fn missed(s: &Start, noted: Option<i64>, now: DateTime<Local>) -> bool {
    let Some(at) = noted.and_then(|n| Local.timestamp_opt(n, 0).single()) else { return false };
    at <= now && next_start(s, at - chrono::Duration::seconds(1)) == Some(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i32, m: u32, d: u32, h: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(y, m, d, h, 0, 0).unwrap()
    }

    #[test]
    fn days_of_the_week() {
        let mut s = Start { when: When::Weekly, days: [false; 7], time: "09:00".into(), ..Start::default() };
        assert_eq!(next_start(&s, at(2026, 12, 22, 8)), None, "no day chosen");
        s.days[1] = true; // Tuesday; 22 December 2026 is one
        assert_eq!(next_start(&s, at(2026, 12, 22, 8)), Some(at(2026, 12, 22, 9)));
        assert_eq!(next_start(&s, at(2026, 12, 22, 9)), Some(at(2026, 12, 29, 9)), "strictly after");
        s.time = "soon".into();
        assert_eq!(next_start(&s, at(2026, 12, 22, 8)), None);
    }

    #[test]
    fn day_of_the_month() {
        let s = Start { when: When::Monthly, month_day: 31, time: "09:00".into(), ..Start::default() };
        assert_eq!(next_start(&s, at(2026, 1, 31, 10)), Some(at(2026, 2, 28, 9)), "short months use their last day");
        assert_eq!(next_start(&s, at(2026, 2, 28, 10)), Some(at(2026, 3, 31, 9)));
    }

    #[test]
    fn a_start_is_missed_only_if_it_was_planned() {
        let mut s = Start { when: When::Weekly, time: "09:00".into(), ..Start::default() };
        let noted = Some(at(2026, 12, 22, 9).timestamp());
        assert!(missed(&s, noted, at(2026, 12, 25, 8)));
        assert!(!missed(&s, noted, at(2026, 12, 22, 8)), "still to come");
        assert!(!missed(&s, None, at(2026, 12, 25, 8)));
        s.time = "10:00".into();
        assert!(!missed(&s, noted, at(2026, 12, 25, 8)), "the schedule was changed");
        s.when = When::Arrival;
        assert!(!missed(&s, noted, at(2026, 12, 25, 8)));
    }

    #[test]
    fn waiting_for_files_has_no_time() {
        assert_eq!(next_start(&Start::default(), at(2026, 12, 22, 8)), None);
    }
}
