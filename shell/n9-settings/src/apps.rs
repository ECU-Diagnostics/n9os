//! Список `.desktop`. Exec не запускается.

use std::collections::HashSet;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopApp {
    pub id: String,
    pub name: String,
    pub exec: String,
    pub icon: String,
    /// Типы из `MimeType` (без пустых).
    pub mimes: Vec<String>,
}

/// `None`, если `Hidden=true`, `NoDisplay=true` или `Type` задан и это не `Application`.
/// Имя: `Name[ru]`, иначе `Name`. `id` — stem файла, его передаёт вызывающий.
/// Из Exec выкидываются поля `%X` и `%%`.
pub fn parse_desktop(id: &str, text: &str) -> Option<DesktopApp> {
    let mut name: Option<String> = None;
    let mut name_ru: Option<String> = None;
    let mut exec: Option<String> = None;
    let mut icon = String::new();
    let mut hidden = false;
    let mut no_display = false;
    let mut type_set = false;
    let mut type_app = false;
    let mut mimes = Vec::new();
    let mut in_entry = true;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let k = k.trim();
        let v = v.trim();
        match k {
            "Name" => name = Some(v.to_string()),
            "Name[ru]" => name_ru = Some(v.to_string()),
            "Exec" => exec = Some(clean_exec(v)),
            "Icon" => icon = v.to_string(),
            "MimeType" => mimes = split_mimes(v),
            "Hidden" => hidden = v == "true",
            "NoDisplay" => no_display = v == "true",
            "Type" => {
                type_set = true;
                type_app = v == "Application";
            }
            _ => {}
        }
    }
    if hidden || no_display || (type_set && !type_app) {
        return None;
    }
    let name = name_ru.or(name)?;
    Some(DesktopApp { id: id.to_string(), name, exec: exec.unwrap_or_default(), icon, mimes })
}

fn split_mimes(v: &str) -> Vec<String> {
    v.split(';').map(str::trim).filter(|s| !s.is_empty()).map(|s| s.to_string()).collect()
}

fn clean_exec(exec: &str) -> String {
    exec.split_whitespace()
        .filter(|w| !(w.len() == 2 && w.starts_with('%')))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Каталоги: `$XDG_DATA_HOME/applications` (иначе `~/.local/share/applications`),
/// затем `$XDG_DATA_DIRS` (иначе `/usr/local/share:/usr/share`). Только `*.desktop`.
/// Дубликат id: первый выигрывает, домашний каталог идёт раньше системного.
pub fn load_apps() -> Vec<DesktopApp> {
    let mut dirs = Vec::new();
    if let Some(home) = std::env::var_os("XDG_DATA_HOME").filter(|s| !s.is_empty()) {
        dirs.push(PathBuf::from(home).join("applications"));
    } else if let Some(home) = std::env::var_os("HOME").filter(|s| !s.is_empty()) {
        dirs.push(PathBuf::from(home).join(".local/share/applications"));
    }
    let data_dirs = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".to_string());
    for d in data_dirs.split(':') {
        if d.is_empty() {
            continue;
        }
        dirs.push(PathBuf::from(d).join("applications"));
    }

    let mut apps = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for dir in dirs {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for ent in entries {
            let path = ent.path();
            if path.extension().and_then(|s| s.to_str()) != Some("desktop") {
                continue;
            }
            if !path.is_file() {
                continue;
            }
            let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if seen.contains(id) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            seen.insert(id.to_string());
            if let Some(app) = parse_desktop(id, &text) {
                apps.push(app);
            }
        }
    }
    apps.sort_by(|a, b| {
        a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.id.cmp(&b.id))
    });
    apps
}

/// «1 приложение», «2 приложения», «5 приложений».
pub fn apps_count_label(n: usize) -> String {
    let n = n as u64;
    let mod100 = n % 100;
    let mod10 = n % 10;
    let word = if (11..15).contains(&mod100) {
        "приложений"
    } else if mod10 == 1 {
        "приложение"
    } else if (2..5).contains(&mod10) {
        "приложения"
    } else {
        "приложений"
    };
    format!("{n} {word}")
}

/// Подходит ли приложение под любой из mime (поле `MimeType` или известный id).
pub fn app_handles(app: &DesktopApp, mime: &str) -> bool {
    if app.mimes.iter().any(|m| m.eq_ignore_ascii_case(mime)) {
        return true;
    }
    let id = app.id.to_ascii_lowercase();
    let exec = app.exec.to_ascii_lowercase();
    let blob = format!("{id} {exec}");
    match mime {
        "x-scheme-handler/tel" => blob.contains("dialer"),
        "x-scheme-handler/sms" => blob.contains("sms") || blob.contains("spacebar"),
        "x-scheme-handler/http" | "x-scheme-handler/https" => {
            blob.contains("firefox")
                || blob.contains("chromium")
                || blob.contains("falkon")
                || blob.contains("angelfish")
                || blob.contains("browser")
                || blob.contains("qutebrowser")
        }
        _ => false,
    }
}

/// Индексы уже загруженных приложений, которые умеют хотя бы один mime.
pub fn suitable_indices(apps: &[DesktopApp], mimes: &[&str]) -> Vec<usize> {
    apps.iter()
        .enumerate()
        .filter(|(_, app)| mimes.iter().any(|m| app_handles(app, m)))
        .map(|(i, _)| i)
        .collect()
}

/// Только секция `[Default Applications]`: ключ → сырое значение, порядок сохранён.
pub fn parse_default_applications(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut in_sec = false;
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if t.starts_with('[') && t.ends_with(']') {
            in_sec = t == "[Default Applications]";
            continue;
        }
        if !in_sec {
            continue;
        }
        let Some((k, v)) = t.split_once('=') else { continue };
        let k = k.trim();
        if k.is_empty() {
            continue;
        }
        upsert_pair(&mut out, k, v.trim());
    }
    out
}

pub fn upsert_pair(entries: &mut Vec<(String, String)>, key: &str, value: &str) {
    if let Some(slot) = entries.iter_mut().find(|(k, _)| k == key) {
        slot.1 = value.to_string();
    } else {
        entries.push((key.to_string(), value.to_string()));
    }
}

/// Меняет один ключ секции `[Default Applications]`. Остальные ключи и секции остаются.
pub fn set_default_handler(text: &str, mime: &str, desktop_id: &str) -> String {
    upsert_defaults(text, &[(mime, desktop_id)])
}

/// Несколько ключей за один проход. Чужие ключи (например http при записи tel) не стираются.
pub fn upsert_defaults(text: &str, updates: &[(&str, &str)]) -> String {
    let mut entries = parse_default_applications(text);
    for (k, v) in updates {
        let k = k.trim();
        if k.is_empty() {
            continue;
        }
        upsert_pair(&mut entries, k, v.trim());
    }
    replace_default_section(text, &entries)
}

fn replace_default_section(text: &str, entries: &[(String, String)]) -> String {
    let mut out = String::new();
    let mut in_def = false;
    let mut saw = false;
    for line in text.split_inclusive('\n') {
        let raw = line.trim_end_matches(['\n', '\r']);
        let t = raw.trim();
        let header = t.starts_with('[') && t.ends_with(']') && t.len() >= 2;
        if header {
            if in_def {
                push_default_entries(&mut out, entries);
                in_def = false;
            }
            if t == "[Default Applications]" {
                saw = true;
                in_def = true;
                out.push_str("[Default Applications]\n");
                continue;
            }
        }
        if in_def {
            continue;
        }
        out.push_str(line);
    }
    if in_def {
        push_default_entries(&mut out, entries);
    }
    if !saw {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("[Default Applications]\n");
        push_default_entries(&mut out, entries);
    }
    out
}

fn push_default_entries(out: &mut String, entries: &[(String, String)]) {
    for (k, v) in entries {
        out.push_str(k);
        out.push('=');
        out.push_str(v);
        out.push('\n');
    }
}

/// Первый desktop-id из значения (`a.desktop;b.desktop` → `a.desktop`).
pub fn first_desktop_id(value: &str) -> &str {
    value.split(';').map(str::trim).find(|s| !s.is_empty()).unwrap_or("")
}

/// Stem без `.desktop`.
pub fn desktop_stem(id: &str) -> &str {
    let id = first_desktop_id(id).trim().trim_end_matches(';');
    id.strip_suffix(".desktop").unwrap_or(id)
}

/// Значение для mimeapps: `id.desktop;`.
pub fn format_desktop_id(id: &str) -> String {
    let id = desktop_stem(id);
    if id.is_empty() {
        return String::new();
    }
    format!("{id}.desktop;")
}

/// `N9_MIMEAPPS`, иначе `$XDG_CONFIG_HOME/mimeapps.list`, иначе `~/.config/mimeapps.list`.
/// Системный `/usr/share/applications/mimeapps.list` сюда не подставляется.
pub fn mimeapps_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("N9_MIMEAPPS") {
        if !p.is_empty() {
            return Some(PathBuf::from(p));
        }
    }
    if let Some(cfg) = std::env::var_os("XDG_CONFIG_HOME").filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(cfg).join("mimeapps.list"));
    }
    if let Some(home) = std::env::var_os("HOME").filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(home).join(".config/mimeapps.list"));
    }
    None
}

pub fn is_system_mimeapps(path: &std::path::Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    let mut parts = Vec::new();
    for c in path.components() {
        if let std::path::Component::Normal(s) = c {
            parts.push(s.to_string_lossy().into_owned());
        }
    }
    parts.len() >= 4
        && parts[parts.len() - 4] == "usr"
        && parts[parts.len() - 3] == "share"
        && parts[parts.len() - 2] == "applications"
        && parts[parts.len() - 1] == "mimeapps.list"
}

/// Читает пользовательский файл. Системный список не открывается.
pub fn read_user_defaults() -> Vec<(String, String)> {
    let Some(path) = mimeapps_path() else { return Vec::new() };
    if is_system_mimeapps(&path) {
        return Vec::new();
    }
    let text = std::fs::read_to_string(path).unwrap_or_default();
    parse_default_applications(&text)
}

/// Пишет в пользовательский mimeapps. `mutations_allowed() == false` — ничего не трогает.
/// `/usr/share/applications/mimeapps.list` не изменяется.
pub fn write_user_defaults(updates: &[(&str, &str)]) -> bool {
    if !crate::nav::mutations_allowed() {
        return false;
    }
    // Юнит-тесты без N9_MIMEAPPS не должны переписывать домашний mimeapps.list.
    if cfg!(test) && std::env::var_os("N9_MIMEAPPS").filter(|s| !s.is_empty()).is_none() {
        return false;
    }
    let Some(path) = mimeapps_path() else { return false };
    if is_system_mimeapps(&path) {
        return false;
    }
    let prev = std::fs::read_to_string(&path).unwrap_or_default();
    let next = upsert_defaults(&prev, updates);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && std::fs::create_dir_all(parent).is_err() {
            return false;
        }
    }
    std::fs::write(path, next).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_ru_preferred() {
        let text = "\
[Desktop Entry]
Type=Application
Name=Settings
Name[ru]=Настройки
Exec=n9-settings
Icon=preferences-system
";
        let app = parse_desktop("n9-settings", text).unwrap();
        assert_eq!(app.name, "Настройки");
        assert_eq!(app.id, "n9-settings");
        assert_eq!(app.exec, "n9-settings");
        assert_eq!(app.icon, "preferences-system");
    }

    #[test]
    fn no_display_is_none() {
        let text = "\
[Desktop Entry]
Type=Application
Name=Скрытое
Exec=hidden
NoDisplay=true
";
        assert!(parse_desktop("hidden", text).is_none());
    }

    #[test]
    fn hidden_and_bad_type_are_none() {
        let hidden = "[Desktop Entry]\nName=X\nExec=x\nHidden=true\n";
        assert!(parse_desktop("x", hidden).is_none());
        let link = "[Desktop Entry]\nType=Link\nName=X\nExec=x\n";
        assert!(parse_desktop("x", link).is_none());
    }

    #[test]
    fn ordinary_file_parses() {
        let text = "\
[Desktop Entry]
Type=Application
Name=Настройки
Exec=n9-settings
Icon=preferences-system
";
        let app = parse_desktop("n9-settings", text).unwrap();
        assert_eq!(app.name, "Настройки");
        assert_eq!(app.exec, "n9-settings");
        assert_eq!(app.icon, "preferences-system");
    }

    #[test]
    fn strips_percent_u() {
        let text = "\
[Desktop Entry]
Type=Application
Name=Браузер
Exec=firefox %u
Icon=firefox
";
        let app = parse_desktop("firefox", text).unwrap();
        assert_eq!(app.exec, "firefox");
        assert!(!app.exec.contains('%'));
        let both = "[Desktop Entry]\nName=A\nExec=foo %% %u\n";
        let app = parse_desktop("foo", both).unwrap();
        assert_eq!(app.exec, "foo");
    }

    #[test]
    fn count_label_ru() {
        assert_eq!(apps_count_label(1), "1 приложение");
        assert_eq!(apps_count_label(2), "2 приложения");
        assert_eq!(apps_count_label(4), "4 приложения");
        assert_eq!(apps_count_label(5), "5 приложений");
        assert_eq!(apps_count_label(11), "11 приложений");
        assert_eq!(apps_count_label(21), "21 приложение");
        assert_eq!(apps_count_label(22), "22 приложения");
    }

    #[test]
    fn set_tel_does_not_erase_http() {
        let src = "\
# user defaults
[Default Applications]
x-scheme-handler/http=firefox.desktop;
x-scheme-handler/https=firefox.desktop;

[Added Associations]
text/plain=gedit.desktop;
";
        let out = set_default_handler(src, "x-scheme-handler/tel", "n9-dialer.desktop;");
        let map = parse_default_applications(&out);
        assert!(map.iter().any(|(k, v)| k == "x-scheme-handler/tel" && v.contains("n9-dialer.desktop")));
        assert!(map.iter().any(|(k, v)| k == "x-scheme-handler/http" && v.contains("firefox.desktop")));
        assert!(map.iter().any(|(k, v)| k == "x-scheme-handler/https" && v.contains("firefox.desktop")));
        assert!(out.contains("[Added Associations]"));
        assert!(out.contains("gedit.desktop"));
        assert!(out.contains("# user defaults"));
        assert!(!out.contains("/usr/share/applications/mimeapps.list"));
    }

    #[test]
    fn mime_and_system_path() {
        let text = "\
[Desktop Entry]
Type=Application
Name=Browser
MimeType=x-scheme-handler/http;x-scheme-handler/https;text/html;
Exec=firefox %u
";
        let app = parse_desktop("firefox", text).unwrap();
        assert!(app.mimes.contains(&"x-scheme-handler/http".to_string()));
        assert!(app_handles(&app, "x-scheme-handler/https"));
        assert!(!app_handles(&app, "x-scheme-handler/tel"));
        assert_eq!(format_desktop_id("n9-dialer"), "n9-dialer.desktop;");
        assert_eq!(desktop_stem("n9-dialer.desktop;"), "n9-dialer");
        assert!(is_system_mimeapps(std::path::Path::new("/usr/share/applications/mimeapps.list")));
        assert!(!is_system_mimeapps(std::path::Path::new("/home/user/.config/mimeapps.list")));
    }
}
