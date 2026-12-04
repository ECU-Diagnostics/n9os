//! Батарея: UPower DisplayDevice, запасной путь — sysfs (только чтение).
//! История — `GetHistory`. Экономия — файл `battery-saver` (`1`/`0`), тот же, что у шторки.
//! Не `power.toml`, не suspend. Яркость по флагу режет n9-powerd.
use std::collections::HashMap;
use std::path::PathBuf;
use zbus::zvariant::{OwnedValue, Structure};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatteryStatus {
    Unknown,
    Charging,
    Discharging,
    Empty,
    FullyCharged,
    PendingCharge,
    PendingDischarge,
}

#[derive(Clone, Debug)]
pub struct BatteryInfo {
    pub percent: f32,
    pub status: BatteryStatus,
    pub seconds_left: Option<u64>,
    pub energy_wh: Option<f32>,
}

const UPOWER_DEST: &str = "org.freedesktop.UPower";
const DISPLAY: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
const UPOWER_DEV: &str = "org.freedesktop.UPower.Device";
const BAT_SYS: &str = "/sys/class/power_supply/pm6150-battery";
/// Сутки. Третий аргумент GetHistory на этом UPower — число точек, не секунды.
const HISTORY_SPAN_SEC: u32 = 24 * 60 * 60;
const HISTORY_POINTS: u32 = 12;

pub fn status_label(s: BatteryStatus) -> &'static str {
    match s {
        BatteryStatus::Charging => "Заряжается",
        BatteryStatus::Discharging => "Разряжается",
        BatteryStatus::Empty => "Пусто",
        BatteryStatus::FullyCharged => "Полностью заряжена",
        BatteryStatus::PendingCharge => "Ожидание заряда",
        BatteryStatus::PendingDischarge => "Ожидание разряда",
        BatteryStatus::Unknown => "Неизвестно",
    }
}

/// Текст `upower -d` / busctl: `percentage`, `state`, `time to empty` / `time to full`.
pub fn parse_upower_text(text: &str) -> BatteryInfo {
    let mut percent = -1.0;
    let mut status = BatteryStatus::Unknown;
    let mut empty: Option<u64> = None;
    let mut full: Option<u64> = None;
    let mut energy: Option<f32> = None;
    let mut saw_percent = false;
    for raw in text.lines() {
        let Some((key, val)) = split_colon(raw) else { continue };
        let key = key.to_ascii_lowercase();
        match key.as_str() {
            "percentage" => {
                if let Some(p) = parse_percent(val) {
                    percent = p;
                    saw_percent = true;
                }
            }
            "state" => status = status_from_str(val),
            "time to empty" => empty = parse_duration(val),
            "time to full" => full = parse_duration(val),
            "energy" => {
                if let Some(n) = val.split_whitespace().next().and_then(|s| s.parse::<f32>().ok()) {
                    if n.is_finite() && n >= 0.0 {
                        energy = Some(n);
                    }
                }
            }
            _ => {}
        }
    }
    if !saw_percent {
        percent = -1.0;
    }
    BatteryInfo { percent, status, seconds_left: pick_seconds(status, empty, full), energy_wh: energy }
}

fn missing_info() -> BatteryInfo {
    BatteryInfo { percent: -1.0, status: BatteryStatus::Unknown, seconds_left: None, energy_wh: None }
}

pub fn read_battery() -> BatteryInfo {
    if let Some(info) = read_upower() {
        return info;
    }
    if let Some(info) = read_sysfs() {
        return info;
    }
    missing_info()
}

/// DisplayDevice и история за один коннект. Ошибка шины не паникует: история пустая, `error` заполнен.
#[derive(Clone, Debug)]
pub struct LiveReading {
    pub info: BatteryInfo,
    pub history: Vec<(u32, f64)>,
    pub error: String,
}

pub fn read_live() -> LiveReading {
    match zbus::blocking::Connection::system() {
        Ok(conn) => {
            let info = read_upower_conn(&conn).or_else(read_sysfs).unwrap_or_else(missing_info);
            let hist = read_history_conn(&conn);
            LiveReading { info, history: hist.points, error: hist.error }
        }
        Err(e) => LiveReading {
            info: read_sysfs().unwrap_or_else(missing_info),
            history: Vec::new(),
            error: e.to_string(),
        },
    }
}

/// `a(udu)` → точки (time, value). Пустой ответ — не ошибка. Сбой вызова — пустой vec и строка.
#[derive(Clone, Debug, PartialEq)]
pub struct HistoryRead {
    pub points: Vec<(u32, f64)>,
    pub error: String,
}

pub fn read_history() -> HistoryRead {
    match zbus::blocking::Connection::system() {
        Ok(conn) => read_history_conn(&conn),
        Err(e) => HistoryRead { points: Vec::new(), error: e.to_string() },
    }
}

fn read_history_conn(conn: &zbus::blocking::Connection) -> HistoryRead {
    match fetch_kind(conn, "charge") {
        Ok(pts) if !pts.is_empty() => HistoryRead { points: pts, error: String::new() },
        Ok(_) => match fetch_kind(conn, "rate") {
            Ok(pts) => HistoryRead { points: pts, error: String::new() },
            Err(e) => HistoryRead { points: Vec::new(), error: e },
        },
        Err(e_charge) => match fetch_kind(conn, "rate") {
            Ok(pts) if !pts.is_empty() => HistoryRead { points: pts, error: String::new() },
            Ok(_) => HistoryRead { points: Vec::new(), error: e_charge },
            Err(e_rate) => HistoryRead { points: Vec::new(), error: e_rate },
        },
    }
}

fn fetch_kind(conn: &zbus::blocking::Connection, kind: &str) -> Result<Vec<(u32, f64)>, String> {
    let msg = conn
        .call_method(
            Some(UPOWER_DEST),
            DISPLAY,
            Some(UPOWER_DEV),
            "GetHistory",
            &(kind, HISTORY_SPAN_SEC, HISTORY_POINTS),
        )
        .map_err(|e| e.to_string())?;
    if let Ok(rows) = msg.body().deserialize::<Vec<(u32, f64, u32)>>() {
        return Ok(rows.into_iter().filter(|(_, v, _)| v.is_finite()).map(|(t, v, _)| (t, v)).collect());
    }
    let owned = msg.body().deserialize::<OwnedValue>().map_err(|e| e.to_string())?;
    points_of(owned)
}

fn points_of(v: OwnedValue) -> Result<Vec<(u32, f64)>, String> {
    let items = Vec::<OwnedValue>::try_from(v).map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Ok(st) = Structure::try_from(item) else { continue };
        let Ok((time, value, _state)) = <(u32, f64, u32)>::try_from(st) else { continue };
        if value.is_finite() {
            out.push((time, value));
        }
    }
    Ok(out)
}

/// Нормализация в 0..=1 по времени и значению. Пустой вход — пустой vec.
pub fn parse_history(points: &[(u32, f64)]) -> Vec<(f32, f32)> {
    if points.is_empty() {
        return Vec::new();
    }
    let mut tmin = points[0].0;
    let mut tmax = points[0].0;
    let mut vmin = f64::INFINITY;
    let mut vmax = f64::NEG_INFINITY;
    for &(t, v) in points {
        tmin = tmin.min(t);
        tmax = tmax.max(t);
        if v.is_finite() {
            vmin = vmin.min(v);
            vmax = vmax.max(v);
        }
    }
    let tspan = f64::from(tmax.saturating_sub(tmin));
    let vspan = if vmin.is_finite() && vmax.is_finite() { vmax - vmin } else { 0.0 };
    let mut out = Vec::with_capacity(points.len());
    for &(t, v) in points {
        let x = if tspan > 0.0 {
            (f64::from(t.saturating_sub(tmin)) / tspan).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let y = if !v.is_finite() {
            0.0
        } else if !(vspan > 0.0) {
            0.5
        } else {
            ((v - vmin) / vspan).clamp(0.0, 1.0) as f32
        };
        out.push((x, y));
    }
    out
}

/// 11 точек: заряд примерно с 90% до 76% (демо-график).
pub fn demo_charge_curve() -> Vec<(u32, f64)> {
    vec![
        (0, 90.0),
        (3_600, 89.2),
        (7_200, 87.6),
        (10_800, 86.4),
        (14_400, 84.7),
        (18_000, 83.3),
        (21_600, 81.4),
        (25_200, 79.8),
        (28_800, 78.3),
        (32_400, 77.0),
        (36_000, 76.0),
    ]
}

/// `N9_BATTERY_CONFIG` — полный путь. Иначе `N9_CONFIG_DIR/battery-saver`
/// или `~/.config/n9/battery-saver`. Тот же файл, что пишет шторка (L2).
pub fn battery_config_path() -> PathBuf {
    if let Ok(p) = std::env::var("N9_BATTERY_CONFIG") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    if let Some(dir) = std::env::var_os("N9_CONFIG_DIR") {
        return PathBuf::from(dir).join("battery-saver");
    }
    let mut p = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp"));
    p.push(".config");
    p.push("n9");
    p.push("battery-saver");
    p
}

pub fn parse_powersave(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed == "1" {
        return true;
    }
    if trimmed == "0" {
        return false;
    }
    for raw in text.lines() {
        let line = strip_hash(raw).trim();
        if line.is_empty() {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        if k.trim() != "powersave" {
            continue;
        }
        match v.trim().trim_matches('"') {
            "true" | "True" | "TRUE" => return true,
            "false" | "False" | "FALSE" => return false,
            _ => {}
        }
    }
    false
}

pub fn format_powersave(on: bool) -> String {
    if on { "1\n".into() } else { "0\n".into() }
}

pub fn load_powersave() -> bool {
    match std::fs::read_to_string(battery_config_path()) {
        Ok(s) => parse_powersave(&s),
        Err(_) => false,
    }
}

/// Пишет только `battery-saver` и только если `mutations_allowed`. Яркость, sysfs и suspend не трогает.
pub fn save_powersave(on: bool) -> Result<(), String> {
    if !crate::nav::mutations_allowed() {
        return Ok(());
    }
    let path = battery_config_path();
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    std::fs::write(&path, format_powersave(on)).map_err(|e| e.to_string())
}

fn strip_hash(line: &str) -> &str {
    match line.find('#') {
        Some(i) => &line[..i],
        None => line,
    }
}

fn read_upower() -> Option<BatteryInfo> {
    let conn = zbus::blocking::Connection::system().ok()?;
    read_upower_conn(&conn)
}

fn read_upower_conn(conn: &zbus::blocking::Connection) -> Option<BatteryInfo> {
    let msg = conn
        .call_method(
            Some(UPOWER_DEST),
            DISPLAY,
            Some("org.freedesktop.DBus.Properties"),
            "GetAll",
            &(UPOWER_DEV,),
        )
        .ok()?;
    let props: HashMap<String, OwnedValue> = msg.body().deserialize().ok()?;
    if prop_bool(&props, "IsPresent") == Some(false) {
        return None;
    }
    let percent = prop_f64(&props, "Percentage")? as f32;
    let state = prop_u32(&props, "State").unwrap_or(0);
    let status = status_from_u32(state);
    let empty = prop_i64(&props, "TimeToEmpty").unwrap_or(0);
    let full = prop_i64(&props, "TimeToFull").unwrap_or(0);
    let energy = prop_f64(&props, "Energy").filter(|n| n.is_finite() && *n >= 0.0).map(|n| n as f32);
    let empty_s = (empty > 0).then_some(empty as u64);
    let full_s = (full > 0).then_some(full as u64);
    Some(BatteryInfo {
        percent,
        status,
        seconds_left: pick_seconds(status, empty_s, full_s),
        energy_wh: energy,
    })
}

/// Только чтение `capacity` и `status`. В sysfs батареи не пишем.
fn read_sysfs() -> Option<BatteryInfo> {
    let cap = std::fs::read_to_string(format!("{BAT_SYS}/capacity")).ok()?;
    let cap = cap.trim();
    if cap.is_empty() {
        return None;
    }
    let percent: f32 = cap.parse().ok()?;
    let st = std::fs::read_to_string(format!("{BAT_SYS}/status")).unwrap_or_default();
    let status = match st.trim() {
        "Charging" => BatteryStatus::Charging,
        "Discharging" => BatteryStatus::Discharging,
        "Full" => BatteryStatus::FullyCharged,
        "Not charging" => BatteryStatus::PendingCharge,
        "Empty" => BatteryStatus::Empty,
        _ => BatteryStatus::Unknown,
    };
    Some(BatteryInfo { percent, status, seconds_left: None, energy_wh: None })
}

fn split_colon(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    let (k, v) = line.split_once(':')?;
    Some((k.trim(), v.trim()))
}

fn parse_percent(v: &str) -> Option<f32> {
    let v = v.trim().trim_end_matches('%').trim();
    v.parse().ok()
}

fn status_from_str(v: &str) -> BatteryStatus {
    let key = v.trim().to_ascii_lowercase();
    match key.as_str() {
        "charging" => BatteryStatus::Charging,
        "discharging" => BatteryStatus::Discharging,
        "empty" => BatteryStatus::Empty,
        "fully-charged" | "fully charged" => BatteryStatus::FullyCharged,
        "pending-charge" | "pending charge" => BatteryStatus::PendingCharge,
        "pending-discharge" | "pending discharge" => BatteryStatus::PendingDischarge,
        _ => BatteryStatus::Unknown,
    }
}

fn status_from_u32(s: u32) -> BatteryStatus {
    match s {
        1 => BatteryStatus::Charging,
        2 => BatteryStatus::Discharging,
        3 => BatteryStatus::Empty,
        4 => BatteryStatus::FullyCharged,
        5 => BatteryStatus::PendingCharge,
        6 => BatteryStatus::PendingDischarge,
        _ => BatteryStatus::Unknown,
    }
}

/// Секунды и минуты переводим. Часы (`5.2 hours`) — `None`, как допускает контракт.
fn parse_duration(v: &str) -> Option<u64> {
    let v = v.trim().to_ascii_lowercase();
    if v.is_empty() || v == "unknown" || v.contains("hour") {
        return None;
    }
    let mut parts = v.split_whitespace();
    let n: f32 = parts.next()?.parse().ok()?;
    if !n.is_finite() || n <= 0.0 {
        return None;
    }
    let unit = parts.next().unwrap_or("seconds");
    let secs = if unit.starts_with("min") {
        n * 60.0
    } else if unit.starts_with("sec") {
        n
    } else if unit.starts_with("hour") {
        return None;
    } else {
        n
    };
    let secs = secs.round() as u64;
    (secs > 0).then_some(secs)
}

fn pick_seconds(status: BatteryStatus, empty: Option<u64>, full: Option<u64>) -> Option<u64> {
    match status {
        BatteryStatus::Charging | BatteryStatus::PendingCharge => full.or(empty),
        BatteryStatus::Discharging | BatteryStatus::PendingDischarge | BatteryStatus::Empty => empty.or(full),
        BatteryStatus::FullyCharged => None,
        BatteryStatus::Unknown => empty.or(full),
    }
}

fn prop_f64(m: &HashMap<String, OwnedValue>, k: &str) -> Option<f64> {
    as_f64(m.get(k)?)
}

fn prop_u32(m: &HashMap<String, OwnedValue>, k: &str) -> Option<u32> {
    as_u32(m.get(k)?)
}

fn prop_i64(m: &HashMap<String, OwnedValue>, k: &str) -> Option<i64> {
    as_i64(m.get(k)?)
}

fn prop_bool(m: &HashMap<String, OwnedValue>, k: &str) -> Option<bool> {
    let v = m.get(k)?.try_clone().ok()?;
    bool::try_from(v).ok()
}

fn as_f64(v: &OwnedValue) -> Option<f64> {
    let v = v.try_clone().ok()?;
    if let Ok(n) = f64::try_from(v.clone()) {
        return Some(n);
    }
    if let Ok(n) = i64::try_from(v.clone()) {
        return Some(n as f64);
    }
    if let Ok(n) = u32::try_from(v.clone()) {
        return Some(f64::from(n));
    }
    if let Ok(n) = i32::try_from(v.clone()) {
        return Some(f64::from(n));
    }
    u64::try_from(v).ok().map(|n| n as f64)
}

fn as_u32(v: &OwnedValue) -> Option<u32> {
    let v = v.try_clone().ok()?;
    if let Ok(n) = u32::try_from(v.clone()) {
        return Some(n);
    }
    if let Ok(n) = i32::try_from(v.clone()) {
        return u32::try_from(n).ok();
    }
    if let Ok(n) = u64::try_from(v.clone()) {
        return u32::try_from(n).ok();
    }
    i64::try_from(v).ok().and_then(|n| u32::try_from(n).ok())
}

fn as_i64(v: &OwnedValue) -> Option<i64> {
    let v = v.try_clone().ok()?;
    if let Ok(n) = i64::try_from(v.clone()) {
        return Some(n);
    }
    if let Ok(n) = i32::try_from(v.clone()) {
        return Some(i64::from(n));
    }
    if let Ok(n) = u32::try_from(v.clone()) {
        return Some(i64::from(n));
    }
    u64::try_from(v).ok().and_then(|n| i64::try_from(n).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_hours_discharging() {
        let text = "percentage: 76%\nstate: discharging\ntime to empty: 5.2 hours\n";
        let info = parse_upower_text(text);
        assert!((info.percent - 76.0).abs() < 0.01);
        assert_eq!(info.status, BatteryStatus::Discharging);
        assert_eq!(info.seconds_left, None);
        assert_eq!(status_label(info.status), "Разряжается");
    }

    #[test]
    fn time_to_empty_seconds() {
        let info = parse_upower_text("percentage: 10%\nstate: discharging\ntime to empty: 1800 seconds\n");
        assert_eq!(info.seconds_left, Some(1800));
        assert!((info.percent - 10.0).abs() < 0.01);
    }

    #[test]
    fn state_charging() {
        let info = parse_upower_text("state: charging\npercentage: 40%\ntime to full: 120 seconds\n");
        assert_eq!(info.status, BatteryStatus::Charging);
        assert!((info.percent - 40.0).abs() < 0.01);
        assert_eq!(info.seconds_left, Some(120));
        assert_eq!(status_label(BatteryStatus::FullyCharged), "Полностью заряжена");
        assert_eq!(status_label(BatteryStatus::Empty), "Пусто");
        assert_eq!(status_label(BatteryStatus::PendingCharge), "Ожидание заряда");
        assert_eq!(status_label(BatteryStatus::PendingDischarge), "Ожидание разряда");
        assert_eq!(status_label(BatteryStatus::Unknown), "Неизвестно");
    }

    #[test]
    fn hyphenated_states_and_energy() {
        let info = parse_upower_text("percentage: 100%\nstate: fully-charged\nenergy: 12.5 Wh\n");
        assert_eq!(info.status, BatteryStatus::FullyCharged);
        assert_eq!(info.seconds_left, None);
        assert_eq!(info.energy_wh, Some(12.5));
        let pending = parse_upower_text("state: pending-charge\npercentage: 80%\n");
        assert_eq!(pending.status, BatteryStatus::PendingCharge);
    }

    #[test]
    fn parse_history_monotonic_and_empty() {
        assert!(parse_history(&[]).is_empty());
        let up = [(1u32, 10.0f64), (2, 20.0), (5, 40.0)];
        let n = parse_history(&up);
        assert_eq!(n.len(), 3);
        assert!(n.windows(2).all(|w| w[1].1 + 1e-5 >= w[0].1));
        assert!((n[0].1 - 0.0).abs() < 1e-4);
        assert!((n[2].1 - 1.0).abs() < 1e-4);
        for (x, y) in &n {
            assert!((0.0..=1.0).contains(x), "{x}");
            assert!((0.0..=1.0).contains(y), "{y}");
        }
        let curve = parse_history(&demo_charge_curve());
        assert!((8..=12).contains(&curve.len()));
        for (x, y) in curve {
            assert!((0.0..=1.0).contains(&x));
            assert!((0.0..=1.0).contains(&y));
        }
    }

    #[test]
    fn powersave_toml_not_power() {
        assert!(!parse_powersave(""));
        assert!(parse_powersave("1\n"));
        assert!(!parse_powersave("0\n"));
        assert!(parse_powersave("powersave = true\n"));
        assert!(!parse_powersave("# powersave = true\n"));
        assert!(!parse_powersave("powersave = false\n"));
        assert!(parse_powersave("# note\npowersave = true\n"));
        assert_eq!(format_powersave(true), "1\n");
        assert_eq!(format_powersave(false), "0\n");
        assert!(!format_powersave(true).contains("power.toml"));
        if std::env::var_os("N9_BATTERY_CONFIG").is_none() && std::env::var_os("N9_CONFIG_DIR").is_none() {
            let path = battery_config_path();
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            assert_eq!(name, "battery-saver");
        }
    }
}
