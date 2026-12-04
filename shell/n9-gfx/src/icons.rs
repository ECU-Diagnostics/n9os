//! Значки: Material Icons Round (по константам имён) и значки приложений из темы (svg/png) с кэшем.

use crate::text::FxBuild;
use std::collections::{HashMap, VecDeque};
use std::sync::OnceLock;
use tiny_skia::{Pixmap, PixmapPaint, Transform};

/// Константы-символы значков Material Icons Round: `icons::names::WIFI` и т.д. (все 2200 из .codepoints).
pub mod names {
    include!("icon_names.rs");
}

const CODEPOINTS: &str = include_str!("../assets/MaterialIconsRound-Regular.codepoints");

/// Индекс имя → символ. Ключи — срезы `CODEPOINTS`, без копий и без повторного разбора.
fn name_index() -> &'static HashMap<&'static str, char> {
    static INDEX: OnceLock<HashMap<&'static str, char>> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut m = HashMap::with_capacity(2200);
        for l in CODEPOINTS.lines() {
            let mut it = l.split_whitespace();
            let (Some(name), Some(hex)) = (it.next(), it.next()) else { continue };
            if let Some(ch) = u32::from_str_radix(hex, 16).ok().and_then(char::from_u32) {
                m.entry(name).or_insert(ch);
            }
        }
        m
    })
}

/// Найти значок по имени из каталога Material ("call_end").
pub fn by_name(name: &str) -> Option<char> {
    name_index().get(name).copied()
}

/// Предел памяти кэша значков приложений (байт).
const ICON_CACHE_MAX_BYTES: usize = 4 << 20;
/// Потолок прогрева: не сбрасывается вместе с `cache` и не растёт дальше.
const WARMUP_MAX_BYTES: usize = 8 << 20;
/// Потолок `pinned` (`insert`): тот же порядок, что прогрев.
const PINNED_MAX_BYTES: usize = WARMUP_MAX_BYTES;

/// Карта (имя, px) → значение с поиском по `&str` без аллокации ключа на каждый `get` (раньше — String на каждый кадр).
pub(crate) struct NameMap<V> {
    m: HashMap<u32, HashMap<String, V, FxBuild>, FxBuild>,
    len: usize,
}

impl<V> Default for NameMap<V> {
    fn default() -> Self {
        NameMap { m: HashMap::default(), len: 0 }
    }
}

impl<V> NameMap<V> {
    pub(crate) fn len(&self) -> usize {
        self.len
    }
    pub(crate) fn get_s(&self, name: &str, px: u32) -> Option<&V> {
        self.m.get(&px)?.get(name)
    }
    pub(crate) fn has(&self, name: &str, px: u32) -> bool {
        self.get_s(name, px).is_some()
    }
    pub(crate) fn contains_key(&self, k: &(String, u32)) -> bool {
        self.has(&k.0, k.1)
    }
    pub(crate) fn get(&self, k: &(String, u32)) -> Option<&V> {
        self.get_s(&k.0, k.1)
    }
    pub(crate) fn insert(&mut self, k: (String, u32), v: V) {
        if self.m.entry(k.1).or_default().insert(k.0, v).is_none() {
            self.len += 1;
        }
    }
    pub(crate) fn remove(&mut self, k: &(String, u32)) -> Option<V> {
        let r = self.m.get_mut(&k.1)?.remove(&k.0);
        if r.is_some() {
            self.len -= 1;
        }
        r
    }
    pub(crate) fn clear(&mut self) {
        self.m.clear();
        self.len = 0;
    }
    pub(crate) fn values(&self) -> impl Iterator<Item = &V> {
        self.m.values().flat_map(|h| h.values())
    }
}

/// Кэш растровых значков приложений: (имя, размер px) → картинка.
#[derive(Default)]
pub struct AppIcons {
    cache: NameMap<Option<Pixmap>>,
    /// Свои растры (`insert`). Выше `PINNED_MAX_BYTES` старые вытесняются. `get` смотрит сюда первым.
    pinned: NameMap<Pixmap>,
    pinned_bytes: usize,
    /// Порядок вставки: с головы вытесняем.
    pinned_order: VecDeque<(String, u32)>,
    /// Прогрев до первого показа: `get` видит, сброс `cache` не трогает. `None` — файла нет.
    warmup: NameMap<Option<Pixmap>>,
    warmup_bytes: usize,
    cache_bytes: usize,
    pub dirs: Vec<String>,
}

impl AppIcons {
    pub fn new() -> Self {
        AppIcons {
            cache: NameMap::default(),
            pinned: NameMap::default(),
            pinned_bytes: 0,
            pinned_order: VecDeque::new(),
            warmup: NameMap::default(),
            warmup_bytes: 0,
            cache_bytes: 0,
            dirs: vec![
                "/usr/share/icons/hicolor".into(),
                "/usr/share/icons/breeze".into(),
                "/usr/share/icons/Papirus".into(),
                "/usr/share/icons/Adwaita".into(),
            ],
        }
    }

    /// Значок темы `name` размером px×px. None — не найден (отрицательный результат тоже кэшируется).
    pub fn get(&mut self, name: &str, px: u32) -> Option<&Pixmap> {
        if self.pinned.has(name, px) {
            return self.pinned.get_s(name, px);
        }
        if self.warmup.has(name, px) {
            return self.warmup.get_s(name, px).and_then(|v| v.as_ref());
        }
        if !self.cache.has(name, px) {
            let v = self.load(name, px);
            let sz = v.as_ref().map(|p| p.data().len()).unwrap_or(0) + 64;
            // лимит памяти: при превышении кэш значков сбрасывается целиком (перезагрузятся по мере показа)
            if self.cache_bytes + sz > ICON_CACHE_MAX_BYTES {
                self.cache.clear();
                self.cache_bytes = 0;
            }
            self.cache_bytes += sz;
            self.cache.insert((name.to_string(), px), v);
        }
        self.cache.get_s(name, px).and_then(|v| v.as_ref())
    }

    /// Положить свой растр (например, из памяти) под имя.
    /// Байты pixmap — до `PINNED_MAX_BYTES`; старые вытесняются, только что положенная остаётся.
    /// Если она одна больше потолка — в `pinned` только она.
    pub fn insert(&mut self, name: &str, px: u32, pm: Pixmap) {
        let sz = pm.data().len();
        let k = (name.to_string(), px);
        if self.pinned.contains_key(&k) {
            self.unpin(&k);
        }
        while self.pinned_bytes.saturating_add(sz) > PINNED_MAX_BYTES {
            let Some(old_k) = self.pinned_order.pop_front() else { break };
            if let Some(old) = self.pinned.remove(&old_k) {
                self.pinned_bytes = self.pinned_bytes.saturating_sub(old.data().len());
            }
        }
        self.pinned_bytes = self.pinned_bytes.saturating_add(sz);
        self.pinned_order.push_back(k.clone());
        self.pinned.insert(k, pm);
    }

    fn unpin(&mut self, k: &(String, u32)) {
        if let Some(old) = self.pinned.remove(k) {
            self.pinned_bytes = self.pinned_bytes.saturating_sub(old.data().len());
        }
        self.pinned_order.retain(|x| x != k);
    }

    fn resident(&self, name: &str, px: u32) -> bool {
        self.pinned.has(name, px) || self.warmup.has(name, px) || self.cache.has(name, px)
    }

    /// Растеризовать до `budget` ещё не закэшированных имён (тот же `load`, что `get`).
    /// Возвращает, сколько имён списка ещё холодные. На потолке ~8 МБ — 0 (дальше не копим).
    pub fn preload_some(&mut self, names: &[String], px: u32, budget: usize) -> usize {
        if self.warmup_bytes >= WARMUP_MAX_BYTES {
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
            let v = self.load(name, px);
            let sz = v.as_ref().map(|p| p.data().len()).unwrap_or(0);
            if sz > 0 && self.warmup_bytes + sz > WARMUP_MAX_BYTES {
                return 0;
            }
            self.warmup_bytes += sz;
            self.warmup.insert((name.clone(), px), v);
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
                // "48x48" или "apps" / "48"
                let size: Option<u32> = d.split('x').next().and_then(|s| s.parse().ok());
                let cands = match size {
                    Some(sz) => vec![(sz, e.path().join("apps"))],
                    None => vec![],
                };
                for (sz, dir) in cands {
                    let p = dir.join(format!("{name}.png"));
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

    fn load(&self, name: &str, px: u32) -> Option<Pixmap> {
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
    use super::*;

    fn svg(dir: &std::path::Path, name: &str) -> String {
        let p = dir.join(name);
        let body = r##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="#00aa00"/></svg>"##;
        std::fs::write(&p, body).unwrap();
        p.to_string_lossy().into_owned()
    }

    fn tmp() -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("n9-appicons-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn preload_some_respects_budget_and_skips_second_load() {
        let dir = tmp();
        let names = vec![svg(&dir, "a.svg"), svg(&dir, "b.svg"), svg(&dir, "c.svg")];
        let mut ic = AppIcons::new();
        assert_eq!(ic.preload_some(&names, 16, 0), 3);
        assert_eq!(ic.preload_some(&names, 16, 1), 2);
        assert_eq!(ic.warmup.len(), 1);
        assert!(ic.get(&names[0], 16).is_some());
        std::fs::remove_file(&names[0]).unwrap();
        assert_eq!(ic.preload_some(&names, 16, 1), 1);
        assert_eq!(ic.warmup.len(), 2);
        // повторно с диска не читаем: файла уже нет, а растр на месте
        assert!(ic.get(&names[0], 16).is_some());
        assert_eq!(ic.preload_some(&names, 16, 8), 0);
        assert_eq!(ic.warmup.len(), 3);
        assert!(ic.get(&names[0], 16).is_some());
    }

    #[test]
    fn unknown_name_is_cached_miss_and_warmup_survives_cache_reset() {
        let dir = tmp();
        let path = svg(&dir, "keep.svg");
        let mut ic = AppIcons::new();
        let miss = dir.join("missing.svg").to_string_lossy().into_owned();
        let _ = std::fs::remove_file(&miss);
        assert_eq!(ic.preload_some(&[miss.clone()], 32, 4), 0);
        assert!(ic.get(&miss, 32).is_none());
        std::fs::write(&miss, b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>").unwrap();
        assert!(ic.get(&miss, 32).is_none(), "отрицательный результат не ищем снова");
        let _ = std::fs::remove_file(&miss);

        assert_eq!(ic.preload_some(&[path.clone()], 24, 2), 0);
        assert!(ic.get(&path, 24).is_some());
        let pm = Pixmap::new(4, 4).unwrap();
        ic.insert("pinned-x", 4, pm);
        ic.cache_bytes = ICON_CACHE_MAX_BYTES;
        let _ = ic.get("/tmp/n9-other-to-reset.svg", 8);
        assert!(ic.cache_bytes < ICON_CACHE_MAX_BYTES || ic.cache.len() <= 1);
        assert!(ic.warmup.contains_key(&(path.clone(), 24)));
        assert!(ic.get(&path, 24).is_some());
        assert!(ic.get("pinned-x", 4).is_some());
    }

    #[test]
    fn preload_stops_at_byte_ceiling() {
        let dir = tmp();
        let names = vec![svg(&dir, "L1.svg"), svg(&dir, "L2.svg"), svg(&dir, "L3.svg")];
        let mut ic = AppIcons::new();
        // 1024²×4 = 4 МиБ; два влезают в 8 МиБ, третий — нет, остаток по байтам 0
        assert_eq!(ic.preload_some(&names, 1024, 10), 0);
        assert!(ic.warmup.len() < names.len());
        assert!(ic.warmup_bytes <= WARMUP_MAX_BYTES);
        assert_eq!(ic.preload_some(&names, 1024, 10), 0);
        assert!(ic.warmup_bytes <= WARMUP_MAX_BYTES);
    }

    #[test]
    fn by_name_index_once_matches_catalog() {
        let mut n = 0usize;
        for l in CODEPOINTS.lines() {
            let mut it = l.split_whitespace();
            let name = it.next().unwrap();
            let ch = char::from_u32(u32::from_str_radix(it.next().unwrap(), 16).unwrap()).unwrap();
            assert_eq!(by_name(name), Some(ch));
            n += 1;
        }
        assert_eq!(n, 2200);
        assert_eq!(name_index().len(), 2200);
        assert_eq!(by_name("10k"), Some(names::N10K));
        assert_eq!(by_name("call_end"), Some(names::CALL_END));
        assert_eq!(by_name("zoom_out_map"), Some(names::ZOOM_OUT_MAP));
        assert_eq!(by_name("no_such_icon_zz"), None);
        let idx = name_index();
        for _ in 0..1000 {
            assert_eq!(by_name("wifi"), Some(names::WIFI));
            assert!(std::ptr::eq(name_index(), idx));
        }
    }

    #[test]
    fn namemap_len_and_lookup_by_str() {
        let mut m: NameMap<u8> = NameMap::default();
        m.insert(("a".into(), 8), 1);
        m.insert(("a".into(), 16), 2);
        m.insert(("a".into(), 8), 3);
        assert_eq!(m.len(), 2);
        assert_eq!(m.get_s("a", 8), Some(&3));
        assert_eq!(m.get_s("b", 8), None);
        assert_eq!(m.remove(&("a".into(), 8)), Some(3));
        assert_eq!(m.len(), 1);
        assert_eq!(m.values().count(), 1);
        m.clear();
        assert_eq!(m.len(), 0);
    }

    #[test]
    fn many_inserts_stay_under_pinned_ceiling() {
        let mut ic = AppIcons::new();
        for _ in 0..1000 {
            ic.insert("same", 8, Pixmap::new(8, 8).unwrap());
        }
        assert_eq!(ic.pinned.len(), 1);
        assert_eq!(ic.pinned_bytes, 8 * 8 * 4);

        const N: usize = 2000;
        for i in 0..N {
            ic.insert(&format!("ico{i}"), 64, Pixmap::new(64, 64).unwrap());
        }
        let sum: usize = ic.pinned.values().map(|p| p.data().len()).sum();
        assert_eq!(ic.pinned_bytes, sum);
        assert!(sum <= PINNED_MAX_BYTES);
        assert!(ic.pinned.len() < N, "pinned не копится тысячами");
        assert!(ic.pinned.len() as u64 * (64 * 64 * 4) <= PINNED_MAX_BYTES as u64);
        assert!(ic.get(&format!("ico{}", N - 1), 64).is_some());
        assert!(!ic.pinned.contains_key(&("ico0".into(), 64)));

        // одна больше потолка — остаётся только она
        let huge = Pixmap::new(1449, 1449).unwrap();
        let huge_sz = huge.data().len();
        assert!(huge_sz > PINNED_MAX_BYTES);
        ic.insert("huge", 1449, huge);
        assert_eq!(ic.pinned.len(), 1);
        assert_eq!(ic.pinned_bytes, huge_sz);
        assert!(ic.get("huge", 1449).is_some());
    }

    #[test]
    fn preload_some_thousand_calls_stay_under_warmup_ceiling() {
        let dir = tmp();
        let names: Vec<String> = (0..16).map(|i| svg(&dir, &format!("t{i}.svg"))).collect();
        let mut ic = AppIcons::new();
        for _ in 0..1000 {
            let _ = ic.preload_some(&names, 1024, 16);
            assert!(ic.warmup_bytes <= WARMUP_MAX_BYTES);
        }
        assert!(ic.warmup_bytes <= WARMUP_MAX_BYTES);
        assert!(ic.warmup.len() <= 2);
    }
}
