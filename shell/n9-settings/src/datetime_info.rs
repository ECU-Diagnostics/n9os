//! Дата и время: чтение `timedatectl show`, запись через `org.freedesktop.timedate1`.
//! Нет системной шины — запасной путь только `timedatectl set-timezone` и `set-ntp`.
//! `SetLocalRTC`, `set-local-rtc`, reboot и `/etc` не используются.
//! Язык: `~/.config/n9/locale.toml` (`N9_LOCALE_CONFIG`) и рядом файл `locale` (`ru` / `en`).
//! Клавиатура: `~/.config/n9/keyboard.toml` (`N9_KEYBOARD_CONFIG`). После записи — `Reload` на `org.n9.Keyboard1`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use zbus::zvariant::OwnedValue;
use zbus::blocking::Connection;

const TD_DEST: &str = "org.freedesktop.timedate1";
const TD_PATH: &str = "/org/freedesktop/timedate1";
const TD_IFACE: &str = "org.freedesktop.timedate1";

const KB_DEST: &str = "org.n9.Keyboard1";
const KB_PATH: &str = "/org/n9/Keyboard";
const KB_IFACE: &str = "org.n9.Keyboard1";

/// Пояса для списка в настройках (Россия и UTC).
pub const TIMEZONES: &[&str] = &[
    "Europe/Kaliningrad",
    "Europe/Moscow",
    "Europe/Samara",
    "Asia/Yekaterinburg",
    "Asia/Omsk",
    "Asia/Krasnoyarsk",
    "Asia/Irkutsk",
    "Asia/Yakutsk",
    "Asia/Vladivostok",
    "Asia/Magadan",
    "Asia/Kamchatka",
    "UTC",
];

const DOW_RU: [&str; 7] = ["вс", "пн", "вт", "ср", "чт", "пт", "сб"];
const MONTH_RU: [&str; 12] = [
    "января",
    "февраля",
    "марта",
    "апреля",
    "мая",
    "июня",
    "июля",
    "августа",
    "сентября",
    "октября",
    "ноября",
    "декабря",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DateTimeInfo {
    pub timezone: String,
    pub ntp: bool,
    pub ntp_synchronized: bool,
    pub local_rtc: bool,
    pub time: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocaleConfig {
    /// Только `ru_RU.UTF-8` или `en_US.UTF-8`.
    pub lang: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyboardConfig {
    /// Подмножество `ru` и `us`, минимум одна, порядок из файла.
    pub layouts: Vec<String>,
    pub current: String,
}

fn empty_info() -> DateTimeInfo {
    DateTimeInfo {
        timezone: "—".to_string(),
        ntp: false,
        ntp_synchronized: false,
        local_rtc: false,
        time: "—".to_string(),
    }
}

/// Ключи `timedatectl show`: Timezone, NTP, NTPSynchronized, LocalRTC, TimeUSec.
/// Булево: yes / true / on. Пустой текст — timezone «—», ntp false, time «—».
pub fn parse_timedatectl_show(text: &str) -> DateTimeInfo {
    let mut info = empty_info();
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = v.trim();
        match k.trim() {
            "Timezone" => info.timezone = if v.is_empty() { "—".into() } else { v.to_string() },
            "NTP" => info.ntp = parse_bool(v),
            "NTPSynchronized" => info.ntp_synchronized = parse_bool(v),
            "LocalRTC" => info.local_rtc = parse_bool(v),
            "TimeUSec" => info.time = if v.is_empty() { "—".into() } else { v.to_string() },
            _ => {}
        }
    }
    info
}

fn parse_bool(v: &str) -> bool {
    matches!(v.to_ascii_lowercase().as_str(), "yes" | "true" | "on")
}

/// `timedatectl show`. Если команды нет — поля по умолчанию, без паники. Шину не открывает.
pub fn read_datetime() -> DateTimeInfo {
    match Command::new("timedatectl").arg("show").output() {
        Ok(out) => parse_timedatectl_show(&String::from_utf8_lossy(&out.stdout)),
        Err(_) => empty_info(),
    }
}

pub fn demo_time() -> DateTimeInfo {
    DateTimeInfo {
        timezone: "Asia/Yekaterinburg".to_string(),
        ntp: true,
        ntp_synchronized: true,
        local_rtc: false,
        time: "вс, 25 октября 2026, 12:00".to_string(),
    }
}

/// `Area/City` (можно глубже) или `UTC`. Пробелы и `..` — ошибка, шина не вызывается.
pub fn validate_timezone(tz: &str) -> Result<(), String> {
    if tz_ok(tz) {
        Ok(())
    } else {
        Err("Недопустимый часовой пояс".into())
    }
}

fn tz_ok(tz: &str) -> bool {
    if tz == "UTC" {
        return true;
    }
    if tz.is_empty() || tz.len() > 128 || tz.contains("..") || tz.chars().any(|c| c.is_whitespace()) {
        return false;
    }
    let mut parts = tz.split('/');
    let (Some(first), Some(second)) = (parts.next(), parts.next()) else {
        return false;
    };
    tz_part(first) && tz_part(second) && parts.all(tz_part)
}

fn tz_part(part: &str) -> bool {
    let mut chars = part.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '+' || c == '-')
}

/// Список для UI: зашитые пояса и текущий, если его ещё нет и он допустим.
pub fn timezone_choices(current: &str) -> Vec<String> {
    let mut zones: Vec<String> = TIMEZONES.iter().map(|s| (*s).to_string()).collect();
    if validate_timezone(current).is_ok() && !zones.iter().any(|z| z == current) {
        zones.insert(0, current.to_string());
    }
    zones
}

/// Уже русская строка без даты `YYYY-MM-DD` остаётся как есть. Иначе «вс, 25 октября 2026, 12:00».
pub fn format_time_ru(raw: &str) -> String {
    let raw = raw.trim();
    if raw.is_empty() || raw == "—" {
        return "—".into();
    }
    format_parsed(raw).unwrap_or_else(|| raw.to_string())
}

fn format_parsed(raw: &str) -> Option<String> {
    let (y, m, d) = find_ymd(raw)?;
    let (hh, mm) = find_hm(raw)?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 {
        return None;
    }
    let wd = weekday(y, m as i32, d as i32)?;
    let month = MONTH_RU.get((m as usize).wrapping_sub(1))?;
    Some(format!("{}, {d} {month} {y}, {hh:02}:{mm:02}", DOW_RU[wd]))
}

fn find_ymd(raw: &str) -> Option<(i32, u32, u32)> {
    let b = raw.as_bytes();
    if b.len() < 10 {
        return None;
    }
    let mut i = 0;
    while i + 10 <= b.len() {
        if b[i + 4] == b'-' && b[i + 7] == b'-' && b[i..i + 4].iter().all(u8::is_ascii_digit) && b[i + 5..i + 7].iter().all(u8::is_ascii_digit)
            && b[i + 8..i + 10].iter().all(u8::is_ascii_digit)
        {
            let y: i32 = raw[i..i + 4].parse().ok()?;
            let m: u32 = raw[i + 5..i + 7].parse().ok()?;
            let d: u32 = raw[i + 8..i + 10].parse().ok()?;
            return Some((y, m, d));
        }
        i += 1;
    }
    None
}

fn find_hm(raw: &str) -> Option<(u32, u32)> {
    let b = raw.as_bytes();
    if b.len() < 5 {
        return None;
    }
    let mut i = 0;
    while i + 5 <= b.len() {
        if b[i + 2] == b':' && b[i..i + 2].iter().all(u8::is_ascii_digit) && b[i + 3..i + 5].iter().all(u8::is_ascii_digit) {
            let hh: u32 = raw[i..i + 2].parse().ok()?;
            let mm: u32 = raw[i + 3..i + 5].parse().ok()?;
            return Some((hh, mm));
        }
        i += 1;
    }
    None
}

/// 0 = воскресенье. Годы вне 1970..=2100 не угадываем.
fn weekday(y: i32, m: i32, d: i32) -> Option<usize> {
    if !(1970..=2100).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let t = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let yy = if m < 3 { y - 1 } else { y };
    let w = (yy + yy / 4 - yy / 100 + yy / 400 + t[(m - 1) as usize] + d).rem_euclid(7);
    Some(w as usize)
}

/// `SetTimezone(tz, false)`. При `!mutations_allowed` — `Ok` и шина не открывается.
pub fn set_timezone(tz: &str) -> Result<(), String> {
    if !crate::nav::mutations_allowed() {
        return Ok(());
    }
    validate_timezone(tz)?;
    match Connection::system() {
        Ok(conn) => {
            conn.call_method(Some(TD_DEST), TD_PATH, Some(TD_IFACE), "SetTimezone", &(tz, false)).map_err(human_bus)?;
            Ok(())
        }
        Err(_) => timedatectl(&["set-timezone", tz]),
    }
}

/// `SetNTP(on, false)`. При `!mutations_allowed` — `Ok` и шина не открывается.
pub fn set_ntp(on: bool) -> Result<(), String> {
    if !crate::nav::mutations_allowed() {
        return Ok(());
    }
    match Connection::system() {
        Ok(conn) => {
            conn.call_method(Some(TD_DEST), TD_PATH, Some(TD_IFACE), "SetNTP", &(on, false)).map_err(human_bus)?;
            Ok(())
        }
        Err(_) => timedatectl(if on { &["set-ntp", "true"] } else { &["set-ntp", "false"] }),
    }
}

/// `SetTime(us, false, false)` только когда NTP точно выключен.
/// Иначе ошибка, метод не вызывается. Демо — `Ok` без шины.
/// Парсер и страница это не вызывают.
pub fn set_time_unix(us: i64) -> Result<(), String> {
    if !crate::nav::mutations_allowed() {
        return Ok(());
    }
    if ntp_enabled()? {
        return Err("Сеть устанавливает время, ручное изменение отключено".into());
    }
    let conn = Connection::system().map_err(|_| "Нет системной шины: время не изменено".to_string())?;
    conn.call_method(Some(TD_DEST), TD_PATH, Some(TD_IFACE), "SetTime", &(us, false, false)).map_err(human_bus)?;
    Ok(())
}

fn human_bus(e: zbus::Error) -> String {
    let s = e.to_string();
    if s.contains("AccessDenied") || s.contains("Access denied") || s.contains("Interactive") || s.contains("NotAuthorized") {
        "Нет прав изменить дату и время".into()
    } else if s.is_empty() {
        "Не удалось изменить дату и время".into()
    } else {
        s
    }
}

/// Запасной путь, только если системная шина недоступна. Не `set-time` и не `set-local-rtc`.
fn timedatectl(args: &[&str]) -> Result<(), String> {
    let out = Command::new("timedatectl")
        .arg("--no-ask-password")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    let err = err.trim();
    if err.is_empty() {
        Err("Не удалось изменить дату и время".into())
    } else {
        Err(err.to_string())
    }
}

/// Не зовёт `SetTime`. Нет данных — ошибка, а не «NTP выключен».
fn ntp_enabled() -> Result<bool, String> {
    if let Ok(conn) = Connection::system() {
        if let Ok(on) = ntp_from_bus(&conn) {
            return Ok(on);
        }
    }
    ntp_from_show()
}

fn ntp_from_bus(conn: &Connection) -> Result<bool, String> {
    let msg = conn
        .call_method(Some(TD_DEST), TD_PATH, Some("org.freedesktop.DBus.Properties"), "GetAll", &(TD_IFACE,))
        .map_err(|e| e.to_string())?;
    let props: HashMap<String, OwnedValue> = msg.body().deserialize().map_err(|e| e.to_string())?;
    let v = props.get("NTP").ok_or_else(|| "Нет свойства NTP".to_string())?;
    let v = v.try_clone().map_err(|e| e.to_string())?;
    bool::try_from(v).map_err(|e| e.to_string())
}

fn ntp_from_show() -> Result<bool, String> {
    let out = Command::new("timedatectl").arg("show").output().map_err(|_| "Не удалось проверить NTP".to_string())?;
    if !out.status.success() {
        return Err("Не удалось проверить NTP".into());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('=') {
            if k.trim() == "NTP" {
                return Ok(parse_bool(v.trim()));
            }
        }
    }
    Err("Не удалось проверить NTP".into())
}

pub fn locale_label(lang: &str) -> &'static str {
    if lang == "en_US.UTF-8" {
        "Английский"
    } else {
        "Русский"
    }
}

pub fn layout_label(code: &str) -> &'static str {
    if code == "us" {
        "Английская (США)"
    } else {
        "Русская"
    }
}

pub fn keyboard_summary(cfg: &KeyboardConfig) -> String {
    let cfg = normalize_keyboard(&cfg.layouts, &cfg.current);
    cfg.layouts.iter().map(|code| layout_label(code)).collect::<Vec<_>>().join(", ")
}

pub fn locale_config_path() -> PathBuf {
    config_path("N9_LOCALE_CONFIG", "locale.toml")
}

pub fn keyboard_config_path() -> PathBuf {
    config_path("N9_KEYBOARD_CONFIG", "keyboard.toml")
}

pub fn parse_locale(text: &str) -> LocaleConfig {
    let mut lang = "ru_RU.UTF-8".to_string();
    for raw in text.lines() {
        let line = strip_comment(raw).trim();
        let Some((k, v)) = line.split_once('=') else { continue };
        if k.trim() != "lang" {
            continue;
        }
        let v = unquote(v.trim());
        if v == "ru_RU.UTF-8" || v == "en_US.UTF-8" {
            lang = v;
        }
    }
    LocaleConfig { lang }
}

pub fn format_locale(cfg: &LocaleConfig) -> String {
    let lang = if cfg.lang == "en_US.UTF-8" { "en_US.UTF-8" } else { "ru_RU.UTF-8" };
    format!("lang = \"{lang}\"\n")
}

pub fn load_locale() -> LocaleConfig {
    read_parse(&locale_config_path(), parse_locale)
}

pub fn save_locale(cfg: &LocaleConfig) -> Result<(), String> {
    let path = locale_config_path();
    let lang = if cfg.lang == "en_US.UTF-8" { "en_US.UTF-8" } else { "ru_RU.UTF-8" };
    write_config(&path, &format_locale(&LocaleConfig { lang: lang.to_string() }))?;
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            publish_locale_pref(dir, lang)?;
        }
    }
    Ok(())
}

/// Файл `locale` (не toml) в каталоге `locale.toml`: `en\n` или `ru\n`.
/// `en_US` / `en_US.UTF-8` → `en`. de и прочее → `ru` (в toml по-прежнему `ru_RU.UTF-8`).
pub fn publish_locale_pref(dir: impl AsRef<Path>, lang: &str) -> Result<(), String> {
    let dir = dir.as_ref();
    if dir.as_os_str().is_empty() {
        return Err("пустой каталог".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("locale"), locale_pref_body(lang)).map_err(|e| e.to_string())
}

fn locale_pref_body(lang: &str) -> &'static str {
    let lang = lang.trim();
    if lang == "en" || lang == "en_US" || lang == "en_US.UTF-8" {
        "en\n"
    } else {
        "ru\n"
    }
}

pub fn parse_keyboard(text: &str) -> KeyboardConfig {
    let mut layouts: Option<Vec<String>> = None;
    let mut current = String::new();
    for raw in text.lines() {
        let line = strip_comment(raw).trim();
        let Some((k, v)) = line.split_once('=') else { continue };
        match k.trim() {
            "layouts" => layouts = Some(parse_string_array(v.trim())),
            "current" => current = unquote(v.trim()),
            _ => {}
        }
    }
    normalize_keyboard(layouts.as_deref().unwrap_or(&[]), &current)
}

pub fn normalize_keyboard(layouts: &[String], current: &str) -> KeyboardConfig {
    let mut out = Vec::new();
    for code in layouts {
        if (code == "ru" || code == "us") && !out.iter().any(|have: &String| have == code) {
            out.push(code.clone());
        }
    }
    if out.is_empty() {
        out.push("ru".into());
    }
    let current = if out.iter().any(|code| code == current) { current.to_string() } else { out[0].clone() };
    KeyboardConfig { layouts: out, current }
}

pub fn format_keyboard(cfg: &KeyboardConfig) -> String {
    let cfg = normalize_keyboard(&cfg.layouts, &cfg.current);
    let body = cfg.layouts.iter().map(|code| format!("\"{code}\"")).collect::<Vec<_>>().join(", ");
    format!("layouts = [{body}]\ncurrent = \"{}\"\n", cfg.current)
}

pub fn load_keyboard() -> KeyboardConfig {
    read_parse(&keyboard_config_path(), parse_keyboard)
}

pub fn save_keyboard(cfg: &KeyboardConfig) -> Result<(), String> {
    let cfg = normalize_keyboard(&cfg.layouts, &cfg.current);
    write_config(&keyboard_config_path(), &format_keyboard(&cfg))
}

/// Сессия: имя `org.n9.Keyboard1`, путь `/org/n9/Keyboard`, метод `Reload` без аргументов.
/// Нет имени или ошибка метода — `Err` (страница это не считает ошибкой и не откатывает файл).
/// Содержимое клавиатуры не логируется. При `!mutations_allowed` сразу `Ok`, шина не открывается.
pub fn try_reload_keyboard() -> Result<(), String> {
    if !crate::nav::mutations_allowed() {
        return Ok(());
    }
    let conn = Connection::session().map_err(|e| e.to_string())?;
    if !session_name_owned(&conn, KB_DEST)? {
        return Err("нет org.n9.Keyboard1".into());
    }
    conn.call_method(Some(KB_DEST), KB_PATH, Some(KB_IFACE), "Reload", &()).map_err(|e| e.to_string())?;
    Ok(())
}

fn session_name_owned(conn: &Connection, name: &str) -> Result<bool, String> {
    let msg = conn
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "NameHasOwner",
            &(name,),
        )
        .map_err(|e| e.to_string())?;
    msg.body().deserialize::<bool>().map_err(|e| e.to_string())
}

fn read_parse<T>(path: &Path, parse: fn(&str) -> T) -> T {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text),
        Err(_) => parse(""),
    }
}

fn write_config(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    std::fs::write(path, text).map_err(|e| e.to_string())
}

fn config_path(var: &str, name: &str) -> PathBuf {
    if let Ok(path) = std::env::var(var) {
        if !path.is_empty() {
            return PathBuf::from(path);
        }
    }
    let mut path = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp"));
    path.push(".config");
    path.push("n9");
    path.push(name);
    path
}

fn unquote(value: &str) -> String {
    let bytes = value.as_bytes();
    if bytes.len() >= 2 {
        let q = bytes[0];
        if (q == b'"' || q == b'\'') && bytes[bytes.len() - 1] == q {
            return value[1..value.len() - 1].to_string();
        }
    }
    value.to_string()
}

fn parse_string_array(raw: &str) -> Vec<String> {
    let inner = raw.trim().strip_prefix('[').and_then(|rest| rest.strip_suffix(']')).unwrap_or(raw.trim());
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_str = false;
    let mut esc = false;
    for ch in inner.chars() {
        if in_str {
            if esc {
                cur.push(ch);
                esc = false;
            } else if ch == '\\' {
                esc = true;
            } else if ch == '"' {
                in_str = false;
                out.push(std::mem::take(&mut cur));
            } else {
                cur.push(ch);
            }
        } else if ch == '"' {
            in_str = true;
        }
    }
    out
}

fn strip_comment(line: &str) -> &str {
    let mut in_str = false;
    let mut esc = false;
    for (i, ch) in line.char_indices() {
        if in_str {
            if esc {
                esc = false;
            } else if ch == '\\' {
                esc = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        if ch == '"' {
            in_str = true;
        } else if ch == '#' {
            return &line[..i];
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_show_fixture() {
        let text = "\
Timezone=Asia/Yekaterinburg
NTP=yes
NTPSynchronized=true
LocalRTC=no
TimeUSec=вс, 25 октября 2026, 12:00
";
        let info = parse_timedatectl_show(text);
        assert_eq!(info.timezone, "Asia/Yekaterinburg");
        assert!(info.ntp);
        assert!(info.ntp_synchronized);
        assert!(!info.local_rtc);
        assert_eq!(info.time, "вс, 25 октября 2026, 12:00");
    }

    #[test]
    fn parse_show_empty_and_on() {
        let info = parse_timedatectl_show("");
        assert_eq!(info.timezone, "—");
        assert!(!info.ntp);
        assert!(!info.ntp_synchronized);
        assert!(!info.local_rtc);
        assert_eq!(info.time, "—");

        let info = parse_timedatectl_show("NTP=on\nLocalRTC=yes\nTimezone=\nTimeUSec=\n");
        assert!(info.ntp);
        assert!(info.local_rtc);
        assert_eq!(info.timezone, "—");
        assert_eq!(info.time, "—");
    }

    #[test]
    fn timezone_accepts_area_city_rejects_junk() {
        assert!(validate_timezone("Asia/Yekaterinburg").is_ok());
        assert!(validate_timezone("Europe/Moscow").is_ok());
        assert!(validate_timezone("UTC").is_ok());
        assert!(validate_timezone("America/Argentina/Buenos_Aires").is_ok());
        for bad in ["", "Europe", "Europe/Mos cow", "Foo/../Bar", "../etc/passwd", "/Etc/UTC", "UTC/..", "a b/c", "Etc/UTC/../../x"] {
            assert!(validate_timezone(bad).is_err(), "{bad}");
        }
        for zone in TIMEZONES {
            assert!(validate_timezone(zone).is_ok(), "{zone}");
        }
    }

    #[test]
    fn zones_keep_list_and_extra_current() {
        let same = timezone_choices("Asia/Yekaterinburg");
        assert_eq!(same.iter().filter(|z| z.as_str() == "Asia/Yekaterinburg").count(), 1);
        assert!(same.iter().any(|z| z == "UTC"));
        let extra = timezone_choices("America/Adak");
        assert_eq!(extra[0], "America/Adak");
        assert!(!timezone_choices("—").iter().any(|z| z == "—"));
        assert!(!timezone_choices("../etc/passwd").iter().any(|z| z.contains("..")));
    }

    #[test]
    fn format_systemd_stamp_and_demo_line() {
        assert_eq!(format_time_ru("Sun 2026-10-25 12:00:00 YEKT"), "вс, 25 октября 2026, 12:00");
        assert_eq!(format_time_ru("вс, 25 октября 2026, 12:00"), "вс, 25 октября 2026, 12:00");
        assert_eq!(format_time_ru("—"), "—");
        let demo = demo_time();
        assert_eq!(demo.timezone, "Asia/Yekaterinburg");
        assert!(demo.ntp);
        assert_eq!(demo.time, "вс, 25 октября 2026, 12:00");
    }

    #[test]
    fn locale_parse_ru_en_only() {
        assert_eq!(parse_locale("lang = \"ru_RU.UTF-8\"\n").lang, "ru_RU.UTF-8");
        assert_eq!(parse_locale("lang = \"en_US.UTF-8\"\n").lang, "en_US.UTF-8");
        assert_eq!(parse_locale("lang = \"de_DE.UTF-8\"\n").lang, "ru_RU.UTF-8");
        assert_eq!(parse_locale("").lang, "ru_RU.UTF-8");
        assert_eq!(format_locale(&parse_locale("lang = \"en_US.UTF-8\"\n")), "lang = \"en_US.UTF-8\"\n");
    }

    #[test]
    fn keyboard_drops_de() {
        let mixed = parse_keyboard("layouts = [\"de\", \"ru\", \"us\"]\ncurrent = \"us\"\n");
        assert_eq!(mixed.layouts, vec!["ru".to_string(), "us".to_string()]);
        assert_eq!(mixed.current, "us");
        assert!(!mixed.layouts.iter().any(|code| code == "de"));

        let only_de = parse_keyboard("layouts = [\"de\"]\ncurrent = \"de\"\n");
        assert_eq!(only_de.layouts, vec!["ru".to_string()]);
        assert_eq!(only_de.current, "ru");

        let text = format_keyboard(&mixed);
        assert!(!text.contains("de"));
        assert_eq!(parse_keyboard(&text), mixed);
        assert_eq!(normalize_keyboard(&[], "de").layouts, vec!["ru".to_string()]);
    }

    #[test]
    fn publish_locale_pref_en_us_writes_en() {
        let dir = std::env::temp_dir().join(format!(
            "n9-locale-pref-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let _guard = TmpDir(dir.clone());
        publish_locale_pref(&dir, "en_US").unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("locale")).unwrap(), "en\n");
        assert!(!dir.join("locale.toml").exists());
        publish_locale_pref(&dir, "en_US.UTF-8").unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("locale")).unwrap(), "en\n");
        publish_locale_pref(&dir, "ru_RU.UTF-8").unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("locale")).unwrap(), "ru\n");
        publish_locale_pref(&dir, "de_DE.UTF-8").unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("locale")).unwrap(), "ru\n");
        assert_eq!(parse_locale("lang = \"de_DE.UTF-8\"\n").lang, "ru_RU.UTF-8");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reload_keyboard_demo_does_not_connect() {
        let _env = EnvRestore::set("N9_DEMO", "1");
        assert!(!crate::nav::mutations_allowed());
        assert!(try_reload_keyboard().is_ok());
    }

    struct TmpDir(std::path::PathBuf);
    impl Drop for TmpDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct EnvRestore {
        key: &'static str,
        prev: Option<std::ffi::OsString>,
    }

    impl EnvRestore {
        fn set(key: &'static str, value: &str) -> Self {
            let prev = std::env::var_os(key);
            std::env::set_var(key, value);
            Self { key, prev }
        }
    }

    impl Drop for EnvRestore {
        fn drop(&mut self) {
            match self.prev.take() {
                Some(v) => std::env::set_var(self.key, v),
                None => std::env::remove_var(self.key),
            }
        }
    }
}
