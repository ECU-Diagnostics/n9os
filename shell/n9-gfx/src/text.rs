//! Шрифты: fontdue + кэш глифов. Размеры здесь — физические пиксели; в dp считает Canvas.

use fontdue::Metrics;
use std::sync::{Arc, OnceLock};
use ttf_parser::Face;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Weight {
    Regular,
    Medium,
    /// Тонкий (Noto Sans Light): только если Gfx создан через `Gfx::new_light`, иначе рисуется Regular.
    Light,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// Быстрый хэш для ключей кэша глифов.
#[derive(Default)]
pub struct Fx(u64);
impl Hasher for Fx {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, b: &[u8]) {
        for &x in b {
            self.0 = (self.0.rotate_left(5) ^ x as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }
    fn write_u32(&mut self, i: u32) {
        self.0 = (self.0.rotate_left(5) ^ i as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}
pub type FxBuild = BuildHasherDefault<Fx>;

pub struct Glyph {
    pub m: Metrics,
    pub bmp: Vec<u8>,
}

/// Индекс шрифта: 0 Regular, 1 Medium, 2 значки.
pub(crate) const F_ICON: u8 = 2;

/// Шрифты процесса: один раз на процесс, общий Arc (байты шрифтов не копируются на каждый Gfx/Fonts).
/// Контуры берутся из таблиц на лету (ttf-parser), разворачивания всех глифов в памяти нет.
struct FontSet {
    faces: [Face<'static>; 4],
    bytes: [&'static [u8]; 4],
}

/// Лимит байт растров глифов в кэше; при превышении кэш сбрасывается целиком (дешёвая замена LRU).
const GLYPH_CACHE_MAX_BYTES: usize = 2 << 20;
/// Прогрев UI не сбрасывается вместе с кэшем и не растёт без предела.
const PINNED_GLYPH_MAX_BYTES: usize = 8 << 20;

pub struct Fonts {
    set: Arc<FontSet>,
    cache: HashMap<u64, Glyph, FxBuild>,
    cache_bytes: usize,
    /// Глифы `preload`: `glyph` отдаёт их и сброс `cache` не удаляет.
    pinned: HashMap<u64, Glyph, FxBuild>,
    pinned_bytes: usize,
}

const ICON_FONT: &[u8] = include_bytes!("../assets/MaterialIconsRound-Regular.otf");

fn find_font(names: &[&str], fc_query: &str) -> Option<Vec<u8>> {
    for n in names {
        for dir in ["/usr/share/fonts/noto", "/usr/share/fonts/TTF", "/usr/share/fonts/noto-sans", "/usr/share/fonts/truetype/noto"] {
            if let Ok(b) = std::fs::read(format!("{dir}/{n}")) {
                return Some(b);
            }
        }
    }
    let o = std::process::Command::new("fc-match").args(["-f", "%{file}", fc_query]).output().ok()?;
    std::fs::read(String::from_utf8_lossy(&o.stdout).as_ref()).ok()
}

fn key(font: u8, c: char, px: u32) -> u64 {
    ((font as u64) << 56) | ((px as u64 & 0xffff) << 32) | c as u64
}

static FONT_SET: OnceLock<Result<Arc<FontSet>, String>> = OnceLock::new();

fn leak(b: Vec<u8>) -> &'static [u8] {
    Box::leak(b.into_boxed_slice())
}

fn load_set(light: bool) -> Result<Arc<FontSet>, String> {
    let reg = find_font(&["NotoSans-Regular.ttf"], "Noto Sans:lang=ru").ok_or("нет шрифта NotoSans Regular")?;
    let med = find_font(&["NotoSans-Medium.ttf"], "Noto Sans:medium:lang=ru");
    let light_b = if light { find_font(&["NotoSans-Light.ttf"], "Noto Sans:light:lang=ru") } else { None };
    let reg: &'static [u8] = leak(reg);
    let lt: &'static [u8] = light_b.map(leak).unwrap_or(reg); // без Light -- Regular (без копии)
    let med: &'static [u8] = med.map(leak).unwrap_or(reg); // нет Medium -- общие байты Regular, без копии
    let mk = |b: &'static [u8]| Face::parse(b, 0).map_err(|e| e.to_string());
    Ok(Arc::new(FontSet { faces: [mk(reg)?, mk(med)?, mk(ICON_FONT)?, mk(lt)?], bytes: [reg, med, ICON_FONT, lt] }))
}

impl Fonts {
    pub fn load() -> Result<Fonts, String> {
        Self::load_opts(false)
    }

    /// `light` -- дополнительно загрузить Noto Sans Light (учитывается при первой загрузке в процессе).
    pub fn load_opts(light: bool) -> Result<Fonts, String> {
        let set = FONT_SET.get_or_init(|| load_set(light)).clone()?;
        Ok(Fonts { set, cache: HashMap::default(), cache_bytes: 0, pinned: HashMap::default(), pinned_bytes: 0 })
    }

    /// Байты шрифтов (Regular, Medium, значки) -- для растеризатора атласа GPU, чтобы глифы совпадали с CPU.
    pub(crate) fn bytes(&self) -> [&'static [u8]; 4] {
        self.set.bytes
    }

    pub fn idx(w: Weight) -> u8 {
        match w {
            Weight::Regular => 0,
            Weight::Medium => 1,
            Weight::Light => 3,
        }
    }

    pub fn glyph(&mut self, font: u8, c: char, px: u32) -> &Glyph {
        let k = key(font, c, px);
        if self.pinned.contains_key(&k) {
            return &self.pinned[&k];
        }
        if !self.cache.contains_key(&k) {
            let (m, bmp) = crate::raster::rasterize(&self.set.faces[font as usize], c, px as f32);
            self.store_cache(k, Glyph { m, bmp });
        }
        &self.cache[&k]
    }

    fn store_cache(&mut self, k: u64, g: Glyph) {
        let sz = g.bmp.len() + std::mem::size_of::<Glyph>() + 16;
        if self.cache_bytes + sz > GLYPH_CACHE_MAX_BYTES {
            self.cache.clear();
            self.cache_bytes = 0;
        }
        self.cache_bytes += sz;
        self.cache.insert(k, g);
    }

    /// Пройти символы и прогреть растр (тот же путь, что `glyph`). Нет такого шрифта — ошибка, без ожидания.
    pub fn preload(&mut self, font_idx: u8, px: u32, text: &str) -> Result<(), String> {
        if font_idx as usize >= self.set.faces.len() {
            return Err("шрифт не загружен".into());
        }
        for c in text.chars() {
            self.preload_one(font_idx, c, px);
        }
        Ok(())
    }

    /// Латиница, кириллица (А–я, Ёё), цифры и частая пунктуация на кеглях оболочки.
    /// dp: 12, 13, 14, 15, 16, 26, 28, умноженные на `scale` и округлённые до px. Regular и Medium.
    pub fn preload_ui(&mut self, scale: f32) -> Result<(), String> {
        let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        let text = n9_gpu::atlas::ui_charset();
        for dp in n9_gpu::atlas::UI_DP {
            let px = n9_gpu::atlas::ui_px(dp, scale);
            self.preload(0, px, &text)?;
            self.preload(1, px, &text)?;
        }
        Ok(())
    }

    fn preload_one(&mut self, font: u8, c: char, px: u32) {
        let k = key(font, c, px);
        if self.pinned.contains_key(&k) {
            return;
        }
        if self.cache.contains_key(&k) {
            let g = self.cache.remove(&k).unwrap();
            let sz = g.bmp.len() + std::mem::size_of::<Glyph>() + 16;
            self.cache_bytes = self.cache_bytes.saturating_sub(sz);
            if self.pinned_bytes + sz <= PINNED_GLYPH_MAX_BYTES {
                self.pinned_bytes += sz;
                self.pinned.insert(k, g);
            } else {
                self.cache_bytes += sz;
                self.cache.insert(k, g);
            }
            return;
        }
        let (m, bmp) = crate::raster::rasterize(&self.set.faces[font as usize], c, px as f32);
        let sz = bmp.len() + std::mem::size_of::<Glyph>() + 16;
        let g = Glyph { m, bmp };
        if self.pinned_bytes + sz <= PINNED_GLYPH_MAX_BYTES {
            self.pinned_bytes += sz;
            self.pinned.insert(k, g);
        } else {
            self.store_cache(k, g);
        }
    }

    /// Ширина строки в физических пикселях.
    pub fn width(&mut self, font: u8, s: &str, px: u32) -> f32 {
        s.chars().map(|c| self.glyph(font, c, px).m.advance_width).sum()
    }

    pub fn ascent(&self, font: u8, px: u32) -> f32 {
        let f = &self.set.faces[font as usize];
        f.ascender() as f32 * px as f32 / f.units_per_em() as f32
    }

    pub fn descent(&self, font: u8, px: u32) -> f32 {
        let f = &self.set.faces[font as usize];
        f.descender() as f32 * px as f32 / f.units_per_em() as f32
    }

    /// Сбросить непрогретые глифы вместе с ёмкостью таблицы (клиент ушёл в покой). `pinned` остаётся.
    pub fn trim_cache(&mut self) {
        self.cache = HashMap::default();
        self.cache_bytes = 0;
    }

    pub fn cache_len(&self) -> usize {
        self.cache.len()
    }
}

/// Перенос по словам: возвращает строки, каждая не шире max_w (физ. пикселей); слишком длинное слово рвётся по символам.
/// Если max_lines > 0 и текст не влез, последняя строка заканчивается многоточием.
pub fn wrap(f: &mut Fonts, font: u8, s: &str, px: u32, max_w: f32, max_lines: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let space = f.width(font, " ", px);
    for para in s.split('\n') {
        let mut cur = String::new();
        let mut cur_w = 0.0f32;
        for word in para.split(' ') {
            if word.is_empty() && cur.is_empty() {
                continue;
            }
            let ww = f.width(font, word, px);
            if !cur.is_empty() && cur_w + space + ww <= max_w {
                cur.push(' ');
                cur.push_str(word);
                cur_w += space + ww;
                continue;
            }
            if !cur.is_empty() {
                lines.push(std::mem::take(&mut cur));
            }
            if ww <= max_w {
                cur = word.to_string();
                cur_w = ww;
            } else {
                // рвём длинное слово
                let mut piece = String::new();
                let mut pw = 0.0;
                for ch in word.chars() {
                    let cw = f.glyph(font, ch, px).m.advance_width;
                    if pw + cw > max_w && !piece.is_empty() {
                        lines.push(std::mem::take(&mut piece));
                        pw = 0.0;
                    }
                    piece.push(ch);
                    pw += cw;
                }
                cur = piece;
                cur_w = pw;
            }
        }
        lines.push(cur);
    }
    if max_lines > 0 && lines.len() > max_lines {
        lines.truncate(max_lines);
        let last = lines.pop().unwrap();
        // последнюю строку добиваем «…», даже если она сама влезает
        lines.push(ellipsize(f, font, &last, px, max_w, true));
    }
    lines
}

/// Результат `fit_box`: выбранный кегль (px) и строки (каждая не шире max_w).
#[derive(Clone, Debug, PartialEq)]
pub struct Fit {
    pub px: u32,
    pub lines: Vec<String>,
    /// Текст обрезан многоточием.
    pub clipped: bool,
}

/// Элементы раскладки: слово или часть слова после дефиса; `sp` — перед элементом нужен пробел при склейке.
fn items(f: &mut Fonts, font: u8, s: &str, px: u32, max_w: f32) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    for word in s.split_whitespace() {
        if f.width(font, word, px) <= max_w || !word.contains('-') {
            out.push((word.to_string(), true));
            continue;
        }
        // слишком длинное слово с дефисами: переносы только после дефиса
        let mut cur = String::new();
        let mut first = true;
        for ch in word.chars() {
            cur.push(ch);
            if ch == '-' && cur.chars().count() > 1 {
                out.push((std::mem::take(&mut cur), first));
                first = false;
            }
        }
        if !cur.is_empty() {
            out.push((cur, first));
        }
    }
    out
}

fn join_line(its: &[(String, bool)]) -> String {
    let mut o = String::new();
    for (i, (t, sp)) in its.iter().enumerate() {
        if i > 0 && *sp {
            o.push(' ');
        }
        o.push_str(t);
    }
    o
}

/// Жадный перенос по границам элементов. None, если какой-то элемент шире max_w.
fn greedy(f: &mut Fonts, font: u8, its: &[(String, bool)], px: u32, max_w: f32) -> Option<Vec<Vec<(String, bool)>>> {
    let mut lines: Vec<Vec<(String, bool)>> = vec![];
    let mut cur: Vec<(String, bool)> = vec![];
    for it in its {
        if f.width(font, &it.0, px) > max_w {
            return None;
        }
        let mut t = cur.clone();
        t.push(it.clone());
        if !cur.is_empty() && f.width(font, &join_line(&t), px) > max_w {
            lines.push(std::mem::take(&mut cur));
            cur.push((it.0.clone(), true));
        } else {
            cur.push(it.clone());
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    Some(lines)
}

/// Уместить текст в прямоугольник max_w (физ. px) на max_lines строк (>=1).
/// `sizes` — кегли по убыванию (px). Переносы только по пробелам (и после дефиса, если слово иначе не влезает);
/// слово не рвётся посреди. Берётся первый кегль, при котором текст укладывается; иначе на наименьшем
/// кегле строки обрезаются, последняя с «…» (слово шире строки обрезается с «…»).
/// Две строки выравниваются: выбирается разрыв с наименьшей максимальной шириной.
pub fn fit_box(f: &mut Fonts, font: u8, s: &str, sizes: &[u32], max_w: f32, max_lines: usize) -> Fit {
    let max_lines = max_lines.max(1);
    let Some(&smallest) = sizes.last() else {
        return Fit { px: 0, lines: vec![], clipped: false };
    };
    if s.trim().is_empty() {
        return Fit { px: sizes[0], lines: vec![], clipped: false };
    }
    for &px in sizes {
        let its = items(f, font, s, px, max_w);
        if let Some(mut lines) = greedy(f, font, &its, px, max_w) {
            if lines.len() <= max_lines {
                if lines.len() == 2 {
                    lines = balance2(f, font, &its, px, max_w).unwrap_or(lines);
                }
                return Fit { px, lines: lines.iter().map(|l| join_line(l)).collect(), clipped: false };
            }
        }
    }
    // не влезло и на наименьшем: обрезаем
    let px = smallest;
    let its = items(f, font, s, px, max_w);
    let mut lines: Vec<String> = Vec::new();
    let mut i = 0;
    while i < its.len() && lines.len() < max_lines {
        let mut cur: Vec<(String, bool)> = vec![];
        while i < its.len() {
            let mut t = cur.clone();
            t.push(its[i].clone());
            if cur.is_empty() || f.width(font, &join_line(&t), px) <= max_w {
                cur.push(its[i].clone());
                i += 1;
            } else {
                break;
            }
        }
        lines.push(join_line(&cur));
    }
    if i < its.len() {
        // остаток уходит в последнюю строку под «…»
        let rest = join_line(&its[i..]);
        let last = lines.pop().unwrap_or_default();
        let merged = if last.is_empty() { rest } else { format!("{last} {rest}") };
        lines.push(ellipsize(f, font, &merged, px, max_w, true));
        return Fit { px, lines, clipped: true };
    }
    let mut clipped = false;
    for l in lines.iter_mut() {
        if f.width(font, l, px) > max_w {
            *l = ellipsize(f, font, l, px, max_w, false);
            clipped = true;
        }
    }
    Fit { px, lines, clipped }
}

fn balance2(f: &mut Fonts, font: u8, its: &[(String, bool)], px: u32, max_w: f32) -> Option<Vec<Vec<(String, bool)>>> {
    let mut best: Option<(f32, usize)> = None;
    for k in 1..its.len() {
        let (a, mut b) = (its[..k].to_vec(), its[k..].to_vec());
        b[0].1 = true;
        let (wa, wb) = (f.width(font, &join_line(&a), px), f.width(font, &join_line(&b), px));
        if wa <= max_w && wb <= max_w {
            let m = wa.max(wb);
            if best.map_or(true, |(bm, _)| m < bm - 0.01) {
                best = Some((m, k));
            }
        }
    }
    best.map(|(_, k)| {
        let mut b = its[k..].to_vec();
        b[0].1 = true;
        vec![its[..k].to_vec(), b]
    })
}

/// Обрезать строку до ширины max_w с многоточием. force — добавить «…» даже если влезает.
pub fn ellipsize(f: &mut Fonts, font: u8, s: &str, px: u32, max_w: f32, force: bool) -> String {
    if !force && f.width(font, s, px) <= max_w {
        return s.to_string();
    }
    let dots = f.width(font, "\u{2026}", px);
    let mut out = String::new();
    let mut w = 0.0;
    for c in s.chars() {
        let cw = f.glyph(font, c, px).m.advance_width;
        if w + cw + dots > max_w {
            break;
        }
        out.push(c);
        w += cw;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('\u{2026}');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyphs_rasterize_and_cache_is_bounded() {
        let mut f = Fonts::load().unwrap();
        let g = f.glyph(0, 'Ж', 32);
        assert!(g.m.width > 10 && g.m.height > 10 && g.m.advance_width > 10.0);
        assert!(g.bmp.iter().any(|&b| b == 255) && g.bmp.len() == g.m.width * g.m.height);
        let sp = f.glyph(0, ' ', 32);
        assert!(sp.bmp.is_empty() && sp.m.advance_width > 0.0);
        let ic = f.glyph(F_ICON, crate::icons::names::NETWORK_WIFI, 48);
        assert!(ic.m.width > 20);
        for px in 20..200 {
            for c in "АБВГДЕЖЗabcdefg".chars() {
                f.glyph(1, c, px);
            }
        }
        assert!(f.cache_bytes <= GLYPH_CACHE_MAX_BYTES);
    }

    #[test]
    fn trim_cache_drops_cache_but_keeps_pinned() {
        let mut f = Fonts::load().unwrap();
        f.preload(0, 24, "аб").unwrap();
        let _ = f.glyph(0, 'ж', 31).m.advance_width;
        assert!(f.cache_len() > 0 || f.pinned.len() > 0);
        f.trim_cache();
        assert_eq!(f.cache_len(), 0);
        assert_eq!(f.cache_bytes, 0);
        assert!(f.pinned.contains_key(&key(0, 'а', 24)), "прогретые глифы живут");
        // глиф после сброса снова рисуется
        assert!(f.glyph(0, 'ж', 31).m.advance_width > 0.0);
    }

    #[test]
    fn fonts_are_shared_between_instances() {
        let a = Fonts::load().unwrap();
        let b = Fonts::load().unwrap();
        assert!(Arc::ptr_eq(&a.set, &b.set));
    }

    #[test]
    fn preload_pins_glyphs_and_missing_font_errors() {
        let mut f = Fonts::load().unwrap();
        assert!(f.preload(9, 16, "A").is_err());
        assert!(f.pinned.is_empty());
        f.preload(0, 16, "ЖA7").unwrap();
        assert!(f.pinned.contains_key(&key(0, 'Ж', 16)));
        let n = f.pinned.len();
        f.preload(0, 16, "ЖA7").unwrap();
        assert_eq!(f.pinned.len(), n);
        f.cache.clear();
        f.cache_bytes = 0;
        assert!(f.glyph(0, 'Ж', 16).m.width > 0);
        assert!(f.cache.is_empty(), "глиф остался в pinned, кэш не заполнялся");
        f.preload_ui(1.0).unwrap();
        for dp in [12u32, 13, 14, 15, 16, 26, 28] {
            for c in ['A', 'я', 'Ё', 'ё', '5'] {
                assert!(f.pinned.contains_key(&key(0, c, dp)), "{c} {dp}");
                assert!(f.pinned.contains_key(&key(1, c, dp)), "med {c} {dp}");
            }
        }
        f.preload_ui(2.75).unwrap();
        let px = (14.0f32 * 2.75).round() as u32;
        assert_eq!(px, 39);
        assert!(f.pinned.contains_key(&key(0, 'Ж', px)));
        assert!(f.pinned_bytes <= PINNED_GLYPH_MAX_BYTES);
    }

    #[test]
    fn fit_box_never_splits_words() {
        let mut f = Fonts::load().unwrap();
        let w = 190.0; // ~ 69 dp при масштабе 2.75
        let r = fit_box(&mut f, 0, "Видеопроигрыватель", &[33, 30, 27], w, 2);
        for l in &r.lines {
            assert!(f.width(0, l, r.px) <= w + 0.01, "{l}");
        }
        assert!(r.lines.len() == 1 || r.clipped, "{r:?}");
        if r.lines.len() == 1 && !r.clipped {
            assert_eq!(r.lines[0], "Видеопроигрыватель");
        }
        assert!(!r.lines.iter().any(|l| l == "Видеопрои" || l == "грыватель"));
    }

    #[test]
    fn fit_box_wraps_at_spaces_and_balances() {
        let mut f = Fonts::load().unwrap();
        let r = fit_box(&mut f, 0, "Настройки системы звук", &[33], 320.0, 2);
        assert_eq!(r.lines.len(), 2, "{r:?}");
        assert!(!r.clipped);
        assert_eq!(r.lines.join(" "), "Настройки системы звук");
        let r = fit_box(&mut f, 0, "Тихий час", &[33], 1000.0, 2);
        assert_eq!(r.lines, vec!["Тихий час".to_string()]);
    }

    #[test]
    fn fit_box_shrinks_before_clipping() {
        let mut f = Fonts::load().unwrap();
        let word = "Видеопроигрыватель";
        let w = f.width(0, word, 28) + 1.0;
        let r = fit_box(&mut f, 0, word, &[34, 31, 28, 25], w, 2);
        assert_eq!(r.px, 28, "{r:?}");
        assert_eq!(r.lines, vec![word.to_string()]);
    }

    #[test]
    fn fit_box_ellipsis_when_too_long() {
        let mut f = Fonts::load().unwrap();
        let r = fit_box(&mut f, 0, "Видеопроигрыватель", &[30, 27], 120.0, 2);
        assert!(r.clipped && r.lines.len() <= 2);
        assert!(r.lines.last().unwrap().ends_with('\u{2026}'), "{r:?}");
        for l in &r.lines {
            assert!(f.width(0, l, r.px) <= 120.01);
        }
        let r = fit_box(&mut f, 0, "один два три четыре пять шесть семь восемь девять десять", &[27], 190.0, 2);
        assert_eq!(r.lines.len(), 2);
        assert!(r.clipped && r.lines[1].ends_with('\u{2026}'));
    }

    #[test]
    fn fit_box_hyphen_and_empty() {
        let mut f = Fonts::load().unwrap();
        let r = fit_box(&mut f, 0, "", &[30], 100.0, 2);
        assert!(r.lines.is_empty() && !r.clipped);
        let r = fit_box(&mut f, 0, "   ", &[30], 100.0, 2);
        assert!(r.lines.is_empty());
        let r = fit_box(&mut f, 0, "Wi-Fi", &[30], 400.0, 2);
        assert_eq!(r.lines, vec!["Wi-Fi".to_string()]);
        let w = f.width(0, "Кросс-платформенный", 30) * 0.7;
        let r = fit_box(&mut f, 0, "Кросс-платформенный", &[30], w, 2);
        assert_eq!(r.lines.len(), 2, "{r:?}");
        assert_eq!(r.lines[0], "Кросс-");
        let r = fit_box(&mut f, 0, "x", &[30], 1.0, 0);
        assert_eq!(r.lines.len(), 1);
    }

    #[test]
    fn thousand_glyph_warmups_stay_within_pinned_ceiling() {
        let mut f = Fonts::load().unwrap();
        let mut buf = [0u8; 4];
        for i in 0..1000u32 {
            let font = (i % 2) as u8;
            let px = 96 + (i % 160);
            let c = char::from_u32('А' as u32 + (i % 33)).unwrap();
            f.preload(font, px, c.encode_utf8(&mut buf)).unwrap();
        }
        assert!(!f.pinned.is_empty());
        assert!(f.pinned_bytes <= PINNED_GLYPH_MAX_BYTES);
    }
}
