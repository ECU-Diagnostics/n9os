// Модель каталога: записи, чтение папки, сортировка, .desktop, значки по типу, подписи (размер, «N объектов»).
use super::mime;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Dir,
    File,
    /// Ярлык приложения (.desktop, Type=Application): значок и имя из самого файла.
    App,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    /// Имя файла на диске.
    pub file: String,
    /// Подпись: для .desktop — Name=, иначе имя файла.
    pub name: String,
    pub kind: Kind,
    pub size: u64,
    pub mtime: i64,
    /// Для папок: число вложенных записей (None — не считали или нет доступа).
    pub count: Option<u32>,
    /// Абсолютный путь файла значка (тема Breeze и др.).
    pub icon: Option<String>,
    pub mime: String,
    pub thumbable: bool,
    pub symlink: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListErr {
    NotFound,
    Denied,
    Other,
}

pub type ListResult = Result<Vec<Entry>, ListErr>;

// ---------- Каталог «Рабочий стол» по xdg-user-dirs ----------

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

/// Значение XDG_*_DIR из текста user-dirs.dirs.
pub fn parse_user_dirs(text: &str, key: &str, home: &Path) -> Option<PathBuf> {
    for line in text.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix(key) else { continue };
        let Some(v) = rest.trim_start().strip_prefix('=') else { continue };
        let v = v.trim().trim_matches('"');
        if let Some(r) = v.strip_prefix("$HOME") {
            return Some(PathBuf::from(format!("{}{}", home.display(), r)));
        }
        if v.starts_with('/') {
            return Some(PathBuf::from(v));
        }
    }
    None
}

/// Рабочий стол: N9_DESKTOP_DIR → xdg-user-dirs → ~/Desktop → ~/Рабочий стол → ~.
pub fn desktop_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("N9_DESKTOP_DIR") {
        return PathBuf::from(p);
    }
    let h = home();
    let cfg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| h.join(".config"));
    if let Ok(t) = std::fs::read_to_string(cfg.join("user-dirs.dirs")) {
        if let Some(p) = parse_user_dirs(&t, "XDG_DESKTOP_DIR", &h) {
            if p.is_dir() {
                return p;
            }
        }
    }
    for n in ["Desktop", "Рабочий стол"] {
        let p = h.join(n);
        if p.is_dir() {
            return p;
        }
    }
    h
}

/// Особое имя значка папки (Документы, Загрузки, …) по XDG-каталогам пользователя.
pub fn special_folder_icon(path: &Path) -> Option<&'static str> {
    let h = home();
    if path == h {
        return Some("user-home");
    }
    let cfg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| h.join(".config"));
    let txt = std::fs::read_to_string(cfg.join("user-dirs.dirs")).unwrap_or_default();
    const KEYS: [(&str, &str, &str); 8] = [
        ("XDG_DESKTOP_DIR", "Desktop", "user-desktop"),
        ("XDG_DOCUMENTS_DIR", "Documents", "folder-documents"),
        ("XDG_DOWNLOAD_DIR", "Downloads", "folder-download"),
        ("XDG_MUSIC_DIR", "Music", "folder-music"),
        ("XDG_PICTURES_DIR", "Pictures", "folder-pictures"),
        ("XDG_VIDEOS_DIR", "Videos", "folder-videos"),
        ("XDG_TEMPLATES_DIR", "Templates", "folder-templates"),
        ("XDG_PUBLICSHARE_DIR", "Public", "folder-publicshare"),
    ];
    for (k, dflt, icon) in KEYS {
        let p = parse_user_dirs(&txt, k, &h).unwrap_or_else(|| h.join(dflt));
        if path == p && p != h {
            return Some(icon);
        }
    }
    None
}

// ---------- Значки ----------

/// Поиск файла значка с кэшем (общий для потока чтения папок). Точное имя, без «запасного» значка темы.
pub struct IconRes {
    root: String,
    cache: Mutex<HashMap<String, Option<String>>>,
}

impl IconRes {
    pub fn new(root: &str) -> Self {
        IconRes { root: root.to_string(), cache: Mutex::new(HashMap::new()) }
    }

    pub fn exact(&self, name: &str) -> Option<String> {
        if let Some(v) = self.cache.lock().unwrap().get(name) {
            return v.clone();
        }
        let found = crate::icons::find_icon_at(&self.root, name).filter(|p| {
            name.starts_with('/') || p.file_stem().and_then(|s| s.to_str()).map(|s| s == name).unwrap_or(false)
        });
        let v = found.map(|p| p.to_string_lossy().into_owned());
        self.cache.lock().unwrap().insert(name.to_string(), v.clone());
        v
    }

    /// Первый найденный из цепочки; если ничего — общий значок темы.
    pub fn chain(&self, names: &[String]) -> Option<String> {
        for n in names {
            if let Some(p) = self.exact(n) {
                return Some(p);
            }
        }
        crate::icons::find_icon_at(&self.root, "application-x-executable").map(|p| p.to_string_lossy().into_owned())
    }
}

// ---------- .desktop ----------

#[derive(Clone, Debug, PartialEq)]
pub struct AppInfo {
    pub name: String,
    pub icon: String,
}

fn locales() -> Vec<String> {
    let l = std::env::var("LC_MESSAGES").or_else(|_| std::env::var("LANG")).unwrap_or_else(|_| "ru_RU.UTF-8".into());
    let l = l.split('.').next().unwrap_or("").split('@').next().unwrap_or("").to_string();
    let mut v = vec![];
    if !l.is_empty() {
        v.push(l.clone());
        if let Some((a, _)) = l.split_once('_') {
            v.push(a.to_string());
        }
    }
    v
}

/// Разбор [Desktop Entry]. None — не приложение (Type != Application, Hidden).
pub fn parse_desktop(text: &str, langs: &[String]) -> Option<AppInfo> {
    let mut in_entry = false;
    let (mut name, mut icon, mut ty) = (None::<String>, String::new(), String::new());
    let mut loc: Vec<(usize, String)> = vec![];
    let mut hidden = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "Name" => name = Some(v.to_string()),
            "Icon" => icon = v.to_string(),
            "Type" => ty = v.to_string(),
            "Hidden" => hidden = v.eq_ignore_ascii_case("true"),
            _ => {
                if let Some(l) = k.strip_prefix("Name[").and_then(|s| s.strip_suffix(']')) {
                    if let Some(rank) = langs.iter().position(|x| x == l) {
                        loc.push((rank, v.to_string()));
                    }
                }
            }
        }
    }
    if ty != "Application" || hidden {
        return None;
    }
    loc.sort_by_key(|(r, _)| *r);
    let name = loc.into_iter().next().map(|(_, v)| v).or(name)?;
    Some(AppInfo { name, icon })
}

// ---------- Чтение папки ----------

fn mtime_of(md: &std::fs::Metadata) -> i64 {
    use std::os::unix::fs::MetadataExt;
    md.mtime()
}

/// Сравнение имён «по-человечески»: без учёта регистра, числа по значению (файл2 < файл10).
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (a, b): (Vec<char>, Vec<char>) = (a.to_lowercase().chars().collect(), b.to_lowercase().chars().collect());
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            let (si, sj) = (i, j);
            while i < a.len() && a[i].is_ascii_digit() {
                i += 1;
            }
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            let (na, nb): (String, String) = (a[si..i].iter().collect(), b[sj..j].iter().collect());
            let (ta, tb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
            let o = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
            if o != Ordering::Equal {
                return o;
            }
        } else {
            if a[i] != b[j] {
                return a[i].cmp(&b[j]);
            }
            i += 1;
            j += 1;
        }
    }
    (a.len() - i).cmp(&(b.len() - j))
}

pub fn sort_entries(v: &mut [Entry]) {
    v.sort_by(|a, b| {
        let da = a.kind == Kind::Dir;
        let db = b.kind == Kind::Dir;
        db.cmp(&da).then_with(|| natural_cmp(&a.name, &b.name)).then_with(|| a.file.cmp(&b.file))
    });
}

const COUNT_CAP: u32 = 5000;

fn count_children(p: &Path, show_hidden: bool) -> Option<u32> {
    let rd = std::fs::read_dir(p).ok()?;
    let mut n = 0u32;
    for e in rd.flatten() {
        if !show_hidden && e.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        n += 1;
        if n >= COUNT_CAP {
            break;
        }
    }
    Some(n)
}

pub fn scan(dir: &Path, show_hidden: bool, icons: &IconRes) -> ListResult {
    let rd = std::fs::read_dir(dir).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => ListErr::NotFound,
        std::io::ErrorKind::PermissionDenied => ListErr::Denied,
        _ => ListErr::Other,
    })?;
    let langs = locales();
    let folder = icons.exact("folder");
    let mut out = Vec::new();
    for de in rd.flatten() {
        let file = de.file_name().to_string_lossy().into_owned();
        if !show_hidden && file.starts_with('.') {
            continue;
        }
        let path = de.path();
        let symlink = de.file_type().map(|t| t.is_symlink()).unwrap_or(false);
        let md = std::fs::metadata(&path).ok();
        let is_dir = md.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        let (size, mtime) = md.as_ref().map(|m| (m.len(), mtime_of(m))).unwrap_or((0, 0));
        let exec = md
            .as_ref()
            .map(|m| {
                use std::os::unix::fs::PermissionsExt;
                m.permissions().mode() & 0o111 != 0 && !is_dir
            })
            .unwrap_or(false);
        let mut e = Entry {
            path: path.clone(),
            name: file.clone(),
            file: file.clone(),
            kind: if is_dir { Kind::Dir } else { Kind::File },
            size,
            mtime,
            count: None,
            icon: None,
            mime: String::new(),
            thumbable: false,
            symlink,
        };
        if is_dir {
            e.mime = "inode/directory".into();
            e.count = count_children(&path, show_hidden);
            e.icon = match special_folder_icon(&path) {
                Some(n) => icons.exact(n).or_else(|| folder.clone()),
                None => folder.clone(),
            };
        } else {
            e.mime = mime::mime_of(&file);
            e.thumbable = mime::is_image_thumbable(&file) && size > 0;
            let mut done = false;
            if file.ends_with(".desktop") && size < 256 * 1024 {
                if let Some(app) = std::fs::read_to_string(&path).ok().and_then(|t| parse_desktop(&t, &langs)) {
                    e.kind = Kind::App;
                    e.name = app.name;
                    e.icon = if app.icon.is_empty() { None } else { icons.exact(&app.icon) }
                        .or_else(|| icons.chain(&["application-x-executable".to_string()]));
                    done = true;
                }
            }
            if !done {
                e.icon = icons.chain(&mime::icon_chain(&e.mime, exec));
            }
        }
        out.push(e);
    }
    sort_entries(&mut out);
    Ok(out)
}

/// Путь для показа: домашний каталог заменён на «~».
pub fn display_path(p: &Path) -> String {
    let h = home();
    match p.strip_prefix(&h) {
        Ok(r) if r.as_os_str().is_empty() => "~".to_string(),
        Ok(r) => format!("~/{}", r.display()),
        Err(_) => p.display().to_string(),
    }
}

// ---------- Подписи ----------

/// «0 объектов», «1 объект», «2 объекта», «5 объектов», «21 объект».
pub fn plural_objects(n: u32) -> String {
    let (m10, m100) = (n % 10, n % 100);
    let w = if m10 == 1 && m100 != 11 {
        "объект"
    } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) {
        "объекта"
    } else {
        "объектов"
    };
    format!("{n} {w}")
}

/// Размер по-русски: «290 Б», «2,1 КиБ», «25,3 КиБ», «1,5 МиБ».
pub fn human_size(b: u64) -> String {
    if b < 1024 {
        return format!("{b} Б");
    }
    let units = ["КиБ", "МиБ", "ГиБ", "ТиБ"];
    let mut v = b as f64 / 1024.0;
    let mut u = 0;
    while v >= 1024.0 && u < units.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    let s = if v >= 100.0 { format!("{v:.0}") } else { format!("{v:.1}").replace('.', ",") };
    format!("{s} {}", units[u])
}

/// Вторичная подпись строки: для папок «N объектов», для файлов размер.
pub fn secondary(e: &Entry) -> String {
    match e.kind {
        Kind::Dir => e.count.map(|n| if n >= COUNT_CAP { format!("{}+ объектов", COUNT_CAP) } else { plural_objects(n) }).unwrap_or_default(),
        _ => human_size(e.size),
    }
}

/// Дата «25.10.2026» по местному времени.
pub fn date_str(ts: i64) -> String {
    let t: libc::time_t = ts as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    format!("{:02}.{:02}.{}", tm.tm_mday, tm.tm_mon + 1, tm.tm_year + 1900)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("n9-files-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn user_dirs_parse() {
        let t = "# c\nXDG_DESKTOP_DIR=\"$HOME/Рабочий стол\"\nXDG_MUSIC_DIR=\"/data/Музыка\"\n";
        let h = Path::new("/home/u");
        assert_eq!(parse_user_dirs(t, "XDG_DESKTOP_DIR", h).unwrap(), PathBuf::from("/home/u/Рабочий стол"));
        assert_eq!(parse_user_dirs(t, "XDG_MUSIC_DIR", h).unwrap(), PathBuf::from("/data/Музыка"));
        assert!(parse_user_dirs(t, "XDG_VIDEOS_DIR", h).is_none());
    }

    #[test]
    fn plurals_and_sizes_ru() {
        assert_eq!(plural_objects(0), "0 объектов");
        assert_eq!(plural_objects(1), "1 объект");
        assert_eq!(plural_objects(2), "2 объекта");
        assert_eq!(plural_objects(7), "7 объектов");
        assert_eq!(plural_objects(11), "11 объектов");
        assert_eq!(plural_objects(21), "21 объект");
        assert_eq!(plural_objects(112), "112 объектов");
        assert_eq!(human_size(290), "290 Б");
        assert_eq!(human_size(2150), "2,1 КиБ");
        assert_eq!(human_size(25_900), "25,3 КиБ");
        assert_eq!(human_size(5 * 1024 * 1024), "5,0 МиБ");
    }

    #[test]
    fn natural_order() {
        assert_eq!(natural_cmp("файл2", "файл10"), Ordering::Less);
        assert_eq!(natural_cmp("Б", "а"), Ordering::Greater);
        assert_eq!(natural_cmp("a01", "a1"), Ordering::Equal);
        assert_eq!(natural_cmp("abc", "abd"), Ordering::Less);
    }

    #[test]
    fn desktop_entry_localized() {
        let t = "[Desktop Entry]\nType=Application\nName=Files\nName[ru]=Файлы\nIcon=folder\n[Desktop Action x]\nName=Zzz\n";
        let a = parse_desktop(t, &["ru_RU".into(), "ru".into()]).unwrap();
        assert_eq!(a, AppInfo { name: "Файлы".into(), icon: "folder".into() });
        assert_eq!(parse_desktop(t, &[]).unwrap().name, "Files");
        assert!(parse_desktop("[Desktop Entry]\nType=Link\nName=x\n", &[]).is_none());
        assert!(parse_desktop("[Desktop Entry]\nType=Application\nName=x\nHidden=true\n", &[]).is_none());
    }

    #[test]
    fn scan_sorts_dirs_first_hides_dotfiles_counts() {
        let d = tmp("scan");
        std::fs::create_dir(d.join("Б-папка")).unwrap();
        std::fs::create_dir(d.join("а-папка")).unwrap();
        std::fs::write(d.join("а-папка/x.txt"), b"1").unwrap();
        std::fs::write(d.join("файл10.txt"), b"12").unwrap();
        std::fs::write(d.join("файл2.txt"), b"1").unwrap();
        std::fs::write(d.join(".скрытый"), b"1").unwrap();
        std::fs::write(d.join("app.desktop"), "[Desktop Entry]\nType=Application\nName=Мой\nIcon=none-such\n").unwrap();
        let ic = IconRes::new("");
        let v = scan(&d, false, &ic).unwrap();
        let names: Vec<_> = v.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["а-папка", "Б-папка", "Мой", "файл2.txt", "файл10.txt"]);
        assert_eq!(v[0].count, Some(1));
        assert_eq!(v[1].count, Some(0));
        assert_eq!(v[2].kind, Kind::App);
        assert_eq!(v[3].size, 1);
        assert_eq!(scan(&d.join("нет"), false, &ic).unwrap_err(), ListErr::NotFound);
        let all = scan(&d, true, &ic).unwrap();
        assert_eq!(all.len(), 6);
        let _ = std::fs::remove_dir_all(&d);
    }
}
