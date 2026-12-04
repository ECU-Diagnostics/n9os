//! Яркость, автоблокировка и экранные флаги: `power.toml`, sysfs подсветки, `SetBrightness`.
//! n9-powerd читает тот же файл через serde и неизвестные ключи игнорирует, отсутствующие
//! берёт по умолчанию. Поэтому запись сливает свои ключи в уже существующий текст.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use zbus::zvariant::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct PowerConfig {
    /// `"light"` или `"dark"`. Пустой файл → light. На запись иное значение становится light.
    pub theme: String,
    /// В памяти 0..1. При записи в файл и sysfs зажимается в 0.02..1.
    pub brightness: f32,
    pub screen_timeout_secs: u32,
    pub auto_brightness: bool,
    pub night_color: bool,
    pub night_temp: u32,
    pub font_scale: f32,
}

pub const TIMEOUT_CHOICES: [u32; 7] = [15, 30, 60, 120, 300, 600, 0];
pub const FONT_CHOICES: [f32; 3] = [1.0, 1.15, 1.30];
pub const FONT_LABELS: [&str; 3] = ["100%", "115%", "130%"];
pub const NIGHT_TEMPS: [u32; 4] = [2700, 3500, 4500, 6500];

const BL_DIR: &str = "/sys/class/backlight/backlight";
const IIO_ROOT: &str = "/sys/bus/iio/devices";

/// Ключи, которые пишет n9-settings. Остальные строки файла не трогаем.
const OWNED_KEYS: [&str; 8] = [
    "theme",
    "brightness",
    "screen_timeout_secs",
    "off_timeout_s",
    "auto_brightness",
    "night_color",
    "night_temp",
    "font_scale",
];

pub fn timeout_label(secs: u32) -> &'static str {
    match secs {
        15 => "15 секунд",
        30 => "30 секунд",
        60 => "1 минута",
        120 => "2 минуты",
        300 => "5 минут",
        600 => "10 минут",
        0 => "Никогда",
        _ => "30 секунд",
    }
}

fn defaults() -> PowerConfig {
    PowerConfig {
        theme: "light".into(),
        brightness: 0.6,
        screen_timeout_secs: 30,
        auto_brightness: false,
        night_color: false,
        night_temp: 3500,
        font_scale: 1.0,
    }
}

fn theme_token(theme: &str) -> &'static str {
    if theme == "dark" { "dark" } else { "light" }
}

fn canonical_font(v: f32) -> f32 {
    if !v.is_finite() {
        return 1.0;
    }
    for s in FONT_CHOICES {
        if (v - s).abs() < 0.02 {
            return s;
        }
    }
    if (0.5..=3.0).contains(&v) { v } else { 1.0 }
}

fn night_for_write(k: u32) -> u32 {
    if k == 0 { 3500 } else { k }
}

fn bare(v: &str) -> &str {
    let v = v.trim();
    let v = if v.len() >= 2 {
        let b = v.as_bytes();
        if (b[0] == b'"' && b[v.len() - 1] == b'"') || (b[0] == b'\'' && b[v.len() - 1] == b'\'') {
            &v[1..v.len() - 1]
        } else {
            v
        }
    } else {
        v
    };
    v.trim()
}

fn split_key(line: &str) -> Option<(&str, &str)> {
    let line = strip_comment(line).trim();
    if line.is_empty() || line.starts_with('[') {
        return None;
    }
    let (k, v) = line.split_once('=')?;
    let key = k.trim();
    if key.is_empty() || key.chars().any(char::is_whitespace) {
        return None;
    }
    Some((key, v.trim()))
}

fn owned_index(key: &str) -> Option<usize> {
    OWNED_KEYS.iter().position(|k| *k == key)
}

fn own_line(key: &str, c: &PowerConfig) -> String {
    let b = c.brightness.clamp(0.02, 1.0);
    let font = canonical_font(c.font_scale);
    match key {
        "theme" => format!("theme = \"{}\"", theme_token(&c.theme)),
        "brightness" => format!("brightness = {b:.2}"),
        "screen_timeout_secs" => format!("screen_timeout_secs = {}", c.screen_timeout_secs),
        "off_timeout_s" => format!("off_timeout_s = {}", c.screen_timeout_secs),
        "auto_brightness" => format!("auto_brightness = {}", if c.auto_brightness { "true" } else { "false" }),
        "night_color" => format!("night_color = {}", if c.night_color { "true" } else { "false" }),
        "night_temp" => format!("night_temp = {}", night_for_write(c.night_temp)),
        "font_scale" => format!("font_scale = {font:.2}"),
        _ => String::new(),
    }
}

/// Пустой текст → light, яркость 0.6, таймаут 30, автояркость выкл, ночной выкл, 3500 K, шрифт 1.0.
/// `theme = "light"` и `"dark"` сохраняются. `off_timeout_s` берётся, только если нет `screen_timeout_secs`.
pub fn parse_power_toml(text: &str) -> PowerConfig {
    let mut cfg = defaults();
    let mut saw_screen = false;
    let mut off_timeout: Option<u32> = None;
    for raw in text.lines() {
        let Some((key, val)) = split_key(raw) else { continue };
        let bare_v = bare(val);
        match key {
            "theme" => {
                if bare_v == "dark" || bare_v == "light" {
                    cfg.theme = bare_v.to_string();
                }
            }
            "brightness" => {
                if let Ok(n) = bare_v.parse::<f32>() {
                    if n.is_finite() {
                        cfg.brightness = n.clamp(0.0, 1.0);
                    }
                }
            }
            "screen_timeout_secs" => {
                if let Ok(n) = bare_v.parse::<u32>() {
                    cfg.screen_timeout_secs = n;
                    saw_screen = true;
                }
            }
            "off_timeout_s" => {
                if let Ok(n) = bare_v.parse::<u64>() {
                    off_timeout = Some(u32::try_from(n).unwrap_or(u32::MAX));
                }
            }
            "auto_brightness" => {
                if bare_v == "true" {
                    cfg.auto_brightness = true;
                } else if bare_v == "false" {
                    cfg.auto_brightness = false;
                }
            }
            "night_color" => {
                if bare_v == "true" {
                    cfg.night_color = true;
                } else if bare_v == "false" {
                    cfg.night_color = false;
                }
            }
            "night_temp" => {
                if let Ok(n) = bare_v.parse::<u32>() {
                    if n > 0 {
                        cfg.night_temp = n;
                    }
                }
            }
            "font_scale" => {
                if let Ok(n) = bare_v.parse::<f32>() {
                    cfg.font_scale = canonical_font(n);
                }
            }
            _ => {}
        }
    }
    if !saw_screen {
        if let Some(off) = off_timeout {
            cfg.screen_timeout_secs = off;
        }
    }
    cfg
}

/// Только свои ключи, без чужих строк. Яркость с двумя знаками, `off_timeout_s` = таймаут экрана.
pub fn format_power_toml(c: &PowerConfig) -> String {
    merge_power_toml("", c)
}

/// Вписывает свои ключи в существующий текст. Чужие строки (`allow_suspend`, `dim_percent`, …) остаются.
pub fn merge_power_toml(existing: &str, c: &PowerConfig) -> String {
    let mut seen = [false; OWNED_KEYS.len()];
    let mut out = String::new();
    for raw in existing.split_inclusive('\n') {
        let body = raw.trim_end_matches(['\n', '\r']);
        if let Some((key, _)) = split_key(body) {
            if let Some(i) = owned_index(key) {
                if !seen[i] {
                    out.push_str(&own_line(key, c));
                    out.push('\n');
                    seen[i] = true;
                }
                continue;
            }
        }
        out.push_str(body);
        if raw.ends_with('\n') {
            out.push('\n');
        }
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    for (i, key) in OWNED_KEYS.iter().enumerate() {
        if !seen[i] {
            out.push_str(&own_line(key, c));
            out.push('\n');
        }
    }
    out
}

pub fn config_path() -> PathBuf {
    if let Ok(p) = std::env::var("N9_POWER_CONFIG") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    home_file("power.toml")
}

pub fn load() -> PowerConfig {
    match std::fs::read_to_string(config_path()) {
        Ok(s) => parse_power_toml(&s),
        Err(_) => parse_power_toml(""),
    }
}

/// Читает текущий файл и переписывает только свои ключи. Нет файла — создаёт каталог и пишет свои.
/// Страница зовёт это только при `mutations_allowed()`.
pub fn save(c: &PowerConfig) -> Result<(), String> {
    let path = config_path();
    let existing = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.to_string()),
    };
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    std::fs::write(&path, merge_power_toml(&existing, c)).map_err(|e| e.to_string())?;
    publish_prefs(c)
}

/// Каталог предпочтений оболочки. Непустой `N9_CONFIG_DIR`, иначе `~/.config/n9`.
pub fn pref_dir() -> PathBuf {
    if let Ok(d) = std::env::var("N9_CONFIG_DIR") {
        if !d.is_empty() {
            return PathBuf::from(d);
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(home).join(".config/n9")
}

fn font_pref_body(v: f32) -> &'static str {
    let v = canonical_font(v);
    let mut best = 0usize;
    let mut best_d = f32::MAX;
    for (i, s) in FONT_CHOICES.iter().enumerate() {
        let d = (v - *s).abs();
        if d < best_d {
            best_d = d;
            best = i;
        }
    }
    ["1.00\n", "1.15\n", "1.30\n"][best]
}

/// Целиком переписывает `theme`, `night`, `night-temp`, `font-scale`. Не дописывает.
pub fn publish_prefs_to(dir: &Path, c: &PowerConfig) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let theme = if c.theme == "dark" { "dark = true\n" } else { "dark = false\n" };
    let night = if c.night_color { "1\n" } else { "0\n" };
    let temp = format!("{}\n", night_for_write(c.night_temp));
    std::fs::write(dir.join("theme"), theme).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("night"), night).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("night-temp"), temp).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("font-scale"), font_pref_body(c.font_scale)).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn publish_prefs(c: &PowerConfig) -> Result<(), String> {
    publish_prefs_to(&pref_dir(), c)
}

pub fn read_backlight() -> Option<f32> {
    let dir = Path::new(BL_DIR);
    let max: f32 = std::fs::read_to_string(dir.join("max_brightness")).ok()?.trim().parse().ok()?;
    if max <= 0.0 {
        return None;
    }
    let cur: f32 = std::fs::read_to_string(dir.join("brightness")).ok()?.trim().parse().ok()?;
    Some((cur / max).clamp(0.0, 1.0))
}

/// Нет каталога подсветки — `Ok` и ничего не пишем.
pub fn write_backlight(v: f32) -> Result<(), String> {
    let dir = Path::new(BL_DIR);
    if !dir.exists() {
        return Ok(());
    }
    let max_txt = match std::fs::read_to_string(dir.join("max_brightness")) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.to_string()),
    };
    let max: u32 = match max_txt.trim().parse::<u32>() {
        Ok(m) if m > 0 => m,
        _ => return Ok(()),
    };
    let v = v.clamp(0.02, 1.0);
    let raw = ((v * max as f32).round() as u32).clamp(1, max);
    match std::fs::write(dir.join("brightness"), raw.to_string()) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

/// Сессионная шина `org.n9.Power1` `/org/n9/Power` `SetBrightness(d)`.
/// Другие методы интерфейса не вызываются. Нет службы — `Err`.
pub fn push_brightness(v: f32) -> Result<(), String> {
    let level = f64::from(v.clamp(0.02, 1.0));
    let conn = zbus::blocking::Connection::session().map_err(|e| e.to_string())?;
    conn.call_method(
        Some("org.n9.Power1"),
        "/org/n9/Power",
        Some("org.n9.Power1"),
        "SetBrightness",
        &(level,),
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Одно чтение датчика освещённости. Нет каталога или файла — false. В iio ничего не пишем.
pub fn probe_light_sensor() -> bool {
    let Ok(rd) = std::fs::read_dir(IIO_ROOT) else { return false };
    for ent in rd.flatten() {
        let name = ent.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.starts_with("iio:device") {
            continue;
        }
        let dir = ent.path();
        let input = dir.join("in_illuminance_input");
        let raw = dir.join("in_illuminance_raw");
        let path = if input.is_file() {
            input
        } else if raw.is_file() {
            raw
        } else {
            continue;
        };
        let _ = std::fs::read_to_string(path);
        return true;
    }
    false
}

/// Доля яркости по люксам. Нечисло и отрицательное → 0.08. Выше 10000 → 1. Итог в 0.02..=1.
pub fn lux_to_brightness(lux: f32) -> f32 {
    if !lux.is_finite() || lux < 0.0 {
        return 0.08;
    }
    const NODES: [(f32, f32); 6] = [
        (0.0, 0.08),
        (20.0, 0.20),
        (100.0, 0.40),
        (400.0, 0.62),
        (2000.0, 0.85),
        (10000.0, 1.0),
    ];
    if lux >= NODES[NODES.len() - 1].0 {
        return 1.0;
    }
    for w in NODES.windows(2) {
        let (x0, y0) = w[0];
        let (x1, y1) = w[1];
        if lux <= x1 {
            let t = (lux - x0) / (x1 - x0);
            return (y0 + t * (y1 - y0)).clamp(0.02, 1.0);
        }
    }
    1.0
}

fn parse_lux_token(s: &str) -> Option<f32> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    let n: f32 = t.parse().ok()?;
    if n.is_finite() { Some(n) } else { None }
}

/// `input` ≥ 0 — это люксы. Иначе `raw * scale` (нет scale или не число → множитель 1). Пусто → None.
pub fn lux_from_iio(input: Option<&str>, raw: Option<&str>, scale: Option<&str>) -> Option<f32> {
    if let Some(s) = input {
        if let Some(n) = parse_lux_token(s) {
            if n >= 0.0 {
                return Some(n);
            }
        }
    }
    let raw_n = parse_lux_token(raw?)?;
    let mul = scale.and_then(parse_lux_token).unwrap_or(1.0);
    let lux = raw_n * mul;
    if lux.is_finite() { Some(lux) } else { None }
}

/// Только чтение: `in_illuminance_input`, иначе raw и scale. Нет датчика → None. В iio не пишем.
pub fn read_lux() -> Option<f32> {
    let rd = std::fs::read_dir(IIO_ROOT).ok()?;
    for ent in rd.flatten() {
        let name = ent.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.starts_with("iio:device") {
            continue;
        }
        let dir = ent.path();
        let input_path = dir.join("in_illuminance_input");
        let raw_path = dir.join("in_illuminance_raw");
        if !input_path.is_file() && !raw_path.is_file() {
            continue;
        }
        if input_path.is_file() {
            if let Some(text) = std::fs::read_to_string(&input_path).ok() {
                if let Some(lux) = lux_from_iio(Some(&text), None, None) {
                    return Some(lux);
                }
            }
        }
        if !raw_path.is_file() {
            continue;
        }
        let raw = std::fs::read_to_string(&raw_path).ok();
        let scale = std::fs::read_to_string(dir.join("in_illuminance_scale")).ok();
        if let Some(lux) = lux_from_iio(None, raw.as_deref(), scale.as_deref()) {
            return Some(lux);
        }
    }
    None
}

/// Если на сессии есть KWin, пробует ColorCorrect, затем NightLight. Нет службы — `Ok`.
/// Ошибку метода отдаёт вызывающему (страница кладёт её в статус и не падает).
pub fn push_night_color(on: bool, kelvin: u32) -> Result<(), String> {
    let Ok(conn) = zbus::blocking::Connection::session() else { return Ok(()) };
    if !dbus_name_owned(&conn, "org.kde.KWin") {
        return Ok(());
    }
    let temp_i = (kelvin as i32).clamp(1000, 6500);
    if try_color_correct(&conn, on, temp_i).is_ok() {
        return Ok(());
    }
    try_night_light(&conn, on, temp_i as u32)
}

fn dbus_name_owned(conn: &zbus::blocking::Connection, name: &str) -> bool {
    let Ok(msg) = conn.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "NameHasOwner",
        &(name,),
    ) else {
        return false;
    };
    msg.body().deserialize().unwrap_or(false)
}

fn try_color_correct(conn: &zbus::blocking::Connection, on: bool, temp: i32) -> Result<(), String> {
    let mut map: HashMap<&str, Value<'_>> = HashMap::new();
    map.insert("Active", Value::from(on));
    map.insert("Mode", Value::from(3i32));
    map.insert("NightTemperature", Value::from(temp));
    let msg = conn
        .call_method(
            Some("org.kde.KWin"),
            "/ColorCorrect",
            Some("org.kde.kwin.ColorCorrect"),
            "setNightColorConfig",
            &(map,),
        )
        .map_err(|e| e.to_string())?;
    if msg.body().deserialize::<bool>().unwrap_or(true) { Ok(()) } else { Err("отклонено".into()) }
}

fn try_night_light(conn: &zbus::blocking::Connection, on: bool, temp: u32) -> Result<(), String> {
    let paths = ["/org/kde/KWin/NightLight", "/NightLight"];
    let ifaces = ["org.kde.KWin.NightLight", "org.kde.kwin.NightLight"];
    let mut last = String::from("нет NightLight");
    for path in paths {
        for iface in ifaces {
            let r = if on {
                conn.call_method(Some("org.kde.KWin"), path, Some(iface), "activateManual", &(true,))
            } else {
                conn.call_method(Some("org.kde.KWin"), path, Some(iface), "deactivateManual", &(true,))
            };
            match r {
                Ok(_) => return Ok(()),
                Err(e) => last = e.to_string(),
            }
        }
    }
    for path in paths {
        for iface in ifaces {
            let r = if on {
                conn.call_method(Some("org.kde.KWin"), path, Some(iface), "preview", &(temp,))
            } else {
                conn.call_method(Some("org.kde.KWin"), path, Some(iface), "stopPreview", &())
            };
            match r {
                Ok(_) => return Ok(()),
                Err(e) => last = e.to_string(),
            }
        }
    }
    Err(last)
}

fn home_file(name: &str) -> PathBuf {
    let mut p = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp"));
    p.push(".config");
    p.push("n9");
    p.push(name);
    p
}

fn strip_comment(line: &str) -> &str {
    let mut in_str = false;
    let mut esc = false;
    for (i, c) in line.char_indices() {
        if in_str {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        if c == '"' {
            in_str = true;
        } else if c == '#' {
            return &line[..i];
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(theme: &str, brightness: f32, timeout: u32) -> PowerConfig {
        PowerConfig {
            theme: theme.into(),
            brightness,
            screen_timeout_secs: timeout,
            auto_brightness: false,
            night_color: false,
            night_temp: 3500,
            font_scale: 1.0,
        }
    }

    #[test]
    fn roundtrip_light_and_dark() {
        let src = "theme = \"light\"\nbrightness = 0.62\nscreen_timeout_secs = 30\n";
        let c = parse_power_toml(src);
        assert_eq!(c.theme, "light");
        assert!((c.brightness - 0.62).abs() < 0.001);
        assert_eq!(c.screen_timeout_secs, 30);
        let out = format_power_toml(&c);
        assert!(out.contains("theme = \"light\"\n"));
        assert!(!out.contains("theme = \"dark\""));
        assert!(out.contains("brightness = 0.62\n"));
        assert!(out.contains("screen_timeout_secs = 30\n"));
        assert!(out.contains("off_timeout_s = 30\n"));
        let again = parse_power_toml(&out);
        assert_eq!(again.theme, "light");
        assert_eq!(again.screen_timeout_secs, c.screen_timeout_secs);
        assert!((again.brightness - c.brightness).abs() < 0.001);

        let dark = parse_power_toml("theme = \"dark\"\nbrightness = 0.50\nscreen_timeout_secs = 15\n");
        assert_eq!(dark.theme, "dark");
        let dark_out = format_power_toml(&dark);
        assert!(dark_out.contains("theme = \"dark\"\n"));
        assert!(!dark_out.contains("light"));
        assert_eq!(parse_power_toml(&dark_out).theme, "dark");
    }

    #[test]
    fn light_stays_light() {
        let c = parse_power_toml("theme = \"light\"\nbrightness = 0.5\nscreen_timeout_secs = 15\n");
        assert_eq!(c.theme, "light");
        assert!((c.brightness - 0.5).abs() < 0.001);
        assert_eq!(c.screen_timeout_secs, 15);
        let out = format_power_toml(&c);
        assert!(out.contains("theme = \"light\""));
        assert!(!out.contains("theme = \"dark\""));
        assert!(out.contains("brightness = 0.50\n"));
        assert_eq!(parse_power_toml(&out).theme, "light");
    }

    #[test]
    fn empty_and_junk_are_light_defaults() {
        for s in ["", "   \n", "{{{ not toml", "theme = \n"] {
            let c = parse_power_toml(s);
            assert!((c.brightness - 0.6).abs() < 0.001, "{s:?}");
            assert_eq!(c.screen_timeout_secs, 30, "{s:?}");
            assert_eq!(c.theme, "light", "{s:?}");
            assert!(!c.auto_brightness, "{s:?}");
            assert!(!c.night_color, "{s:?}");
            assert_eq!(c.night_temp, 3500, "{s:?}");
            assert!((c.font_scale - 1.0).abs() < 0.001, "{s:?}");
        }
        let fresh = format_power_toml(&parse_power_toml(""));
        assert!(fresh.contains("theme = \"light\"\n"));
        assert!(!fresh.contains("allow_suspend"));
        assert!(fresh.contains("auto_brightness = false\n"));
        assert!(fresh.contains("night_color = false\n"));
        assert!(fresh.contains("night_temp = 3500\n"));
        assert!(fresh.contains("font_scale = 1.00\n"));
    }

    #[test]
    fn zero_timeout_kept_and_clamp() {
        let c = parse_power_toml("screen_timeout_secs = 0\nbrightness = 0.62\n");
        assert_eq!(c.screen_timeout_secs, 0);
        assert!(format_power_toml(&c).contains("off_timeout_s = 0\n"));
        let low = parse_power_toml("brightness = -1\n");
        assert_eq!(low.brightness, 0.0);
        assert!(format_power_toml(&low).contains("brightness = 0.02\n"));
        let hi = cfg("light", 5.0, 60);
        let s = format_power_toml(&hi);
        assert!(s.contains("brightness = 1.00\n"));
        assert!(s.contains("theme = \"light\""));
        assert!(!s.contains("theme = \"dark\""));
        let mem = parse_power_toml("brightness = 3.5\n");
        assert!((mem.brightness - 1.0).abs() < 0.001);
    }

    #[test]
    fn merge_keeps_foreign_lines() {
        let existing = "\
dim_percent = 30
long_press_ms = 600
volume_step = 5
allow_suspend = false
screen_backend = \"auto\"
zero_backlight_when_off = true
backlight = \"\"
idle_enabled = true
dim_timeout_s = 20
off_timeout_s = 40
# keep me
";
        let mut c = parse_power_toml(existing);
        assert_eq!(c.screen_timeout_secs, 40);
        assert_eq!(c.theme, "light");
        c.theme = "dark".into();
        c.screen_timeout_secs = 15;
        c.auto_brightness = true;
        c.night_color = true;
        c.night_temp = 2700;
        c.font_scale = 1.15;
        c.brightness = 0.62;
        let out = merge_power_toml(existing, &c);
        assert!(out.contains("allow_suspend = false\n"));
        assert_eq!(out.matches("allow_suspend").count(), 1);
        assert!(!out.contains("allow_suspend = true"));
        assert!(out.contains("dim_percent = 30\n"));
        assert!(out.contains("long_press_ms = 600\n"));
        assert!(out.contains("volume_step = 5\n"));
        assert!(out.contains("screen_backend = \"auto\"\n"));
        assert!(out.contains("zero_backlight_when_off = true\n"));
        assert!(out.contains("backlight = \"\"\n"));
        assert!(out.contains("idle_enabled = true\n"));
        assert!(out.contains("dim_timeout_s = 20\n"));
        assert!(out.contains("# keep me\n"));
        assert!(out.contains("theme = \"dark\"\n"));
        assert!(out.contains("off_timeout_s = 15\n"));
        assert!(!out.contains("off_timeout_s = 40"));
        assert!(out.contains("screen_timeout_secs = 15\n"));
        assert!(out.contains("auto_brightness = true\n"));
        assert!(out.contains("night_color = true\n"));
        assert!(out.contains("night_temp = 2700\n"));
        assert!(out.contains("font_scale = 1.15\n"));
        assert!(out.contains("brightness = 0.62\n"));
        let again = parse_power_toml(&out);
        assert_eq!(again.theme, "dark");
        assert_eq!(again.screen_timeout_secs, 15);
        assert!(again.auto_brightness);
        assert!(again.night_color);
        assert_eq!(again.night_temp, 2700);
        assert!((again.font_scale - 1.15).abs() < 0.001);
    }

    #[test]
    fn screen_timeout_wins_over_off() {
        let c = parse_power_toml("off_timeout_s = 90\nscreen_timeout_secs = 15\nallow_suspend = false\n");
        assert_eq!(c.screen_timeout_secs, 15);
        let out = merge_power_toml("off_timeout_s = 90\nscreen_timeout_secs = 15\nallow_suspend = false\n", &c);
        assert!(out.contains("allow_suspend = false"));
        assert!(out.contains("screen_timeout_secs = 15\n"));
        assert!(out.contains("off_timeout_s = 15\n"));
        assert!(!out.contains("off_timeout_s = 90"));
    }

    #[test]
    fn font_and_night_roundtrip() {
        let src = "font_scale = 1.30\nnight_color = true\nnight_temp = 4500\nauto_brightness = true\n";
        let c = parse_power_toml(src);
        assert!((c.font_scale - 1.30).abs() < 0.001);
        assert!(c.night_color);
        assert_eq!(c.night_temp, 4500);
        assert!(c.auto_brightness);
        let out = format_power_toml(&c);
        assert!(out.contains("font_scale = 1.30\n"));
        assert!(out.contains("night_color = true\n"));
        assert!(out.contains("night_temp = 4500\n"));
        assert!(out.contains("auto_brightness = true\n"));
        let again = parse_power_toml(&out);
        assert!((again.font_scale - 1.30).abs() < 0.001);
        assert_eq!(again.night_temp, 4500);
        assert!(again.night_color);
    }

    #[test]
    fn lux_nodes_and_iio() {
        let nodes = [
            (0.0_f32, 0.08_f32),
            (20.0, 0.20),
            (100.0, 0.40),
            (400.0, 0.62),
            (2000.0, 0.85),
            (10000.0, 1.0),
        ];
        for (lux, want) in nodes {
            let got = lux_to_brightness(lux);
            assert!((got - want).abs() < 0.001, "lux {lux}: {got} != {want}");
            assert!((0.02..=1.0).contains(&got));
        }
        assert!((lux_to_brightness(10.0) - 0.14).abs() < 0.001);
        assert!((lux_to_brightness(60.0) - 0.30).abs() < 0.001);
        assert!((lux_to_brightness(250.0) - 0.51).abs() < 0.001);
        assert!((lux_to_brightness(1200.0) - 0.735).abs() < 0.001);
        assert!((lux_to_brightness(6000.0) - 0.925).abs() < 0.001);
        assert!((lux_to_brightness(10000.1) - 1.0).abs() < 0.001);
        assert!((lux_to_brightness(-4.0) - 0.08).abs() < 0.001);
        assert!((lux_to_brightness(f32::NAN) - 0.08).abs() < 0.001);
        assert!((lux_to_brightness(f32::INFINITY) - 0.08).abs() < 0.001);
        assert!((lux_to_brightness(f32::NEG_INFINITY) - 0.08).abs() < 0.001);

        assert_eq!(lux_from_iio(Some("12.5\n"), Some("1"), Some("9")), Some(12.5));
        assert_eq!(lux_from_iio(Some("-3"), Some("4"), Some("2.5")), Some(10.0));
        assert_eq!(lux_from_iio(None, Some("4"), None), Some(4.0));
        assert_eq!(lux_from_iio(Some("nope"), Some("4"), Some("x")), Some(4.0));
        assert_eq!(lux_from_iio(Some(""), Some(""), None), None);
        assert_eq!(lux_from_iio(None, None, Some("1")), None);
        assert_eq!(lux_from_iio(Some("0"), None, None), Some(0.0));
    }

    #[test]
    fn publish_prefs_exact_four_bodies() {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("n9-settings-prefs-{}-{}", std::process::id(), n));
        let _ = std::fs::remove_dir_all(&dir);
        struct Rm(std::path::PathBuf);
        impl Drop for Rm {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _rm = Rm(dir.clone());

        let mut c = cfg("light", 0.5, 30);
        c.night_color = false;
        c.night_temp = 0;
        c.font_scale = 1.0;
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("theme"), "dark = true\nextra = 1\ndark = true\n").unwrap();
        publish_prefs_to(&dir, &c).unwrap();

        let theme = std::fs::read_to_string(dir.join("theme")).unwrap();
        assert_eq!(theme, "dark = false\n");
        assert_eq!(theme.lines().count(), 1);
        assert!(!theme.contains("dark = true"));
        assert_eq!(std::fs::read_to_string(dir.join("night")).unwrap(), "0\n");
        assert_eq!(std::fs::read_to_string(dir.join("night-temp")).unwrap(), "3500\n");
        assert_eq!(std::fs::read_to_string(dir.join("font-scale")).unwrap(), "1.00\n");

        c.theme = "dark".into();
        c.night_color = true;
        c.night_temp = 4500;
        c.font_scale = 1.15;
        publish_prefs_to(&dir, &c).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("theme")).unwrap(), "dark = true\n");
        assert_eq!(std::fs::read_to_string(dir.join("night")).unwrap(), "1\n");
        assert_eq!(std::fs::read_to_string(dir.join("night-temp")).unwrap(), "4500\n");
        assert_eq!(std::fs::read_to_string(dir.join("font-scale")).unwrap(), "1.15\n");

        c.theme = "light".into();
        c.font_scale = 1.30;
        c.night_temp = 2700;
        publish_prefs_to(&dir, &c).unwrap();
        let theme = std::fs::read_to_string(dir.join("theme")).unwrap();
        assert_eq!(theme, "dark = false\n");
        assert!(!theme.contains("dark = true"));
        assert_eq!(std::fs::read_to_string(dir.join("font-scale")).unwrap(), "1.30\n");
        assert_eq!(std::fs::read_to_string(dir.join("night-temp")).unwrap(), "2700\n");

        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, vec!["font-scale".to_string(), "night".to_string(), "night-temp".to_string(), "theme".to_string()]);
    }

    #[test]
    fn labels() {
        assert_eq!(timeout_label(15), "15 секунд");
        assert_eq!(timeout_label(30), "30 секунд");
        assert_eq!(timeout_label(60), "1 минута");
        assert_eq!(timeout_label(120), "2 минуты");
        assert_eq!(timeout_label(300), "5 минут");
        assert_eq!(timeout_label(600), "10 минут");
        assert_eq!(timeout_label(0), "Никогда");
        assert_eq!(timeout_label(999), "30 секунд");
    }
}
