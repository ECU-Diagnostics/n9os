//! Загрузка растров иконок для атласа (агент T): значки приложений из тем (svg через resvg, png через tiny-skia),
//! поиск как в `n9-gfx/src/icons.rs` (hicolor, Breeze, Papirus, Adwaita, pixmaps). resvg — один раз на (имя, размер):
//! удачный растр лежит в прогреве (потолок ~8 МБ, без сброса) и копируется в GPU-атлас. Значки Material здесь не нужны.

use crate::atlas::{IconImage, IconSource};
use std::collections::{HashMap, HashSet, VecDeque};
use tiny_skia::{Pixmap, PixmapPaint, Transform};

/// Потолок CPU-прогрева. Дальше новые растры не запоминаем (в атлас текущий вызов ещё может попасть).
const WARM_MAX_BYTES: usize = 8 << 20;
/// Потолок `insert`. Старые ключи вытесняются; одна запись больше потолка остаётся одна, байты учитываются.
const PINNED_MAX_BYTES: usize = 8 << 20;

pub struct ThemeIcons {
    pub dirs: Vec<String>,
    /// Растры, положенные приложением напрямую (например, из памяти): (имя, px) -> RGBA premul.
    pinned: HashMap<(String, u32), IconImage>,
    /// Порядок вставки: с головы вытесняем.
    pinned_order: VecDeque<(String, u32)>,
    pinned_bytes: usize,
    /// Прогрев и «файла нет». Сбросом обычного кэша не владеем — карта сама не чистится.
    warm: HashMap<(String, u32), Option<IconImage>>,
    warm_bytes: usize,
    /// Растр не влез в прогрев: ключ без пикселей, чтобы не декодировать его снова.
    warm_skip: HashSet<(String, u32)>,
}

impl Default for ThemeIcons {
    fn default() -> Self {
        ThemeIcons {
            dirs: vec!["/usr/share/icons/hicolor".into(), "/usr/share/icons/breeze".into(), "/usr/share/icons/Papirus".into(), "/usr/share/icons/Adwaita".into()],
            pinned: Default::default(),
            pinned_order: VecDeque::new(),
            pinned_bytes: 0,
            warm: Default::default(),
            warm_bytes: 0,
            warm_skip: HashSet::new(),
        }
    }
}

impl ThemeIcons {
    pub fn new() -> Self {
        Self::default()
    }
    /// Положить свой растр (аналог `AppIcons::insert`). Потолок ~8 МБ, старые ключи вытесняются.
    pub fn insert(&mut self, name: &str, px: u32, img: IconImage) {
        let k = (name.to_string(), px);
        let sz = img.rgba.len();
        self.warm_skip.remove(&k);
        if let Some(old) = self.pinned.remove(&k) {
            self.pinned_bytes = self.pinned_bytes.saturating_sub(old.rgba.len());
            self.pinned_order.retain(|x| x != &k);
        }
        if sz > PINNED_MAX_BYTES {
            // больше потолка — храним её одну и учитываем байты, а не выбрасываем молча
            self.pinned.clear();
            self.pinned_order.clear();
            self.pinned_bytes = 0;
        } else {
            while self.pinned_bytes.saturating_add(sz) > PINNED_MAX_BYTES {
                let Some(old_k) = self.pinned_order.pop_front() else {
                    self.pinned.clear();
                    self.pinned_bytes = 0;
                    break;
                };
                if let Some(old) = self.pinned.remove(&old_k) {
                    self.pinned_bytes = self.pinned_bytes.saturating_sub(old.rgba.len());
                }
            }
        }
        self.pinned_bytes = self.pinned_bytes.saturating_add(sz);
        self.pinned_order.push_back(k.clone());
        self.pinned.insert(k, img);
    }

    fn resident(&self, name: &str, px: u32) -> bool {
        let k = (name.to_string(), px);
        self.pinned.contains_key(&k) || self.warm.contains_key(&k)
    }

    /// До `budget` ещё холодных имён тем же `load`, что атлас. На потолке ~8 МБ возвращает 0.
    pub fn preload_some(&mut self, names: &[String], px: u32, budget: usize) -> usize {
        if self.warm_bytes >= WARM_MAX_BYTES {
            return 0;
        }
        let mut loaded = 0usize;
        for name in names {
            if self.resident(name, px) {
                continue;
            }
            if loaded >= budget {
                break;
            }
            let k = (name.clone(), px);
            if self.warm_skip.contains(&k) {
                // уже не влезло: не декодируем снова и не копим Pixmap
                return 0;
            }
            let img = self.load(name, px);
            let stored = self.warm.contains_key(&k) || self.pinned.contains_key(&k);
            if img.is_some() && !stored {
                self.warm_skip.insert(k);
                return 0;
            }
            loaded += 1;
        }
        names.iter().filter(|n| !self.resident(n, px)).count()
    }

    fn find(&self, name: &str, px: u32) -> Option<std::path::PathBuf> {
        use std::path::PathBuf;
        if name.starts_with('/') {
            return Some(PathBuf::from(name));
        }
        let mut best_png: Option<(u32, PathBuf)> = None;
        for theme in &self.dirs {
            for scalable in ["scalable/apps", "apps/scalable"] {
                let p = PathBuf::from(format!("{theme}/{scalable}/{name}.svg"));
                if p.exists() {
                    return Some(p);
                }
            }
            let Ok(rd) = std::fs::read_dir(theme) else { continue };
            for e in rd.flatten() {
                let d = e.file_name().to_string_lossy().to_string();
                let Some(sz) = d.split('x').next().and_then(|s| s.parse::<u32>().ok()) else { continue };
                let p = e.path().join("apps").join(format!("{name}.png"));
                if p.exists() {
                    let better = match &best_png {
                        None => true,
                        Some((b, _)) => {
                            let ok_new = sz >= px;
                            let ok_old = *b >= px;
                            (ok_new && !ok_old) || (ok_new == ok_old && (sz as i64 - px as i64).abs() < (*b as i64 - px as i64).abs())
                        }
                    };
                    if better {
                        best_png = Some((sz, p));
                    }
                }
            }
        }
        if let Some((_, p)) = best_png {
            return Some(p);
        }
        for ext in ["svg", "png"] {
            let p = PathBuf::from(format!("/usr/share/pixmaps/{name}.{ext}"));
            if p.exists() {
                return Some(p);
            }
        }
        None
    }

    fn load_pixmap(&self, name: &str, px: u32) -> Option<Pixmap> {
        let path = self.find(name, px)?;
        let data = std::fs::read(&path).ok()?;
        if path.extension().map(|e| e == "svg").unwrap_or(false) {
            render_svg(&data, px)
        } else {
            let src = Pixmap::decode_png(&data).ok()?;
            if src.width() == px && src.height() == px {
                return Some(src);
            }
            let mut dst = Pixmap::new(px, px)?;
            let sx = px as f32 / src.width() as f32;
            let sy = px as f32 / src.height() as f32;
            let paint = PixmapPaint { quality: tiny_skia::FilterQuality::Bicubic, ..Default::default() };
            dst.draw_pixmap(0, 0, src.as_ref(), &paint, Transform::from_scale(sx, sy), None);
            Some(dst)
        }
    }
}

impl IconSource for ThemeIcons {
    fn load(&mut self, name: &str, px: u32) -> Option<IconImage> {
        let k = (name.to_string(), px);
        if let Some(i) = self.pinned.get(&k) {
            return Some(i.clone());
        }
        if let Some(slot) = self.warm.get(&k) {
            return slot.clone();
        }
        let img = self.load_pixmap(name, px).map(|pm| IconImage { w: pm.width(), h: pm.height(), rgba: pm.take() });
        let sz = img.as_ref().map(|i| i.rgba.len()).unwrap_or(0);
        // нет файла — запоминаем всегда; растр — пока влезает. Иначе пиксели не кладём.
        if sz == 0 || self.warm_bytes.saturating_add(sz) <= WARM_MAX_BYTES {
            self.warm_bytes += sz;
            self.warm_skip.remove(&k);
            self.warm.insert(k, img.clone());
        }
        img
    }
}

/// SVG в квадрат px x px по центру (как `n9_gfx::icons::render_svg`).
pub fn render_svg(data: &[u8], px: u32) -> Option<Pixmap> {
    let opt = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_data(data, &opt).ok()?;
    let sz = tree.size();
    let mut pm = Pixmap::new(px, px)?;
    let s = (px as f32 / sz.width()).min(px as f32 / sz.height());
    let ox = (px as f32 - sz.width() * s) / 2.0;
    let oy = (px as f32 - sz.height() * s) / 2.0;
    resvg::render(&tree, Transform::from_scale(s, s).post_translate(ox, oy), &mut pm.as_mut());
    Some(pm)
}

#[cfg(test)]
mod tests {
    use super::{IconImage, IconSource, ThemeIcons, PINNED_MAX_BYTES, WARM_MAX_BYTES};

    fn svg_file(dir: &std::path::Path, name: &str) -> String {
        let p = dir.join(name);
        let body = r##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="#00aa00"/></svg>"##;
        std::fs::write(&p, body).unwrap();
        p.to_string_lossy().into_owned()
    }

    fn scratch(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("n9-iconload-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn preload_thousand_warm_and_miss_stay_under_ceiling() {
        let dir = scratch("preload");
        let path = svg_file(&dir, "warm.svg");
        let mut t = ThemeIcons::new();
        t.dirs.clear();
        let names = vec![path.clone()];
        assert_eq!(t.preload_some(&names, 16, 1), 0);
        let bytes = t.warm_bytes;
        let n = t.warm.len();
        assert!(bytes > 0 && bytes <= WARM_MAX_BYTES);
        for _ in 0..1000 {
            assert_eq!(t.preload_some(&names, 16, 8), 0);
            assert_eq!(t.warm_bytes, bytes);
            assert_eq!(t.warm.len(), n);
        }

        let miss = dir.join("absent.svg").to_string_lossy().into_owned();
        let _ = std::fs::remove_file(&miss);
        assert_eq!(t.preload_some(&[miss.clone()], 16, 4), 0);
        let bytes_m = t.warm_bytes;
        let n_m = t.warm.len();
        assert!(t.warm.get(&(miss.clone(), 16)).unwrap().is_none());
        for _ in 0..1000 {
            assert_eq!(t.preload_some(&[miss.clone()], 16, 4), 0);
        }
        assert_eq!(t.warm_bytes, bytes_m);
        assert_eq!(t.warm.len(), n_m);
        assert!(bytes_m <= WARM_MAX_BYTES);

        // впритык к потолку растр не кладём и не декодируем его снова в карту
        let extra = svg_file(&dir, "extra.svg");
        t.warm_bytes = WARM_MAX_BYTES - 10;
        let seeded = t.warm_bytes;
        let len_before = t.warm.len();
        assert_eq!(t.preload_some(&[extra.clone()], 16, 4), 0);
        assert_eq!(t.warm_bytes, seeded);
        assert!(!t.warm.contains_key(&(extra.clone(), 16)));
        std::fs::remove_file(&extra).unwrap();
        for _ in 0..1000 {
            assert_eq!(t.preload_some(&[extra.clone()], 16, 4), 0);
        }
        assert_eq!(t.warm_bytes, seeded);
        assert_eq!(t.warm.len(), len_before);
        assert!(!t.warm.contains_key(&(extra.clone(), 16)), "повтор не копит Pixmap и не пишет ложный промах");
        assert_eq!(t.warm_skip.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn warm_same_key_does_not_double() {
        let dir = scratch("once");
        let path = svg_file(&dir, "once.svg");
        let mut t = ThemeIcons::new();
        t.dirs.clear();
        assert!(t.load(&path, 16).is_some());
        let bytes = t.warm_bytes;
        let n = t.warm.len();
        assert!(t.load(&path, 16).is_some());
        assert_eq!(t.warm.len(), n);
        assert_eq!(t.warm_bytes, bytes);
        assert_eq!(t.preload_some(&[path.clone()], 16, 4), 0);
        assert_eq!(t.warm.len(), n);
        assert_eq!(t.warm_bytes, bytes);
        let sum: usize = t.warm.values().map(|s| s.as_ref().map(|i| i.rgba.len()).unwrap_or(0)).sum();
        assert_eq!(sum, t.warm_bytes);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn insert_pinned_does_not_grow_without_bound() {
        let mut t = ThemeIcons::new();
        let px = 64u32;
        let sz = (px * px * 4) as usize;
        assert!(1000 * sz > PINNED_MAX_BYTES);
        for i in 0..1000 {
            t.insert(&format!("k{i}"), px, IconImage { w: px, h: px, rgba: vec![1; sz] });
            let sum: usize = t.pinned.values().map(|im| im.rgba.len()).sum();
            assert_eq!(sum, t.pinned_bytes);
            assert!(t.pinned_bytes <= PINNED_MAX_BYTES);
            assert!(t.pinned.len() * sz <= PINNED_MAX_BYTES);
        }
        assert!(t.pinned.contains_key(&("k999".into(), px)));
        assert!(!t.pinned.contains_key(&("k0".into(), px)));
        let n = t.pinned.len();
        let b = t.pinned_bytes;
        t.insert("k999", px, IconImage { w: px, h: px, rgba: vec![2; sz] });
        assert_eq!(t.pinned.len(), n, "повтор того же ключа не дублирует");
        assert_eq!(t.pinned_bytes, b);

        t.insert("a", 1, IconImage { w: 1, h: 1, rgba: vec![1; 100] });
        t.insert("a", 1, IconImage { w: 1, h: 1, rgba: vec![1; 50] });
        assert_eq!(t.pinned.get(&("a".into(), 1)).unwrap().rgba.len(), 50);
        assert_eq!(t.pinned.values().map(|im| im.rgba.len()).sum::<usize>(), t.pinned_bytes);

        let huge_sz = PINNED_MAX_BYTES + 1;
        t.insert("giant", 1, IconImage { w: 1, h: 1, rgba: vec![7; huge_sz] });
        assert_eq!(t.pinned.len(), 1, "запись больше потолка вытесняет остальные");
        assert_eq!(t.pinned_bytes, huge_sz, "байты гиганта учитываются");
        assert_eq!(t.pinned.values().map(|im| im.rgba.len()).sum::<usize>(), huge_sz);

        t.insert("tiny", 2, IconImage { w: 1, h: 1, rgba: vec![3, 3, 3, 3] });
        assert_eq!(t.pinned.len(), 1);
        assert_eq!(t.pinned_bytes, 4);
        assert!(t.pinned_bytes <= PINNED_MAX_BYTES);
        assert!(!t.pinned.contains_key(&("giant".into(), 1)));
    }
}
