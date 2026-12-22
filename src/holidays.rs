//! Public holidays, worked out on the Kindle: no account and no network.
//!
//! United States federal holidays for now. A holiday that falls on a Saturday is also marked on
//! the Friday before, and one on a Sunday on the Monday after, as "(observed)": those are the
//! days offices close.
use crate::date;
use crate::sync::{Event, HOLIDAYS};

/// The `n`th (1-based) `weekday` (0 = Monday) of a month.
fn nth(year: i32, month: i32, weekday: i32, n: i32) -> i32 {
    let first = date::from_ymd(year, month, 1);
    first + (weekday - date::weekday(first)).rem_euclid(7) + 7 * (n - 1)
}

/// The last `weekday` of a month.
fn last(year: i32, month: i32, weekday: i32) -> i32 {
    let end = date::from_ymd(year, month, date::days_in_month(year, month));
    end - (date::weekday(end) - weekday).rem_euclid(7)
}

/// (day number, name) of each United States federal holiday of a year.
pub fn us_federal(year: i32) -> Vec<(i32, String)> {
    const MON: i32 = 0;
    const THU: i32 = 3;
    let fixed = |m: i32, d: i32| date::from_ymd(year, m, d);
    let list = [
        (fixed(1, 1), "New Year's Day", true),
        (nth(year, 1, MON, 3), "Martin Luther King Jr. Day", false),
        (nth(year, 2, MON, 3), "Presidents' Day", false),
        (last(year, 5, MON), "Memorial Day", false),
        (fixed(6, 19), "Juneteenth", true),
        (fixed(7, 4), "Independence Day", true),
        (nth(year, 9, MON, 1), "Labor Day", false),
        (nth(year, 10, MON, 2), "Columbus Day", false),
        (fixed(11, 11), "Veterans Day", true),
        (nth(year, 11, THU, 4), "Thanksgiving", false),
        (fixed(12, 25), "Christmas Day", true),
    ];
    let mut out = Vec::new();
    for (day, name, on_a_date) in list {
        out.push((day, name.to_string()));
        if on_a_date {
            match date::weekday(day) {
                5 => out.push((day - 1, format!("{name} (observed)"))),
                6 => out.push((day + 1, format!("{name} (observed)"))),
                _ => {}
            }
        }
    }
    out
}

/// Easter Sunday (Gregorian calendar; the "anonymous" computus).
fn easter(year: i32) -> i32 {
    let (a, b, c) = (year % 19, year / 100, year % 100);
    let (d, e) = (b / 4, b % 4);
    let g = (b - (b + 8) / 25 + 1) / 3;
    let h = (19 * a + b - d - g + 15) % 30;
    let l = (32 + 2 * e + 2 * (c / 4) - h - c % 4) % 7;
    let m = (a + 11 * h + 22 * l) / 451;
    let n = h + l - 7 * m + 114;
    date::from_ymd(year, n / 31, n % 31 + 1)
}

/// Days people mark that are not federal holidays.
pub fn us_other(year: i32) -> Vec<(i32, String)> {
    const SUN: i32 = 6;
    let list = [
        (easter(year), "Easter"),
        (nth(year, 5, SUN, 2), "Mother's Day"),
        (nth(year, 6, SUN, 3), "Father's Day"),
        (date::from_ymd(year, 10, 31), "Halloween"),
        (nth(year, 11, 3, 4) + 1, "Black Friday"),
        (date::from_ymd(year, 12, 24), "Christmas Eve"),
        (date::from_ymd(year, 12, 31), "New Year's Eve"),
    ];
    list.into_iter().map(|(d, n)| (d, n.to_string())).collect()
}

/// The holidays of the years around `today`, as all-day events.
pub fn events(today: i32) -> Vec<Event> {
    let year = date::to_ymd(today).0;
    let mut out = Vec::new();
    for y in year - 1..=year + 2 {
        for (n, (day, name)) in us_federal(y).into_iter().chain(us_other(y)).enumerate() {
            out.push(Event { key: format!("hol-us-{y}-{n}"), day, start: -1, end: -1, title: name, source: HOLIDAYS, cal: String::new(), cal_name: String::new() });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(year: i32, name: &str) -> (i32, i32) {
        let list = us_federal(year);
        let (day, _) = list.iter().find(|(_, n)| n == name).unwrap_or_else(|| panic!("{name} in {year}"));
        let (_, m, d) = date::to_ymd(*day);
        (m, d)
    }

    #[test]
    fn us_2026() {
        assert_eq!(on(2026, "Martin Luther King Jr. Day"), (1, 19));
        assert_eq!(on(2026, "Presidents' Day"), (2, 16));
        assert_eq!(on(2026, "Memorial Day"), (5, 25));
        assert_eq!(on(2026, "Labor Day"), (9, 7));
        assert_eq!(on(2026, "Columbus Day"), (10, 12));
        assert_eq!(on(2026, "Thanksgiving"), (11, 26));
        assert_eq!(on(2026, "Christmas Day"), (12, 25));
        // the Fourth is a Saturday in 2026: offices close on Friday the 3rd
        assert_eq!(on(2026, "Independence Day"), (7, 4));
        assert_eq!(on(2026, "Independence Day (observed)"), (7, 3));
        assert!(us_federal(2026).iter().all(|(_, n)| n != "Christmas Day (observed)"));
    }

    #[test]
    fn other_days() {
        let on = |year: i32, name: &str| {
            let list = us_other(year);
            let (day, _) = list.iter().find(|(_, n)| n == name).unwrap();
            let (_, m, d) = date::to_ymd(*day);
            (m, d)
        };
        for (y, m, d) in [(2024, 3, 31), (2025, 4, 20), (2026, 4, 5), (2027, 3, 28), (2028, 4, 16), (2038, 4, 25)] {
            assert_eq!(on(y, "Easter"), (m, d), "Easter {y}");
        }
        assert_eq!(on(2026, "Mother's Day"), (5, 10));
        assert_eq!(on(2026, "Father's Day"), (6, 21));
        assert_eq!(on(2027, "Mother's Day"), (5, 9));
        assert_eq!(on(2027, "Father's Day"), (6, 20));
        assert_eq!(on(2026, "Black Friday"), (11, 27));
        assert_eq!(on(2027, "Black Friday"), (11, 26));
        assert_eq!(on(2026, "Halloween"), (10, 31));
        let all = events(date::from_ymd(2026, 12, 22));
        for name in ["Christmas Eve", "New Year's Eve", "New Year's Day"] {
            assert!(all.iter().any(|e| e.title == name && date::to_ymd(e.day).0 >= 2026), "{name}");
        }
        let mut keys: Vec<&str> = all.iter().map(|e| e.key.as_str()).collect();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), all.len(), "every key is its own");
    }

    #[test]
    fn other_years() {
        assert_eq!(on(2027, "Thanksgiving"), (11, 25));
        assert_eq!(on(2027, "Memorial Day"), (5, 31));
        assert_eq!(on(2027, "Independence Day (observed)"), (7, 5), "a Sunday: observed on Monday");
        // New Year's Day 2028 is a Saturday: observed on the last day of 2027
        let list = us_federal(2028);
        let (day, _) = list.iter().find(|(_, n)| n == "New Year's Day (observed)").unwrap();
        assert_eq!(date::to_ymd(*day), (2027, 12, 31));
        assert!(events(date::from_ymd(2026, 12, 22)).iter().any(|e| e.day == *day && e.all_day()));
    }
}
