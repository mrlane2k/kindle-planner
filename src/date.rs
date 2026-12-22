//! Calendar dates as day numbers (days since 1970-01-01), which is how events and tasks store them.

pub const MONTHS: [&str; 12] =
    ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
/// Monday first, as the week and month views show them.
pub const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
pub const WEEKDAYS_LONG: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

/// Day number of a civil date (month 1..=12).
pub fn from_ymd(y: i32, m: i32, d: i32) -> i32 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// (year, month 1..=12, day) of a day number.
pub fn to_ymd(day: i32) -> (i32, i32, i32) {
    let z = day + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i32::from(m <= 2), m, d)
}

/// 0 = Monday .. 6 = Sunday.
pub fn weekday(day: i32) -> i32 {
    (day + 3).rem_euclid(7)
}

pub fn monday_of(day: i32) -> i32 {
    day - weekday(day)
}

pub fn days_in_month(y: i32, m: i32) -> i32 {
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    from_ymd(ny, nm, 1) - from_ymd(y, m, 1)
}

/// The same day of the month `delta` months away, or that month's last day.
pub fn add_months(day: i32, delta: i32) -> i32 {
    let (y, m, d) = to_ymd(day);
    let n = y * 12 + (m - 1) + delta;
    let (y, m) = (n.div_euclid(12), n.rem_euclid(12) + 1);
    from_ymd(y, m, d.min(days_in_month(y, m)))
}

/// "Monday, December 21, 2026"
pub fn long(day: i32) -> String {
    let (y, m, d) = to_ymd(day);
    format!("{}, {} {}, {}", WEEKDAYS_LONG[weekday(day) as usize], MONTHS[(m - 1) as usize], d, y)
}

/// "09:30"; minutes past midnight.
/// A time of day as people say it: "9:05 AM", "12:30 PM", "12:00 AM" for midnight.
pub fn hhmm(minutes: i32) -> String {
    let m = minutes.rem_euclid(24 * 60);
    format!("{}:{:02} {}", hour12(m / 60), m % 60, if m < 12 * 60 { "AM" } else { "PM" })
}

/// An hour of the day as a label: "7 AM", "12 PM".
pub fn hour_label(hour: i32) -> String {
    let h = hour.rem_euclid(24);
    format!("{} {}", hour12(h), if h < 12 { "AM" } else { "PM" })
}

fn hour12(hour: i32) -> i32 {
    match hour % 12 {
        0 => 12,
        h => h,
    }
}

// (libc's time_t is marked deprecated on 32-bit musl ahead of becoming 64-bit; today's times fit either.)
#[allow(deprecated)]
fn local_tm(epoch: i64) -> libc::tm {
    // SAFETY: tm is plain data, zero is a valid value, and localtime_r fills it from our time.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        let t = epoch as libc::time_t;
        libc::localtime_r(&t, &mut tm);
        tm
    }
}

pub fn now_epoch() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// The local day number and minutes past midnight of a UTC time.
pub fn local_day_minute(epoch: i64) -> (i32, i32) {
    let tm = local_tm(epoch);
    (from_ymd(tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday), tm.tm_hour * 60 + tm.tm_min)
}

/// Today's day number. PLANNER_TODAY=YYYY-MM-DD fixes it (tests and screenshots).
pub fn today() -> i32 {
    if let Some(d) = std::env::var("PLANNER_TODAY").ok().and_then(|s| parse_iso(&s)) {
        return d;
    }
    local_day_minute(now_epoch()).0
}

/// "YYYY-MM-DD" to a day number.
pub fn parse_iso(s: &str) -> Option<i32> {
    let mut it = s.trim().splitn(3, '-').map(|p| p.parse::<i32>().ok());
    let (y, m, d) = (it.next()??, it.next()??, it.next()??);
    ((1970..=2199).contains(&y) && (1..=12).contains(&m) && d >= 1 && d <= days_in_month(y, m)).then(|| from_ymd(y, m, d))
}

#[cfg(test)]
mod tests {
    #[test]
    fn twelve_hour_times() {
        use super::{hhmm, hour_label};
        assert_eq!(hhmm(0), "12:00 AM");
        assert_eq!(hhmm(9 * 60 + 5), "9:05 AM");
        assert_eq!(hhmm(12 * 60), "12:00 PM");
        assert_eq!(hhmm(16 * 60 + 30), "4:30 PM");
        assert_eq!(hhmm(23 * 60 + 59), "11:59 PM");
        assert_eq!((hour_label(0), hour_label(7), hour_label(12), hour_label(20)), ("12 AM".into(), "7 AM".into(), "12 PM".into(), "8 PM".into()));
    }

    use super::*;

    #[test]
    fn round_trips_and_weekdays() {
        assert_eq!(from_ymd(1970, 1, 1), 0);
        assert_eq!(weekday(0), 3, "1970-01-01 was a Thursday");
        let d = from_ymd(2026, 12, 21);
        assert_eq!(to_ymd(d), (2026, 12, 21));
        assert_eq!(weekday(d), 0, "a Monday");
        assert_eq!(long(d), "Monday, December 21, 2026");
        for day in (0..40000).step_by(37) {
            let (y, m, dd) = to_ymd(day);
            assert_eq!(from_ymd(y, m, dd), day);
        }
    }

    #[test]
    fn months() {
        assert_eq!(days_in_month(2028, 2), 29);
        assert_eq!(days_in_month(2026, 2), 28);
        assert_eq!(to_ymd(add_months(from_ymd(2026, 1, 31), 1)), (2026, 2, 28));
        assert_eq!(to_ymd(add_months(from_ymd(2026, 12, 15), 1)), (2027, 1, 15));
        assert_eq!(to_ymd(add_months(from_ymd(2026, 1, 15), -1)), (2025, 12, 15));
        assert_eq!(parse_iso("2026-12-21"), Some(from_ymd(2026, 12, 21)));
        assert_eq!(parse_iso("2026-02-30"), None);
    }
}
