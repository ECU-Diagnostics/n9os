//! Время для списка и пузырей. Подписи — в локальной зоне, разбор метки MM — в UTC.

/// 2026-10-25 12:30:00 UTC. Для демо-записей, не для «сейчас».
pub const DEMO_NOW_MS: i64 = 1_792_931_400_000;

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(DEMO_NOW_MS)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Civil {
    y: i32,
    m: u32,
    d: u32,
    hh: u32,
    mm: u32,
}

fn local_civil(ts_ms: i64) -> Civil {
    let secs = ts_ms.div_euclid(1000) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        libc::localtime_r(&secs, &mut tm);
    }
    Civil {
        y: tm.tm_year + 1900,
        m: (tm.tm_mon + 1) as u32,
        d: tm.tm_mday as u32,
        hh: tm.tm_hour as u32,
        mm: tm.tm_min as u32,
    }
}

fn ymd(c: Civil) -> i32 {
    c.y * 10_000 + c.m as i32 * 100 + c.d as i32
}

pub fn same_day(a_ms: i64, b_ms: i64) -> bool {
    ymd(local_civil(a_ms)) == ymd(local_civil(b_ms))
}

fn hhmm(c: Civil) -> String {
    format!("{:02}:{:02}", c.hh, c.mm)
}

const MON_SHORT: [&str; 12] = [
    "янв", "фев", "мар", "апр", "мая", "июн", "июл", "авг", "сен", "окт", "ноя", "дек",
];
const MON_LONG: [&str; 12] = [
    "января", "февраля", "марта", "апреля", "мая", "июня", "июля", "августа", "сентября", "октября",
    "ноября", "декабря",
];

fn mon_idx(m: u32) -> usize {
    (m.saturating_sub(1) as usize).min(11)
}

/// Время в строке списка.
pub fn list_time(ts_ms: i64, now_ms: i64) -> String {
    let a = local_civil(ts_ms);
    let b = local_civil(now_ms);
    if ymd(a) == ymd(b) {
        return hhmm(a);
    }
    if ymd(a) + day_gap_ok(a, b) == ymd(b) || is_yesterday(ts_ms, now_ms) {
        return "вчера".into();
    }
    if a.y == b.y {
        format!("{} {}", a.d, MON_SHORT[mon_idx(a.m)])
    } else {
        format!("{:02}.{:02}.{:02}", a.d, a.m, a.y % 100)
    }
}

fn is_yesterday(ts_ms: i64, now_ms: i64) -> bool {
    let day = 86_400_000;
    let a = local_civil(ts_ms);
    let prev = local_civil(now_ms - day);
    ymd(a) == ymd(prev) && !same_day(ts_ms, now_ms)
}

fn day_gap_ok(_a: Civil, _b: Civil) -> i32 {
    0
}

pub fn bubble_time(ts_ms: i64) -> String {
    hhmm(local_civil(ts_ms))
}

/// Разделитель даты в беседе.
pub fn date_label(ts_ms: i64, now_ms: i64) -> String {
    if same_day(ts_ms, now_ms) {
        return "Сегодня".into();
    }
    if is_yesterday(ts_ms, now_ms) {
        return "Вчера".into();
    }
    let a = local_civil(ts_ms);
    let b = local_civil(now_ms);
    if a.y == b.y {
        format!("{} {}", a.d, MON_LONG[mon_idx(a.m)])
    } else {
        format!("{:02}.{:02}.{}", a.d, a.m, a.y)
    }
}

/// Метка ModemManager: `YYYY-MM-DDTHH:MM:SS` + `Z` / `+HH` / `+HHMM` / `+HH:MM`.
pub fn parse_mm_timestamp(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.len() < 19 {
        return None;
    }
    let y: i32 = s.get(0..4)?.parse().ok()?;
    let mo: u32 = s.get(5..7)?.parse().ok()?;
    let d: u32 = s.get(8..10)?.parse().ok()?;
    if s.as_bytes().get(4) != Some(&b'-') || s.as_bytes().get(7) != Some(&b'-') {
        return None;
    }
    let sep = s.as_bytes().get(10)?;
    if *sep != b'T' && *sep != b' ' {
        return None;
    }
    let hh: u32 = s.get(11..13)?.parse().ok()?;
    let mm: u32 = s.get(14..16)?.parse().ok()?;
    let ss: u32 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    let tz = &s[19..];
    let offset_sec = parse_tz(tz)?;
    let days = days_from_civil(y, mo, d);
    let utc = days * 86_400 + hh as i64 * 3600 + mm as i64 * 60 + ss as i64 - offset_sec;
    Some(utc * 1000)
}

fn parse_tz(tz: &str) -> Option<i64> {
    if tz.is_empty() || tz == "Z" || tz == "z" {
        return Some(0);
    }
    let b = tz.as_bytes();
    let sign: i64 = match b.first() {
        Some(b'+') => 1,
        Some(b'-') => -1,
        _ => return None,
    };
    let rest = &tz[1..];
    let (hh, mm) = if rest.len() >= 5 && rest.as_bytes()[2] == b':' {
        (rest.get(0..2)?.parse::<i64>().ok()?, rest.get(3..5)?.parse::<i64>().ok()?)
    } else if rest.len() >= 4 && rest.as_bytes().get(2).map(|c| c.is_ascii_digit()).unwrap_or(false) {
        (rest.get(0..2)?.parse().ok()?, rest.get(2..4)?.parse().ok()?)
    } else if rest.len() >= 2 {
        (rest.get(0..2)?.parse().ok()?, 0)
    } else {
        return None;
    };
    if !(0..=14).contains(&hh) || !(0..=59).contains(&mm) {
        return None;
    }
    Some(sign * (hh * 3600 + mm * 60))
}

/// Дни Unix (Hinnant).
fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y } as i64;
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if m > 2 { m as i64 - 3 } else { m as i64 + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + d as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe as i64 - 719468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mm_iso8601() {
        // 2026-10-25 00:00:00 UTC = 1792886400 с; +9ч30м = 1792920600 с.
        assert_eq!(parse_mm_timestamp("2026-10-25T09:30:00Z"), Some(1_792_920_600_000));
        assert_eq!(parse_mm_timestamp("2026-10-25T12:30:00+0300"), Some(1_792_920_600_000));
        assert_eq!(parse_mm_timestamp("2026-10-25T12:30:00+03:00"), Some(1_792_920_600_000));
        assert_eq!(parse_mm_timestamp("2026-10-25T12:30:00+03"), Some(1_792_920_600_000));
        assert!(parse_mm_timestamp("").is_none());
        assert!(parse_mm_timestamp("nope").is_none());
    }

    #[test]
    fn same_day_and_clock() {
        let t = DEMO_NOW_MS;
        assert!(same_day(t, t));
        assert!(!same_day(t, t - 3 * 86_400_000));
        let b = bubble_time(t);
        assert_eq!(b.len(), 5);
        assert_eq!(&b[2..3], ":");
        let _ = list_time(t, t);
        let _ = date_label(t - 86_400_000, t);
    }
}
