//! Обои: список PNG из /usr/share/wallpapers/*/contents/images*/ и ~/Pictures.
//! Выбор пишется одной строкой-путём в ~/.config/n9/wallpaper (его читают оболочка и экран блокировки).
//! Демо и N9_DUMP файл не пишут.

use crate::nav::Effect;
use crate::theme;
use crate::widgets::{Canvas, Row};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wp {
    pub name: String,
    pub path: PathBuf,
}

#[derive(Clone, Copy)]
struct Zone {
    y0: f32,
    y1: f32,
    index: usize,
}

pub struct WallPage {
    items: Vec<Wp>,
    current: Option<PathBuf>,
    status: String,
    zones: Vec<Zone>,
    live: bool,
}

/// Из каждого пакета обоев берётся самый большой PNG, отдельно светлый и тёмный вариант.
pub fn scan(system_root: &Path, pictures: &Path) -> Vec<Wp> {
    let mut out = Vec::new();
    let mut pkgs: Vec<PathBuf> = std::fs::read_dir(system_root)
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect())
        .unwrap_or_default();
    pkgs.sort();
    for pkg in pkgs {
        let base = pkg.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        for (sub, suffix) in [("images", ""), ("images_dark", " (тёмные)")] {
            if let Some(p) = biggest_png(&pkg.join("contents").join(sub)) {
                out.push(Wp { name: format!("{base}{suffix}"), path: p });
            }
        }
    }
    let mut pics: Vec<PathBuf> = std::fs::read_dir(pictures)
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| is_png(p)).collect())
        .unwrap_or_default();
    pics.sort();
    for p in pics {
        let name = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        out.push(Wp { name, path: p });
    }
    out
}

fn is_png(p: &Path) -> bool {
    p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png"))
}

fn biggest_png(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| is_png(p))
        .max_by_key(|p| (std::fs::metadata(p).map(|m| m.len()).unwrap_or(0), p.clone()))
}

fn config_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("N9_CONFIG_DIR").filter(|s| !s.is_empty()) {
        return PathBuf::from(d);
    }
    PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| "/tmp".into())).join(".config/n9")
}

pub fn config_file() -> PathBuf {
    config_dir().join("wallpaper")
}

pub fn read_current(file: &Path) -> Option<PathBuf> {
    let t = std::fs::read_to_string(file).ok()?;
    let l = t.lines().next()?.trim();
    if l.is_empty() { None } else { Some(PathBuf::from(l)) }
}

pub fn write_current(file: &Path, wall: &Path) -> Result<(), String> {
    if let Some(d) = file.parent() {
        std::fs::create_dir_all(d).map_err(|_| "Не удалось записать обои".to_string())?;
    }
    let tmp = file.with_extension("tmp");
    std::fs::write(&tmp, format!("{}\n", wall.display())).map_err(|_| "Не удалось записать обои".to_string())?;
    std::fs::rename(&tmp, file).map_err(|_| "Не удалось записать обои".to_string())
}

impl WallPage {
    pub fn demo() -> Self {
        let items = vec![
            Wp { name: "Next (тёмные)".into(), path: "/demo/next-dark.png".into() },
            Wp { name: "Next".into(), path: "/demo/next.png".into() },
        ];
        Self { current: Some(items[0].path.clone()), items, status: String::new(), zones: Vec::new(), live: false }
    }

    pub fn live() -> Self {
        if !crate::nav::mutations_allowed() {
            return Self::demo();
        }
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
        let mut p = Self {
            items: scan(Path::new("/usr/share/wallpapers"), &home.join("Pictures")),
            current: read_current(&config_file()),
            status: String::new(),
            zones: Vec::new(),
            live: true,
        };
        if p.current.is_none() {
            // оболочка по умолчанию берёт тёмный вариант Next
            p.current = p.items.iter().find(|w| w.name == "Next (тёмные)").map(|w| w.path.clone());
        }
        p
    }

    pub fn show(&mut self, view: &str) {
        self.zones.clear();
        match view {
            "empty" => {
                self.items.clear();
                self.status.clear();
            }
            "main" if !self.live => {
                *self = Self::demo();
            }
            _ => {}
        }
    }

    pub fn title(&self) -> String {
        "Обои".into()
    }

    pub fn on_back(&mut self) -> bool {
        false
    }

    pub fn draw(&mut self, c: &mut Canvas) -> f32 {
        let mut y = 0.0;
        let mut zones = Vec::new();
        if !self.status.is_empty() {
            y += c.paragraph(y, &self.status);
        }
        if self.items.is_empty() {
            y += c.empty(y, "Нет обоев");
            self.zones = zones;
            return y;
        }
        for (i, w) in self.items.iter().enumerate() {
            let mark = if self.current.as_deref() == Some(w.path.as_path()) { Some("✓") } else { None };
            let y0 = y;
            y += c.row(
                y,
                &Row { icon_bg: theme::PURPLE, glyph: theme::IMAGE, title: &w.name, subtitle: None, trailing: mark, chevron: false },
            );
            zones.push(Zone { y0, y1: y, index: i });
        }
        self.zones = zones;
        y
    }

    pub fn on_press(&mut self, _x: f32, _y: f32) -> bool {
        false
    }

    pub fn on_drag(&mut self, _x: f32, _y: f32) {}

    pub fn on_release(&mut self) {}

    pub fn on_tap(&mut self, _x: f32, content_y: f32) -> Effect {
        if !content_y.is_finite() || content_y < 0.0 {
            return Effect::None;
        }
        let Some(z) = self.zones.iter().find(|z| content_y >= z.y0 && content_y < z.y1).copied() else {
            return Effect::None;
        };
        self.choose(z.index);
        Effect::Dirty
    }

    pub fn choose(&mut self, index: usize) {
        let Some(w) = self.items.get(index) else { return };
        let path = w.path.clone();
        if self.live && crate::nav::mutations_allowed() {
            if let Err(e) = write_current(&config_file(), &path) {
                self.status = e;
                return;
            }
        }
        self.status.clear();
        self.current = Some(path);
    }

    pub fn wants_keyboard(&self) -> bool {
        false
    }

    pub fn keyboard_secret(&self) -> bool {
        false
    }

    pub fn commit_text(&mut self, _: &str) {}

    pub fn preedit_text(&mut self, _: &str) {}

    pub fn delete_surrounding(&mut self, _: usize, _: usize) {}

    pub fn summary(&self) -> String {
        self.current
            .as_ref()
            .and_then(|c| self.items.iter().find(|w| &w.path == c))
            .map(|w| w.name.clone())
            .unwrap_or_else(|| "По умолчанию".into())
    }

    pub fn refresh(&mut self) {
        if self.live && crate::nav::mutations_allowed() {
            self.current = read_current(&config_file()).or_else(|| self.current.take());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("n9wall-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn scan_picks_biggest_png_per_variant() {
        let d = tmp("scan");
        let sys = d.join("sys");
        for (sub, f, n) in [("images", "a.png", 5), ("images", "b.png", 50), ("images_dark", "c.png", 7), ("images", "t.jpg", 999)] {
            let p = sys.join("Next/contents").join(sub);
            std::fs::create_dir_all(&p).unwrap();
            std::fs::write(p.join(f), vec![0u8; n]).unwrap();
        }
        std::fs::create_dir_all(d.join("pics")).unwrap();
        std::fs::write(d.join("pics/mine.png"), b"x").unwrap();
        std::fs::write(d.join("pics/x.txt"), b"x").unwrap();
        let v = scan(&sys, &d.join("pics"));
        let names: Vec<_> = v.iter().map(|w| w.name.as_str()).collect();
        assert_eq!(names, ["Next", "Next (тёмные)", "mine"]);
        assert!(v[0].path.ends_with("b.png"));
        assert!(scan(&d.join("none"), &d.join("none")).is_empty());
    }

    #[test]
    fn write_read_roundtrip_and_choose() {
        let d = tmp("rw");
        let f = d.join("n9/wallpaper");
        assert_eq!(read_current(&f), None);
        write_current(&f, Path::new("/x/y.png")).unwrap();
        assert_eq!(read_current(&f), Some(PathBuf::from("/x/y.png")));
        write_current(&f, Path::new("/z.png")).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "/z.png\n");
    }

    #[test]
    fn demo_tap_selects_and_summary() {
        let mut p = WallPage::demo();
        assert_eq!(p.summary(), "Next (тёмные)");
        p.zones = vec![Zone { y0: 0.0, y1: 50.0, index: 0 }, Zone { y0: 50.0, y1: 100.0, index: 1 }];
        assert_eq!(p.on_tap(1.0, 60.0), Effect::Dirty);
        assert_eq!(p.summary(), "Next");
        assert_eq!(p.on_tap(1.0, 500.0), Effect::None);
        assert_eq!(p.on_tap(1.0, f32::NAN), Effect::None);
        p.show("empty");
        assert!(p.items.is_empty());
    }
}
