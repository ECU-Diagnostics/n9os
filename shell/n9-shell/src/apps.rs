// Каталог приложений: разбор .desktop, правила скрытия (shell.toml). Логика без Wayland —
// чтобы тестировалась на ПК.
use std::fs;

#[derive(Clone, Debug, Default, PartialEq)]
#[allow(dead_code)]
pub struct App {
    pub id: String, // имя .desktop без расширения
    pub name: String,
    pub exec: String,
    pub icon: String,
    pub name_en: String,
    pub generic: String,
    pub keywords: String,
    pub categories: Vec<String>,
}

/// Конфиг ~/.config/n9/shell.toml (путь можно задать N9_CONFIG).
#[derive(Clone, Debug)]
pub struct Config {
    pub hidden: Vec<String>,
    /// `desktop_mode = ["android"|"grid"|"live"]`. Нет ключа — android.
    pub desktop_mode: String,
}

pub const DEFAULT_HIDDEN: &[&str] = &[
    "cat:Development",
    "cat:IDE",
    "cat:Debugger",
    "cat:Building",
    "cat:GUIDesigner",
    "cat:Profiling",
    "assistant",
    "designer",
    "linguist",
    "qdbusviewer",
    "qv4l2",
    "qvidcap",
    "cmake*",
    "id:lstopo*",
    "id:hwloc*",
    "id:org.gnome.Console",
    "id:org.kde.qmlkonsole",
    "org.qt-project.*",
    "name:*qt*example*",
    "name:*qt*demo*",
    "name:*d-bus viewer*",
    "name:*v4l2*",
    "name:*cmake*",
];

impl Default for Config {
    fn default() -> Self {
        Config {
            hidden: DEFAULT_HIDDEN.iter().map(|s| s.to_string()).collect(),
            desktop_mode: "android".into(),
        }
    }
}

fn quoted_list(buf: &str) -> Vec<String> {
    let mut v = vec![];
    let mut cur = String::new();
    let mut inq = false;
    for c in buf.chars() {
        match (c, inq) {
            ('"', false) => {
                inq = true;
                cur.clear()
            }
            ('"', true) => {
                inq = false;
                v.push(cur.clone())
            }
            (c, true) => cur.push(c),
            _ => {}
        }
    }
    v
}

/// Минимальный разбор TOML: `ключ = ["a", "b"]` (в т.ч. на нескольких строках), комментарии `#`.
/// Незаданные ключи остаются по умолчанию.
pub fn parse_config(txt: &str) -> Config {
    let mut cfg = Config::default();
    let mut key: Option<String> = None;
    let mut buf = String::new();
    for raw in txt.lines() {
        let mut line = String::new();
        let mut inq = false;
        for c in raw.chars() {
            if c == '"' {
                inq = !inq;
            }
            if c == '#' && !inq {
                break;
            }
            line.push(c);
        }
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if key.is_none() {
            if let Some((k, v)) = line.split_once('=') {
                key = Some(k.trim().to_string());
                buf = v.trim().to_string();
            } else {
                continue;
            }
        } else {
            buf.push(' ');
            buf.push_str(line);
        }
        if buf.contains(']') {
            let v = quoted_list(&buf);
            match key.as_deref() {
                Some("hidden") => cfg.hidden = v,
                Some("desktop_mode") => {
                    cfg.desktop_mode = v.into_iter().next().unwrap_or_else(|| "android".into());
                }
                _ => {}
            }
            key = None;
            buf.clear();
        }
    }
    cfg
}

pub fn config_path() -> String {
    std::env::var("N9_CONFIG").ok().unwrap_or_else(|| format!("{}/.config/n9/shell.toml", std::env::var("HOME").unwrap_or_default()))
}

pub fn load_config() -> Config {
    match fs::read_to_string(config_path()) {
        Ok(t) => parse_config(&t),
        Err(_) => Config::default(),
    }
}

/// Шаблон с `*` (любая подстрока); оба аргумента уже в нижнем регистре.
pub fn glob(pat: &str, s: &str) -> bool {
    let parts: Vec<&str> = pat.split('*').collect();
    if parts.len() == 1 {
        return pat == s;
    }
    let mut rest = s;
    let last = parts.len() - 1;
    for (i, p) in parts.iter().enumerate() {
        if i == 0 {
            if !rest.starts_with(p) {
                return false;
            }
            rest = &rest[p.len()..];
        } else if i == last {
            return rest.ends_with(p);
        } else if p.is_empty() {
            continue;
        } else if let Some(pos) = rest.find(p) {
            rest = &rest[pos + p.len()..];
        } else {
            return false;
        }
    }
    true
}

/// Правило: `cat:Имя` — категория; `id:шаблон`; `name:шаблон` (Name/Name[ru]); просто шаблон — id или имя.
pub fn rule_hits(rule: &str, a: &App) -> bool {
    let r = rule.trim().to_lowercase();
    if let Some(c) = r.strip_prefix("cat:") {
        return a.categories.iter().any(|x| x.to_lowercase() == c);
    }
    let (id, name, en) = (a.id.to_lowercase(), a.name.to_lowercase(), a.name_en.to_lowercase());
    if let Some(p) = r.strip_prefix("id:") {
        return glob(p, &id);
    }
    if let Some(p) = r.strip_prefix("name:") {
        return glob(p, &name) || glob(p, &en);
    }
    glob(&r, &id) || glob(&r, &name) || glob(&r, &en)
}

pub fn is_hidden(a: &App, rules: &[String]) -> bool {
    rules.iter().any(|r| rule_hits(r, a))
}

/// Разбор одного .desktop. None — запись не для нас (NoDisplay, Hidden, Terminal, не Application,
/// OnlyShowIn без KDE/N9, NotShowIn с KDE/N9, нет Name/Exec).
pub fn parse_desktop(txt: &str, id: &str) -> Option<App> {
    let (mut name, mut name_ru, mut exec, mut icon) = (None, None, None, String::new());
    let (mut gen, mut gen_ru, mut kw, mut kw_ru) = (String::new(), String::new(), String::new(), String::new());
    let mut cats = vec![];
    let mut ok = true;
    let mut in_main = false;
    let ours = |v: &str| v.split(';').any(|x| matches!(x.trim().to_lowercase().as_str(), "kde" | "n9"));
    for l in txt.lines() {
        if l.starts_with('[') {
            in_main = l.trim() == "[Desktop Entry]";
            continue;
        }
        if !in_main {
            continue;
        }
        match l.split_once('=') {
            Some(("Name", v)) => name = Some(v.to_string()),
            Some(("Name[ru]", v)) => name_ru = Some(v.to_string()),
            Some(("GenericName", v)) => gen = v.to_string(),
            Some(("GenericName[ru]", v)) => gen_ru = v.to_string(),
            Some(("Keywords", v)) => kw = v.replace(';', " "),
            Some(("Keywords[ru]", v)) => kw_ru = v.replace(';', " "),
            Some(("Categories", v)) => cats = v.split(';').filter(|x| !x.is_empty()).map(|x| x.to_string()).collect(),
            Some(("Exec", v)) => exec = Some(v.to_string()),
            Some(("Icon", v)) => icon = v.to_string(),
            Some(("NoDisplay", "true")) | Some(("Hidden", "true")) | Some(("Terminal", "true")) => ok = false,
            Some(("Type", t)) if t != "Application" => ok = false,
            Some(("OnlyShowIn", v)) if !v.trim().is_empty() && !ours(v) => ok = false,
            Some(("NotShowIn", v)) if ours(v) => ok = false,
            _ => {}
        }
    }
    if !ok {
        return None;
    }
    let en = name.clone()?;
    let exec = exec?;
    let shown = name_ru.or(name)?;
    let exec = exec.split_whitespace().filter(|w| !(w.len() == 2 && w.starts_with('%'))).collect::<Vec<_>>().join(" ");
    let a = App {
        id: id.to_string(),
        name: shown,
        exec,
        icon,
        name_en: en,
        generic: if gen_ru.is_empty() { gen.clone() } else { gen_ru.clone() },
        keywords: format!("{kw} {kw_ru}"),
        categories: cats,
    };
    Some(a)
}

/// Команда без полей %U/%f и пр. — ключ для поиска дублей.
fn exec_key(e: &str) -> String {
    e.split_whitespace().filter(|w| !(w.starts_with('%') && w.len() == 2)).collect::<Vec<_>>().join(" ")
}

/// Каталоги .desktop от старшего к младшему: при одинаковом id побеждает первый (пользовательский).
pub fn app_dirs() -> Vec<std::path::PathBuf> {
    let root = crate::root();
    let home = std::env::var("HOME").unwrap_or_default();
    let data = std::env::var("XDG_DATA_HOME").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| format!("{home}/.local/share"));
    let mut v = vec![
        format!("{data}/applications"),
        format!("{data}/flatpak/exports/share/applications"),
        format!("{root}/usr/local/share/applications"),
        format!("{root}/var/lib/flatpak/exports/share/applications"),
        format!("{root}/usr/share/applications"),
    ];
    // Без дублей: XDG_DATA_HOME может совпасть с ~/.local/share.
    let mut seen = std::collections::HashSet::new();
    v.retain(|p| seen.insert(p.clone()));
    v.into_iter().map(std::path::PathBuf::from).collect()
}

pub fn load(cfg: &Config) -> Vec<App> {
    load_from(&app_dirs(), cfg)
}

pub fn load_from(dirs: &[std::path::PathBuf], cfg: &Config) -> Vec<App> {
    let mut apps = vec![];
    let mut ids = std::collections::HashSet::new();
    for d in dirs {
        let Ok(dir) = fs::read_dir(d) else { continue };
        // Порядок read_dir не определён: сортируем, чтобы выбор между дублями был стабильным.
        let mut files: Vec<std::path::PathBuf> = dir.flatten().map(|e| e.path()).filter(|p| p.extension().and_then(|x| x.to_str()) == Some("desktop")).collect();
        files.sort();
        for p in files {
            let id = p.file_stem().and_then(|x| x.to_str()).unwrap_or("").to_string();
            // Уже видели этот id в каталоге выше — даже если там он скрыт (NoDisplay), нижний его не воскрешает.
            if !ids.insert(id.clone()) {
                continue;
            }
            let Ok(txt) = fs::read_to_string(&p) else { continue };
            if let Some(a) = parse_desktop(&txt, &id) {
                if !is_hidden(&a, &cfg.hidden) {
                    apps.push(a);
                }
            }
        }
    }
    apps.sort_by_key(|a| a.name.to_lowercase());
    // одинаковая команда запуска — одна запись (первая по имени)
    let mut seen = std::collections::HashSet::new();
    apps.retain(|a| seen.insert(exec_key(&a.exec)));
    // одинаковое имя при разных командах — различаем GenericName, иначе id
    let names: Vec<String> = apps.iter().map(|a| a.name.to_lowercase()).collect();
    for i in 0..apps.len() {
        if names.iter().filter(|n| **n == names[i]).count() > 1 {
            let suf = if !apps[i].generic.is_empty() && apps[i].generic.to_lowercase() != names[i] { apps[i].generic.clone() } else { apps[i].id.clone() };
            apps[i].name = format!("{} ({})", apps[i].name, suf);
        }
    }
    apps
}

/// Тихий период после последнего события, по которому каталог читается заново.
pub const RESCAN_DEBOUNCE_MS: u64 = 1000;

/// Дебаунс без таймеров: помнит момент последнего события, цикл событий просыпается к сроку.
#[derive(Default, Debug)]
pub struct Debounce {
    last: Option<std::time::Instant>,
}

impl Debounce {
    pub fn note(&mut self, now: std::time::Instant) {
        self.last = Some(now);
    }
    /// Сколько мс ждать до срока; None — событий нет, будить незачем.
    pub fn remaining_ms(&self, now: std::time::Instant) -> Option<i32> {
        let due = self.last? + std::time::Duration::from_millis(RESCAN_DEBOUNCE_MS);
        Some(due.saturating_duration_since(now).as_millis() as i32 + 1)
    }
    /// true один раз, когда тишина длилась достаточно.
    pub fn take_due(&mut self, now: std::time::Instant) -> bool {
        match self.last {
            Some(t) if now.saturating_duration_since(t) >= std::time::Duration::from_millis(RESCAN_DEBOUNCE_MS) => {
                self.last = None;
                true
            }
            _ => false,
        }
    }
}

/// inotify по каталогам .desktop. Нет каталога — следим за ближайшим существующим предком
/// (появление ~/.local/share/applications или flatpak exports тоже замечаем).
pub struct Watcher {
    fd: i32,
    dirs: Vec<std::path::PathBuf>,
    deb: Debounce,
}

impl Watcher {
    pub fn new(dirs: Vec<std::path::PathBuf>) -> Option<Self> {
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if fd < 0 {
            return None;
        }
        let mut w = Watcher { fd, dirs, deb: Debounce::default() };
        w.arm();
        Some(w)
    }
    pub fn fd(&self) -> i32 {
        self.fd
    }
    /// Повторный add_watch на тот же путь безопасен: inotify вернёт тот же wd.
    fn arm(&mut self) {
        use std::os::unix::ffi::OsStrExt;
        let dir_mask = libc::IN_CREATE | libc::IN_DELETE | libc::IN_MOVED_FROM | libc::IN_MOVED_TO | libc::IN_CLOSE_WRITE | libc::IN_ATTRIB | libc::IN_DELETE_SELF | libc::IN_MOVE_SELF;
        for d in &self.dirs {
            let mut p: &std::path::Path = d;
            let mut mask = dir_mask;
            while !p.is_dir() {
                // каталога нет: ждём его появления в ближайшем предке
                mask = libc::IN_CREATE | libc::IN_MOVED_TO;
                match p.parent() {
                    Some(up) if !up.as_os_str().is_empty() => p = up,
                    _ => break,
                }
            }
            if let Ok(c) = std::ffi::CString::new(p.as_os_str().as_bytes()) {
                unsafe { libc::inotify_add_watch(self.fd, c.as_ptr(), mask) };
            }
        }
    }
    /// Читает очередь. Событие по `*.desktop` или по самому каталогу запускает дебаунс.
    pub fn drain(&mut self, now: std::time::Instant) {
        let mut buf = [0u8; 8192];
        let mut structural = false;
        loop {
            let n = unsafe { libc::read(self.fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                if n < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                break;
            }
            let n = n as usize;
            let hdr = std::mem::size_of::<libc::inotify_event>();
            let mut off = 0;
            while off + hdr <= n {
                let ev = unsafe { std::ptr::read_unaligned(buf.as_ptr().add(off) as *const libc::inotify_event) };
                let len = ev.len as usize;
                let name = &buf[(off + hdr).min(n)..(off + hdr + len).min(n)];
                let name = &name[..name.iter().position(|&b| b == 0).unwrap_or(name.len())];
                let is_desktop = name.ends_with(b".desktop");
                let is_dir_event = name.is_empty() || ev.mask & (libc::IN_ISDIR as u32) != 0;
                if is_desktop || is_dir_event {
                    self.deb.note(now);
                    structural |= is_dir_event;
                }
                off += hdr + len;
            }
        }
        if structural {
            self.arm();
        }
    }
    pub fn remaining_ms(&self, now: std::time::Instant) -> Option<i32> {
        self.deb.remaining_ms(now)
    }
    pub fn take_due(&mut self, now: std::time::Instant) -> bool {
        self.deb.take_due(now)
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        unsafe { libc::close(self.fd) };
    }
}

#[cfg(test)]
mod dedup_tests {
    use super::*;
    #[test]
    fn exec_key_strips_fields() {
        assert_eq!(exec_key("loupe %U"), "loupe");
        assert_eq!(exec_key("papers --x %f"), "papers --x");
    }
    #[test]
    fn default_hides_terminals_and_hwloc() {
        let cfg = Config::default();
        let mk = |id: &str, name: &str| parse_desktop(&format!("[Desktop Entry]\nType=Application\nName={name}\nExec=x\nCategories=System;\n"), id).unwrap();
        for (id, n) in [("lstopo", "Hardware Locality lstopo"), ("org.gnome.Console", "Console"), ("org.kde.qmlkonsole", "Terminal")] {
            assert!(is_hidden(&mk(id, n), &cfg.hidden), "{id}");
        }
        assert!(!is_hidden(&mk("org.kde.konsole", "Konsole"), &cfg.hidden));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(id: &str, body: &str) -> Option<App> {
        parse_desktop(&format!("[Desktop Entry]\nType=Application\nExec=/usr/bin/{id} %U\n{body}\n"), id)
    }
    fn app(id: &str, body: &str) -> App {
        d(id, body).unwrap()
    }
    #[test]
    fn hides_development_category() {
        let r = Config::default().hidden;
        assert!(is_hidden(&app("org.kde.kate", "Name=Kate\nCategories=Qt;KDE;Utility;TextEditor;Development;"), &r));
        assert!(!is_hidden(&app("org.kde.kalk", "Name=Calculator\nCategories=Qt;KDE;Utility;Calculator;"), &r));
    }
    #[test]
    fn hides_qt_tools() {
        let r = Config::default().hidden;
        for (id, n) in [("assistant", "Qt Assistant"), ("designer", "Qt Designer"), ("linguist", "Qt Linguist"), ("qdbusviewer", "Qt D-Bus Viewer"), ("qv4l2", "Qt V4L2 test Utility"), ("qvidcap", "Qt V4L2 video capture utility"), ("cmake-gui", "CMake"), ("org.qt-project.qtcreator", "x")] {
            assert!(is_hidden(&app(id, &format!("Name={n}")), &r), "{id}");
        }
        assert!(is_hidden(&app("foo", "Name=Qt Quick Controls Gallery Example"), &r));
        assert!(!is_hidden(&app("org.kde.kclock", "Name=Clock"), &r));
        assert!(!is_hidden(&app("firefox", "Name=Firefox"), &r));
    }
    #[test]
    fn custom_rules() {
        let a = app("foo.bar", "Name=Foo\nCategories=Game;");
        assert!(is_hidden(&a, &["cat:game".into()]));
        assert!(is_hidden(&a, &["id:foo.*".into()]));
        assert!(is_hidden(&a, &["name:fo*".into()]));
        assert!(!is_hidden(&a, &["id:bar*".into()]));
        assert!(!is_hidden(&a, &[]));
    }
    #[test]
    fn desktop_flags() {
        assert!(d("x", "Name=X\nNoDisplay=true").is_none());
        assert!(d("x", "Name=X\nHidden=true").is_none());
        assert!(d("x", "Name=X\nOnlyShowIn=GNOME;XFCE;").is_none());
        assert!(d("x", "Name=X\nOnlyShowIn=KDE;").is_some());
        assert!(d("x", "Name=X\nNotShowIn=KDE;").is_none());
        assert!(d("x", "Name=X\nNotShowIn=GNOME;").is_some());
        assert!(parse_desktop("[Desktop Entry]\nType=Link\nName=X\nExec=y", "x").is_none());
        assert!(d("x", "Name=X\n[Desktop Action a]\nNoDisplay=true\nName=Y").is_some());
    }
    #[test]
    fn exec_field_codes_stripped() {
        assert_eq!(app("foo", "Name=Foo").exec, "/usr/bin/foo");
    }
    #[test]
    fn config_parse() {
        let c = parse_config("# c\nhidden = [\n \"cat:Development\", # x\n \"foo*\",\n]\n");
        assert_eq!(c.hidden, ["cat:Development", "foo*"]);
        let d = parse_config("");
        assert!(!d.hidden.is_empty());
        assert_eq!(parse_config("hidden = []").hidden.len(), 0);
        assert_eq!(parse_config("").desktop_mode, "android");
        assert_eq!(parse_config("desktop_mode = [\"grid\"]\n").desktop_mode, "grid");
        assert_eq!(parse_config("desktop_mode = [\"live\"]\n").desktop_mode, "live");
        assert_eq!(parse_config("hidden = [\"grid\"]\n").desktop_mode, "android");
    }
    #[test]
    fn glob_cases() {
        assert!(glob("a*c", "abc") && glob("*b*", "abc") && glob("abc", "abc") && glob("a*", "a"));
        assert!(!glob("a*c", "abd") && !glob("abc", "abcd") && !glob("*x*", "abc"));
    }
}

#[cfg(test)]
mod rescan_tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("n9-apps-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }
    fn put(dir: &std::path::Path, id: &str, name: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(format!("{id}.desktop")), format!("[Desktop Entry]\nType=Application\nName={name}\nExec=/usr/bin/{id}\n")).unwrap();
    }
    fn wait_events(w: &mut Watcher) -> bool {
        for _ in 0..50 {
            let t = Instant::now();
            w.drain(t);
            if w.remaining_ms(t).is_some() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[test]
    fn debounce_waits_for_quiet_and_fires_once() {
        let mut d = Debounce::default();
        let t0 = Instant::now();
        assert_eq!(d.remaining_ms(t0), None);
        assert!(!d.take_due(t0));
        d.note(t0);
        assert!(!d.take_due(t0 + Duration::from_millis(500)));
        d.note(t0 + Duration::from_millis(900)); // новое событие сдвигает срок
        assert!(!d.take_due(t0 + Duration::from_millis(1500)));
        let r = d.remaining_ms(t0 + Duration::from_millis(1500)).unwrap();
        assert!((300..=500).contains(&r), "{r}");
        assert!(d.take_due(t0 + Duration::from_millis(1950)));
        assert!(!d.take_due(t0 + Duration::from_millis(5000)), "один раз");
        assert_eq!(d.remaining_ms(t0 + Duration::from_millis(5000)), None);
    }

    #[test]
    fn load_from_merges_dirs_user_wins_and_sees_changes() {
        let base = tmp("merge");
        let (user, sys) = (base.join("user"), base.join("sys"));
        put(&sys, "ptyxis-old", "Old");
        put(&sys, "dup", "System Dup");
        put(&user, "dup", "User Dup");
        let cfg = Config { hidden: vec![], desktop_mode: "android".into() };
        let v = load_from(&[user.clone(), sys.clone()], &cfg);
        assert_eq!(v.len(), 2);
        assert_eq!(v.iter().find(|a| a.id == "dup").unwrap().name, "User Dup");
        put(&sys, "org.gnome.Ptyxis", "Ptyxis");
        fs::remove_file(sys.join("ptyxis-old.desktop")).unwrap();
        let v = load_from(&[user, sys], &cfg);
        let ids: Vec<&str> = v.iter().map(|a| a.id.as_str()).collect();
        assert!(ids.contains(&"org.gnome.Ptyxis") && !ids.contains(&"ptyxis-old"), "{ids:?}");
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn user_nodisplay_override_hides_system_entry() {
        let base = tmp("nodisp");
        let (user, sys) = (base.join("user"), base.join("sys"));
        put(&sys, "foo", "Foo");
        fs::create_dir_all(&user).unwrap();
        fs::write(user.join("foo.desktop"), "[Desktop Entry]\nType=Application\nName=Foo\nExec=foo\nNoDisplay=true\n").unwrap();
        let cfg = Config { hidden: vec![], desktop_mode: "android".into() };
        assert!(load_from(&[user, sys], &cfg).is_empty());
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn watcher_notices_add_remove_and_ignores_other_files() {
        let base = tmp("watch");
        let dir = base.join("applications");
        fs::create_dir_all(&dir).unwrap();
        let mut w = Watcher::new(vec![dir.clone()]).unwrap();
        fs::write(dir.join("mimeinfo.cache"), "x").unwrap();
        std::thread::sleep(Duration::from_millis(50));
        w.drain(Instant::now());
        assert!(w.remaining_ms(Instant::now()).is_none(), "чужие файлы не будят");
        put(&dir, "new", "New");
        assert!(wait_events(&mut w));
        assert!(!w.take_due(Instant::now()), "до тишины не срабатывает");
        assert!(w.take_due(Instant::now() + Duration::from_millis(1100)));
        fs::remove_file(dir.join("new.desktop")).unwrap();
        assert!(wait_events(&mut w), "удаление тоже событие");
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn watcher_waits_for_missing_dir_to_appear() {
        let base = tmp("late");
        let dir = base.join("share/applications");
        let mut w = Watcher::new(vec![dir.clone()]).unwrap();
        fs::create_dir_all(&dir).unwrap();
        assert!(wait_events(&mut w), "появление каталога");
        w.take_due(Instant::now() + Duration::from_secs(2));
        put(&dir, "late", "Late");
        assert!(wait_events(&mut w), "после появления каталог под наблюдением");
        let _ = fs::remove_dir_all(base);
    }
}
