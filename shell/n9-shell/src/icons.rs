// Значки приложений по спецификации Freedesktop Icon Theme:
// index.theme, Inherits, svg/png/xpm, темы Breeze и hicolor, запасная иконка.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct IconCache {
    paths: HashMap<String, Option<String>>,
    /// Цепочка цвета папки (точный значок → `folder-<цвет>` → основа), отдельно от запасного `path`.
    places: HashMap<String, Option<String>>,
}

const FALLBACK: [&str; 3] = ["application-x-executable", "application-default-icon", "image-missing"];

fn join_root(root: &str, rel: &str) -> PathBuf {
    if root.is_empty() {
        PathBuf::from(rel)
    } else if rel.starts_with('/') {
        PathBuf::from(format!("{root}{rel}"))
    } else {
        PathBuf::from(root).join(rel)
    }
}

#[derive(Clone)]
struct DirSpec {
    rel: String,
    size: u32,
    /// 0 fixed, 1 scalable, 2 threshold
    kind: u8,
}

#[derive(Clone)]
struct Theme {
    dirs: Vec<DirSpec>,
    inherits: Vec<String>,
    missing: bool,
}

fn parse_theme(path: &Path) -> Theme {
    let Ok(txt) = std::fs::read_to_string(path) else {
        return Theme { dirs: vec![], inherits: vec![], missing: true };
    };
    let mut inherits = vec![];
    let mut listed: Vec<String> = vec![];
    let mut size: HashMap<String, u32> = HashMap::new();
    let mut kind: HashMap<String, u8> = HashMap::new();
    let mut min_s: HashMap<String, u32> = HashMap::new();
    let mut max_s: HashMap<String, u32> = HashMap::new();
    let mut section = String::new();
    for raw in txt.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            section = rest.trim_end_matches(']').trim().to_string();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let (k, v) = (k.trim(), v.trim());
        if section.eq_ignore_ascii_case("Icon Theme") {
            if k == "Inherits" {
                inherits = v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            } else if k == "Directories" {
                listed = v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            }
        } else if !section.is_empty() {
            match k {
                "Size" => {
                    if let Ok(n) = v.parse() {
                        size.insert(section.clone(), n);
                    }
                }
                "MinSize" => {
                    if let Ok(n) = v.parse() {
                        min_s.insert(section.clone(), n);
                    }
                }
                "MaxSize" => {
                    if let Ok(n) = v.parse() {
                        max_s.insert(section.clone(), n);
                    }
                }
                "Type" => {
                    let t = match v.to_ascii_lowercase().as_str() {
                        "scalable" => 1,
                        "threshold" => 2,
                        _ => 0,
                    };
                    kind.insert(section.clone(), t);
                }
                _ => {}
            }
        }
    }
    let dirs = listed
        .into_iter()
        .map(|rel| {
            let k = kind.get(&rel).copied().unwrap_or(0);
            let sz = if k == 1 {
                let a = min_s.get(&rel).copied().unwrap_or(16);
                let b = max_s.get(&rel).copied().unwrap_or(size.get(&rel).copied().unwrap_or(256));
                (a + b) / 2
            } else {
                size.get(&rel).copied().unwrap_or(48)
            };
            DirSpec { rel, size: sz, kind: k }
        })
        .collect();
    Theme { dirs, inherits, missing: false }
}

fn theme_of(root: &str, name: &str) -> Theme {
    thread_local! {
        static CACHE: std::cell::RefCell<HashMap<String, Theme>> = std::cell::RefCell::new(HashMap::new());
    }
    let key = format!("{root}\0{name}");
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if let Some(t) = c.get(&key) {
            return t.clone();
        }
        let p = join_root(root, &format!("/usr/share/icons/{name}/index.theme"));
        let t = parse_theme(&p);
        c.insert(key, t.clone());
        t
    })
}

struct Cand {
    rank: u8,
    dist: u32,
    order: u32,
    path: PathBuf,
}

fn consider(out: &mut Option<Cand>, path: PathBuf, rank: u8, size: u32, order: u32) {
    if !path.is_file() {
        return;
    }
    let dist = (size as i32 - 128).unsigned_abs();
    let better = match out {
        None => true,
        Some(c) => (rank, dist, order) < (c.rank, c.dist, c.order),
    };
    if better {
        *out = Some(Cand { rank, dist, order, path });
    }
}

fn files_in(dir: &Path, name: &str, size: u32, kind: u8, order: u32, out: &mut Option<Cand>) {
    let svg = kind == 1;
    let rank_svg = if svg { 0 } else { 1 };
    consider(out, dir.join(format!("{name}.svg")), rank_svg, size, order);
    consider(out, dir.join(format!("{name}.png")), 2, size, order);
    consider(out, dir.join(format!("{name}.xpm")), 3, size, order);
}

fn scan_theme(root: &str, theme: &str, icon: &str, order: &mut u32, out: &mut Option<Cand>) {
    let base = join_root(root, &format!("/usr/share/icons/{theme}"));
    let spec = theme_of(root, theme);
    if !spec.missing && !spec.dirs.is_empty() {
        for d in &spec.dirs {
            files_in(&base.join(&d.rel), icon, d.size, d.kind, *order, out);
            *order += 1;
        }
        return;
    }
    // Нет index.theme — короткий обход привычных каталогов Breeze/hicolor.
    for cat in ["apps", "devices", "places", "status", "categories", "actions"] {
        for (sz, name_sz, kind) in [(128u32, "scalable", 1u8), (128, "128x128", 0), (96, "96x96", 0), (64, "64x64", 0), (64, "64", 0), (48, "48x48", 0), (48, "48", 0), (32, "32", 0), (256, "256x256", 0)] {
            files_in(&base.join(name_sz).join(cat), icon, sz, kind, *order, out);
            files_in(&base.join(cat).join(name_sz), icon, sz, kind, *order, out);
            *order += 1;
        }
    }
}

/// Ранг пути, пришедшего из родительской темы: svg предпочтительнее png.
fn inherited_rank(path: &Path) -> u8 {
    match path.extension().and_then(|s| s.to_str()) {
        Some("svg") => 0,
        Some("png") => 2,
        Some("xpm") => 3,
        _ => 2,
    }
}

fn lookup(root: &str, theme: &str, icon: &str, seen: &mut HashSet<String>, order: &mut u32) -> Option<PathBuf> {
    if !seen.insert(theme.to_string()) || seen.len() > 8 {
        return None;
    }
    let mut best: Option<Cand> = None;
    scan_theme(root, theme, icon, order, &mut best);
    if best.as_ref().map(|c| c.rank == 0).unwrap_or(false) {
        return best.map(|c| c.path);
    }
    let inherits = theme_of(root, theme).inherits;
    for parent in inherits {
        if let Some(p) = lookup(root, &parent, icon, seen, order) {
            let sz = 128;
            let rank = inherited_rank(&p);
            consider(&mut best, p, rank, sz, *order);
        }
    }
    best.map(|c| c.path)
}

/// Найти файл значка. `root` — префикс корня (N9_ROOT), пустая строка — настоящий корень.
pub fn find_icon_at(root: &str, name: &str) -> Option<PathBuf> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    if name.starts_with('/') {
        // N9_ROOT/armroot раньше файла на хосте: /usr/share на ПК — чужой.
        if !root.is_empty() {
            let pref = join_root(root, name);
            if pref.is_file() {
                return Some(pref);
            }
        }
        let plain = PathBuf::from(name);
        return plain.is_file().then_some(plain);
    }
    let name = bare_name(name);
    if let Some(p) = find_named(root, name) {
        return Some(p);
    }
    if !FALLBACK.contains(&name) {
        for fb in FALLBACK {
            if let Some(p) = find_icon_at(root, fb) {
                return Some(p);
            }
        }
    }
    None
}

pub fn find_icon(name: &str) -> Option<PathBuf> {
    find_icon_at(crate::root(), name)
}

fn bare_name(name: &str) -> &str {
    name.strip_suffix(".png")
        .or_else(|| name.strip_suffix(".svg"))
        .or_else(|| name.strip_suffix(".xpm"))
        .unwrap_or(name)
}

/// Тема и pixmaps, без запасного `application-x-executable`.
fn find_named(root: &str, name: &str) -> Option<PathBuf> {
    if name.is_empty() {
        return None;
    }
    let mut seen = HashSet::new();
    let mut order = 0u32;
    for theme in ["breeze", "Breeze_Light", "breeze-dark", "hicolor", "Adwaita", "AdwaitaLegacy"] {
        if let Some(p) = lookup(root, theme, name, &mut seen, &mut order) {
            return Some(p);
        }
        seen.clear();
    }
    for ext in ["svg", "png", "xpm"] {
        let p = join_root(root, &format!("/usr/share/pixmaps/{name}.{ext}"));
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

const PLACE_COLORS: [&str; 5] = ["red", "yellow", "orange", "green", "blue"];

/// Имена по порядку: как просили, затем `folder-<цвет>` Breeze, затем основа без суффикса.
/// `folder-documents-green` в Breeze нет, `folder-green` есть.
pub fn place_names(name: &str) -> Vec<String> {
    let mut names = vec![name.to_string()];
    if let Some((stem, color)) = name.rsplit_once('-') {
        if PLACE_COLORS.contains(&color) {
            let colored = format!("folder-{color}");
            if colored != name {
                names.push(colored);
            }
            if !stem.is_empty() && !names.iter().any(|n| n == stem) {
                names.push(stem.to_string());
            }
        }
    }
    names
}

/// Цветная папка. Абсолютный путь — как обычный значок. Иначе цепочка `place_names`,
/// и только потом запасной значок приложения.
pub fn resolve_place_at(root: &str, name: &str) -> Option<PathBuf> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    if name.starts_with('/') {
        return find_icon_at(root, name);
    }
    for cand in place_names(name) {
        if let Some(p) = find_named(root, bare_name(&cand)) {
            return Some(p);
        }
    }
    find_icon_at(root, name)
}

impl IconCache {
    /// Абсолютный путь к значку `name` (с префиксом N9_ROOT) для Canvas::app_icon; None — не найден даже запасной.
    pub fn path(&mut self, name: &str) -> Option<String> {
        if name.is_empty() {
            return None;
        }
        self.paths.entry(name.to_string()).or_insert_with(|| find_icon(name).map(|p| p.to_string_lossy().into_owned())).clone()
    }

    /// Значок места с цветом папки. Не подменяет промах серым `application-x-executable`,
    /// пока не перебраны `folder-<цвет>` и основа.
    pub fn place(&mut self, name: &str) -> Option<String> {
        if name.is_empty() {
            return None;
        }
        if let Some(hit) = self.places.get(name) {
            return hit.clone();
        }
        let found = resolve_place_at(crate::root(), name).map(|p| p.to_string_lossy().into_owned());
        self.places.insert(name.to_string(), found.clone());
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(p: &Path) {
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(p, b"x").unwrap();
    }

    #[test]
    fn theme_inherits_and_prefers_scalable_svg() {
        let root = std::env::temp_dir().join(format!("n9-icons-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let r = root.to_string_lossy().to_string();
        let breeze = root.join("usr/share/icons/breeze");
        std::fs::create_dir_all(breeze.join("apps/48")).unwrap();
        std::fs::create_dir_all(breeze.join("apps/scalable")).unwrap();
        std::fs::write(
            breeze.join("index.theme"),
            "[Icon Theme]\nName=Breeze\nInherits=hicolor\nDirectories=apps/48,apps/scalable\n\n[apps/48]\nSize=48\nType=Fixed\n\n[apps/scalable]\nSize=128\nMinSize=16\nMaxSize=256\nType=Scalable\n",
        )
        .unwrap();
        touch(&breeze.join("apps/48/demo.png"));
        touch(&breeze.join("apps/scalable/demo.svg"));
        let hicolor = root.join("usr/share/icons/hicolor");
        std::fs::create_dir_all(&hicolor).unwrap();
        std::fs::write(hicolor.join("index.theme"), "[Icon Theme]\nName=Hicolor\nDirectories=48x48/apps\n\n[48x48/apps]\nSize=48\nType=Fixed\n").unwrap();
        touch(&hicolor.join("48x48/apps/onlyhicolor.png"));
        touch(&root.join("usr/share/pixmaps/pix.svg"));
        let demo = find_icon_at(&r, "demo").unwrap();
        assert!(demo.ends_with("apps/scalable/demo.svg"), "{demo:?}");
        let h = find_icon_at(&r, "onlyhicolor").unwrap();
        assert!(h.ends_with("onlyhicolor.png"), "{h:?}");
        let p = find_icon_at(&r, "pix").unwrap();
        assert!(p.ends_with("pix.svg"), "{p:?}");
        let abs = breeze.join("apps/48/demo.png");
        assert_eq!(find_icon_at(&r, abs.to_str().unwrap()).unwrap(), abs);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fallback_icon_when_missing() {
        let root = std::env::temp_dir().join(format!("n9-icons-fb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let r = root.to_string_lossy().to_string();
        touch(&root.join("usr/share/icons/hicolor/48x48/apps/application-x-executable.png"));
        std::fs::create_dir_all(root.join("usr/share/icons/hicolor")).unwrap();
        std::fs::write(root.join("usr/share/icons/hicolor/index.theme"), "[Icon Theme]\nDirectories=48x48/apps\n\n[48x48/apps]\nSize=48\nType=Fixed\n").unwrap();
        let p = find_icon_at(&r, "no-such-app").unwrap();
        assert!(p.ends_with("application-x-executable.png"), "{p:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn place_names_try_breeze_color_then_base() {
        assert_eq!(
            place_names("folder-documents-green"),
            vec!["folder-documents-green".to_string(), "folder-green".into(), "folder-documents".into()]
        );
        assert_eq!(place_names("folder-green"), vec!["folder-green".to_string(), "folder".into()]);
        assert_eq!(place_names("firefox"), vec!["firefox".to_string()]);
    }

    #[test]
    fn colored_folder_uses_folder_green_not_executable() {
        let root = std::env::temp_dir().join(format!("n9-icons-color-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let r = root.to_string_lossy().to_string();
        let breeze = root.join("usr/share/icons/breeze");
        std::fs::create_dir_all(breeze.join("places/48")).unwrap();
        std::fs::write(
            breeze.join("index.theme"),
            "[Icon Theme]\nName=Breeze\nDirectories=places/48\n\n[places/48]\nSize=48\nType=Fixed\n",
        )
        .unwrap();
        touch(&breeze.join("places/48/folder-green.svg"));
        touch(&breeze.join("places/48/folder-documents.svg"));
        touch(&breeze.join("places/48/application-x-executable.svg"));
        let green = resolve_place_at(&r, "folder-documents-green").unwrap();
        assert!(green.ends_with("folder-green.svg"), "{green:?}");
        let docs = resolve_place_at(&r, "folder-documents").unwrap();
        assert!(docs.ends_with("folder-documents.svg"), "{docs:?}");
        let miss = resolve_place_at(&r, "no-such").unwrap();
        assert!(miss.ends_with("application-x-executable.svg"), "{miss:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    struct Rm(PathBuf);
    impl Drop for Rm {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn absolute_path_prefers_nonempty_root() {
        let root = std::env::temp_dir().join(format!("n9-icons-abs-{}", std::process::id()));
        let _rm = Rm(root.clone());
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let r = root.to_string_lossy().to_string();
        let abs_name = format!("/n9-no-such-icon-dir-{}/marker.png", std::process::id());
        let pref = PathBuf::from(format!("{r}{abs_name}"));
        touch(&pref);
        assert_eq!(find_icon_at(&r, &abs_name).unwrap(), pref);
        assert!(find_icon_at("", &abs_name).is_none());
        let host = root.join("host-icon.png");
        touch(&host);
        let host_s = host.to_str().unwrap();
        let both = PathBuf::from(format!("{r}{host_s}"));
        touch(&both);
        assert_eq!(find_icon_at(&r, host_s).unwrap(), both);
        std::fs::remove_file(&both).unwrap();
        assert_eq!(find_icon_at(&r, host_s).unwrap(), host);
        assert_eq!(find_icon_at("", host_s).unwrap(), host);
        assert!(find_icon_at(&r, "/n9-no-such-icon-dir-missing/gone.png").is_none());
    }

    #[test]
    fn inherited_svg_outranks_png_own_scalable_stays() {
        let root = std::env::temp_dir().join(format!("n9-icons-inh-{}", std::process::id()));
        let _rm = Rm(root.clone());
        let _ = std::fs::remove_dir_all(&root);
        let r = root.to_string_lossy().to_string();
        let breeze = root.join("usr/share/icons/breeze");
        let hicolor = root.join("usr/share/icons/hicolor");
        std::fs::create_dir_all(breeze.join("apps/128")).unwrap();
        std::fs::create_dir_all(breeze.join("apps/scalable")).unwrap();
        std::fs::create_dir_all(hicolor.join("scalable/apps")).unwrap();
        std::fs::create_dir_all(hicolor.join("128x128/apps")).unwrap();
        std::fs::write(
            breeze.join("index.theme"),
            "[Icon Theme]\nName=Breeze\nInherits=hicolor\nDirectories=apps/128,apps/scalable\n\n[apps/128]\nSize=128\nType=Fixed\n\n[apps/scalable]\nSize=128\nMinSize=16\nMaxSize=256\nType=Scalable\n",
        )
        .unwrap();
        std::fs::write(
            hicolor.join("index.theme"),
            "[Icon Theme]\nName=Hicolor\nDirectories=scalable/apps,128x128/apps\n\n[scalable/apps]\nSize=128\nMinSize=128\nMaxSize=128\nType=Scalable\n\n[128x128/apps]\nSize=128\nType=Fixed\n",
        )
        .unwrap();
        touch(&breeze.join("apps/128/demo.png"));
        touch(&breeze.join("apps/128/plain.png"));
        touch(&breeze.join("apps/128/old.png"));
        touch(&breeze.join("apps/128/fixedsvg.svg"));
        touch(&breeze.join("apps/scalable/owns.svg"));
        touch(&hicolor.join("scalable/apps/demo.svg"));
        touch(&hicolor.join("scalable/apps/owns.svg"));
        touch(&hicolor.join("scalable/apps/fixedsvg.svg"));
        touch(&hicolor.join("128x128/apps/plain.png"));
        touch(&hicolor.join("128x128/apps/old.xpm"));
        let demo = find_icon_at(&r, "demo").unwrap();
        assert!(demo.ends_with("hicolor/scalable/apps/demo.svg"), "{demo:?}");
        let fixed = find_icon_at(&r, "fixedsvg").unwrap();
        assert!(fixed.ends_with("hicolor/scalable/apps/fixedsvg.svg"), "{fixed:?}");
        let owns = find_icon_at(&r, "owns").unwrap();
        assert!(owns.ends_with("breeze/apps/scalable/owns.svg"), "{owns:?}");
        let plain = find_icon_at(&r, "plain").unwrap();
        assert!(plain.ends_with("breeze/apps/128/plain.png"), "{plain:?}");
        let old = find_icon_at(&r, "old").unwrap();
        assert!(old.ends_with("breeze/apps/128/old.png"), "{old:?}");
    }
}
