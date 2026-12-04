//! Атласы текстур (агент T): глифы R8 2048x2048 и иконки RGBA, упаковка полками, LRU-вытеснение страницами,
//! бюджет ~16 МБ GPU-памяти. Вся логика (упаковка, ключи, вытеснение, очередь загрузок) НЕ зависит от GL:
//! GL-вызовы идут только через трейт [`TexBackend`]; реализация на glow -- [`GlBackend`] внизу файла;
//! `impl TextureSource for Atlases` отдаёт текстуры `Gpu::render` (агент R) по `TexKey`.
//!
//! Жизненный цикл кадра: приложение раскладывает текст (`Atlases::layout_*` из text_layout.rs -- там растеризуется
//! и ставится в очередь загрузка), собирает `Cmd::Glyphs/Image`, зовёт `Gpu::render`; `TextureSource::begin_frame`
//! выполняет накопленные загрузки (glTexSubImage2D) и увеличивает счётчик кадров. Страницы, использованные в
//! текущем кадре, не вытесняются; если вытеснять нечего -- `None` (глиф пропускается, в следующем кадре место будет).

use crate::api::{TexBinding, TexFormat, TexKey, TextureSource};
use crate::glyph_raster::GlyphRasterizer;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub const GLYPH_PAGE: u32 = 2048;
pub const ICON_PAGE: u32 = 1024;
/// Иконки больше этого размера (по любой стороне) получают собственную текстуру, а не место на странице.
pub const ICON_DEDICATED_MIN: u32 = 256;

/// Номер текстуры внутри атласов (= `TexKey.0`). 0 не используется.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TexId(pub u32);
impl TexId {
    pub fn key(self) -> TexKey {
        TexKey(self.0 as u64)
    }
}

// ---------------------------------------------------------------- очередь операций над текстурами

#[derive(Debug)]
pub enum Op {
    Create { id: TexId, w: u32, h: u32, fmt: TexFormat },
    /// data -- плотные строки, bpp = 1 (R8) или 4 (RGBA).
    Upload { id: TexId, x: u32, y: u32, w: u32, h: u32, data: Vec<u8> },
    Delete { id: TexId },
}

/// Куда выполняются операции: GL (`GlBackend`) или заглушка в тестах.
pub trait TexBackend {
    fn create(&mut self, id: TexId, w: u32, h: u32, fmt: TexFormat);
    fn upload(&mut self, id: TexId, x: u32, y: u32, w: u32, h: u32, data: &[u8]);
    fn delete(&mut self, id: TexId);
}

#[derive(Default)]
pub struct TexQueue {
    next_id: u32,
    ops: Vec<Op>,
}

impl TexQueue {
    pub fn new_id(&mut self) -> TexId {
        self.next_id += 1;
        TexId(self.next_id)
    }
    pub fn push(&mut self, op: Op) {
        self.ops.push(op);
    }
    pub fn pending(&self) -> usize {
        self.ops.len()
    }
    /// Выполнить накопленное в порядке постановки.
    pub fn flush(&mut self, b: &mut dyn TexBackend) {
        for op in self.ops.drain(..) {
            match op {
                Op::Create { id, w, h, fmt } => b.create(id, w, h, fmt),
                Op::Upload { id, x, y, w, h, data } => b.upload(id, x, y, w, h, &data),
                Op::Delete { id } => b.delete(id),
            }
        }
    }
    /// Выбросить ещё не выполненные загрузки в текстуру (она сброшена/удалена).
    fn drop_uploads(&mut self, id: TexId) {
        self.ops.retain(|o| !matches!(o, Op::Upload { id: i, .. } if *i == id));
    }
}

// ---------------------------------------------------------------- упаковка полками

struct Shelf {
    y: u32,
    h: u32,
    x: u32,
}

/// Упаковщик «полками»: ряды фиксированной высоты (чётной), каждый новый прямоугольник идёт на самую
/// подходящую по высоте полку, иначе открывается новая. Освобождение только целой страницей (`reset`).
pub struct ShelfPacker {
    w: u32,
    h: u32,
    shelves: Vec<Shelf>,
    next_y: u32,
    used: u64,
}

impl ShelfPacker {
    pub fn new(w: u32, h: u32) -> Self {
        ShelfPacker { w, h, shelves: Vec::new(), next_y: 0, used: 0 }
    }
    pub fn reset(&mut self) {
        self.shelves.clear();
        self.next_y = 0;
        self.used = 0;
    }
    /// Занятая под прямоугольники площадь, px.
    pub fn used_area(&self) -> u64 {
        self.used
    }
    pub fn alloc(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        if w == 0 || h == 0 || w > self.w || h > self.h {
            return None;
        }
        // лучшая полка: хватает высоты и ширины, минимум потерь по высоте
        let mut best: Option<usize> = None;
        for (i, s) in self.shelves.iter().enumerate() {
            if s.h >= h && s.x + w <= self.w && s.h <= h * 2 {
                if best.map_or(true, |b| s.h < self.shelves[b].h) {
                    best = Some(i);
                }
            }
        }
        if let Some(i) = best {
            let s = &mut self.shelves[i];
            let r = (s.x, s.y);
            s.x += w;
            self.used += w as u64 * h as u64;
            return Some(r);
        }
        let sh = ((h + 1) & !1).min(self.h - self.next_y.min(self.h));
        if sh < h || self.next_y + h > self.h {
            return None;
        }
        let y = self.next_y;
        self.shelves.push(Shelf { y, h: sh, x: w });
        self.next_y += sh;
        self.used += w as u64 * h as u64;
        Some((0, y))
    }
}

// ---------------------------------------------------------------- атлас глифов

/// Ключ глифа: шрифт (0 Regular, 1 Medium, 2 значки), символ, кегль в физ. px, субпиксельный сдвиг по x в четвертях.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GlyphKey {
    pub font: u8,
    pub ch: char,
    pub px: u16,
    pub sub: u8,
}

/// Готовый к рисованию глиф. Для пустых глифов (пробел) `w == 0`, рисовать нечего.
#[derive(Clone, Copy, Debug)]
pub struct GlyphInfo {
    pub tex: TexId,
    /// u0, v0, u1, v1
    pub uv: [f32; 4],
    pub w: u32,
    pub h: u32,
    pub xmin: i32,
    pub ymin: i32,
    pub advance: f32,
}

#[derive(Clone, Copy)]
struct GEntry {
    page: u16,
    x: u16,
    y: u16,
    w: u16,
    h: u16,
    xmin: i32,
    ymin: i32,
    advance: f32,
}

struct GPage {
    tex: TexId,
    packer: ShelfPacker,
    last_used: u64,
    /// Прогрев в этом покое: пережить ближайший `begin_frame`, не вытесняясь в том же кадре.
    warm: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub hits: u64,
    pub misses: u64,
    pub page_evictions: u64,
    pub entry_evictions: u64,
    pub failures: u64,
}

pub struct GlyphAtlas {
    entries: HashMap<GlyphKey, GEntry>,
    pages: Vec<GPage>,
    max_pages: usize,
    frame: u64,
    raster: Box<dyn GlyphRasterizer>,
    /// Глиф просили, но в этом кадре места нет — квад был бы дыркой.
    holes: HashSet<GlyphKey>,
    pub stats: Stats,
}

impl GlyphAtlas {
    pub fn new(raster: Box<dyn GlyphRasterizer>, max_pages: usize) -> Self {
        GlyphAtlas {
            entries: HashMap::new(),
            pages: Vec::new(),
            max_pages: max_pages.max(1),
            frame: 1,
            raster,
            holes: HashSet::new(),
            stats: Stats::default(),
        }
    }
    pub fn rasterizer(&mut self) -> &mut dyn GlyphRasterizer {
        &mut *self.raster
    }
    pub fn begin_frame(&mut self) {
        self.frame += 1;
        // Дырки прошлого кадра не держим: иначе present, увидев ready=false, не вызовет begin_frame и залипнет.
        self.holes.clear();
        for p in &mut self.pages {
            if p.warm {
                p.last_used = self.frame;
                p.warm = false;
            }
        }
    }
    /// Нет незакрытых дырок: запрошенный глиф уже в атласе или в очереди.
    pub fn ready(&self) -> bool {
        self.holes.is_empty()
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn pages(&self) -> usize {
        self.pages.len()
    }
    /// Байт GPU-памяти под страницы глифов.
    pub fn gpu_bytes(&self) -> usize {
        self.pages.len() * (GLYPH_PAGE * GLYPH_PAGE) as usize
    }

    fn info(&self, e: &GEntry) -> GlyphInfo {
        let p = GLYPH_PAGE as f32;
        if e.w == 0 {
            return GlyphInfo { tex: TexId(0), uv: [0.0; 4], w: 0, h: 0, xmin: e.xmin, ymin: e.ymin, advance: e.advance };
        }
        GlyphInfo {
            tex: self.pages[e.page as usize].tex,
            uv: [e.x as f32 / p, e.y as f32 / p, (e.x + e.w) as f32 / p, (e.y + e.h) as f32 / p],
            w: e.w as u32,
            h: e.h as u32,
            xmin: e.xmin,
            ymin: e.ymin,
            advance: e.advance,
        }
    }

    /// Глиф из атласа; при промахе растеризует и ставит загрузку в очередь. None -- не нашлось места
    /// (все страницы заняты в этом кадре / глиф больше страницы).
    pub fn get(&mut self, q: &mut TexQueue, key: GlyphKey) -> Option<GlyphInfo> {
        if let Some(e) = self.entries.get(&key).copied() {
            self.stats.hits += 1;
            self.holes.remove(&key);
            if e.w != 0 {
                self.pages[e.page as usize].last_used = self.frame;
            }
            return Some(self.info(&e));
        }
        self.stats.misses += 1;
        let g = self.raster.rasterize(key.font, key.ch, key.px as u32, key.sub);
        if g.w == 0 || g.h == 0 {
            let e = GEntry { page: 0, x: 0, y: 0, w: 0, h: 0, xmin: g.xmin, ymin: g.ymin, advance: g.advance };
            self.entries.insert(key, e);
            self.holes.remove(&key);
            return Some(self.info(&e));
        }
        let (pw, ph) = (g.w as u32 + 1, g.h as u32 + 1); // +1 px зазора справа/снизу: без протечки при линейной выборке
        let Some((page, x, y)) = self.alloc(q, pw, ph) else {
            self.stats.failures += 1;
            self.holes.insert(key);
            return None;
        };
        let mut buf = vec![0u8; (pw * ph) as usize];
        for r in 0..g.h {
            buf[r * pw as usize..r * pw as usize + g.w].copy_from_slice(&g.bmp[r * g.w..(r + 1) * g.w]);
        }
        q.push(Op::Upload { id: self.pages[page].tex, x, y, w: pw, h: ph, data: buf });
        let e = GEntry { page: page as u16, x: x as u16, y: y as u16, w: g.w as u16, h: g.h as u16, xmin: g.xmin, ymin: g.ymin, advance: g.advance };
        self.entries.insert(key, e);
        self.holes.remove(&key);
        Some(self.info(&e))
    }

    /// Растр в очередь загрузки без кадра. Страницу помечаем использованной, чтобы её не вытеснили тут же.
    pub fn warmup(&mut self, q: &mut TexQueue, font: u8, px: u32, text: &str) {
        let px16 = px.min(u16::MAX as u32) as u16;
        if px16 == 0 {
            return;
        }
        for ch in text.chars() {
            let key = GlyphKey { font, ch, px: px16, sub: 0 };
            let _ = self.get(q, key);
            if let Some(e) = self.entries.get(&key).copied() {
                if e.w != 0 {
                    let p = &mut self.pages[e.page as usize];
                    p.last_used = self.frame;
                    p.warm = true;
                }
            }
        }
    }

    fn alloc(&mut self, q: &mut TexQueue, w: u32, h: u32) -> Option<(usize, u32, u32)> {
        if w > GLYPH_PAGE || h > GLYPH_PAGE {
            return None;
        }
        for i in (0..self.pages.len()).rev() {
            if let Some((x, y)) = self.pages[i].packer.alloc(w, h) {
                self.pages[i].last_used = self.frame;
                return Some((i, x, y));
            }
        }
        let idx = if self.pages.len() < self.max_pages {
            let tex = q.new_id();
            q.push(Op::Create { id: tex, w: GLYPH_PAGE, h: GLYPH_PAGE, fmt: TexFormat::R8 });
            self.pages.push(GPage { tex, packer: ShelfPacker::new(GLYPH_PAGE, GLYPH_PAGE), last_used: self.frame, warm: false });
            self.pages.len() - 1
        } else {
            // вытесняем самую давно использованную страницу, но не ту, что рисуется в этом кадре
            let v = (0..self.pages.len()).filter(|&i| !self.pages[i].warm && self.pages[i].last_used < self.frame).min_by_key(|&i| self.pages[i].last_used)?;
            self.pages[v].packer.reset();
            self.pages[v].last_used = self.frame;
            q.drop_uploads(self.pages[v].tex);
            let before = self.entries.len();
            self.entries.retain(|_, e| e.w == 0 || e.page as usize != v);
            self.stats.page_evictions += 1;
            self.stats.entry_evictions += (before - self.entries.len()) as u64;
            v
        };
        let (x, y) = self.pages[idx].packer.alloc(w, h)?;
        Some((idx, x, y))
    }
}

// ---------------------------------------------------------------- иконки

/// Ключ иконки: имя из темы (или абсолютный путь) и размер в физ. px.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct IconKey {
    pub name: String,
    pub px: u32,
}

/// Растр иконки: RGBA, ПРЕМУЛЬТИПЛИЦИРОВАННЫЙ (как tiny-skia Pixmap), плотные строки.
#[derive(Clone)]
pub struct IconImage {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

/// Откуда берутся растры иконок (resvg/png): см. `icon_load::ThemeIcons`.
pub trait IconSource {
    fn load(&mut self, name: &str, px: u32) -> Option<IconImage>;
}

#[derive(Clone, Copy, Debug)]
pub struct IconRef {
    pub tex: TexId,
    pub uv: [f32; 4],
    pub w: u32,
    pub h: u32,
}

#[derive(Clone, Copy)]
enum Slot {
    Missing,
    Atlas { page: usize, x: u32, y: u32, w: u32, h: u32 },
    Dedicated { tex: TexId, w: u32, h: u32 },
}

struct IEntry {
    slot: Slot,
    last_used: u64,
    /// Отдельная текстура прогрева: не вытеснять на границе кадра.
    warm: bool,
}

struct IPage {
    tex: TexId,
    packer: ShelfPacker,
    last_used: u64,
    warm: bool,
}

pub struct IconAtlas {
    entries: HashMap<IconKey, IEntry>,
    pages: Vec<Option<IPage>>,
    budget: usize,
    dedicated_bytes: usize,
    frame: u64,
    src: Box<dyn IconSource>,
    pub stats: Stats,
}

const ICON_PAGE_BYTES: usize = (ICON_PAGE * ICON_PAGE * 4) as usize;

impl IconAtlas {
    pub fn new(src: Box<dyn IconSource>, budget_bytes: usize) -> Self {
        IconAtlas { entries: HashMap::new(), pages: Vec::new(), budget: budget_bytes, dedicated_bytes: 0, frame: 1, src, stats: Stats::default() }
    }
    pub fn begin_frame(&mut self) {
        self.frame += 1;
        for p in self.pages.iter_mut().flatten() {
            if p.warm {
                p.last_used = self.frame;
                p.warm = false;
            }
        }
        for e in self.entries.values_mut() {
            if e.warm {
                e.last_used = self.frame;
                e.warm = false;
            }
        }
    }
    pub fn source(&mut self) -> &mut dyn IconSource {
        &mut *self.src
    }
    /// GPU-память под иконки: живые страницы + отдельные текстуры.
    pub fn gpu_bytes(&self) -> usize {
        self.pages.iter().flatten().count() * ICON_PAGE_BYTES + self.dedicated_bytes
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Иконка `name` размера `px` (резервный результат кэшируется: «не найдено» не ищется повторно).
    pub fn get(&mut self, q: &mut TexQueue, name: &str, px: u32) -> Option<IconRef> {
        let key = IconKey { name: name.to_string(), px };
        if let Some(e) = self.entries.get_mut(&key) {
            e.last_used = self.frame;
            self.stats.hits += 1;
            return match e.slot {
                Slot::Missing => None,
                Slot::Atlas { page, x, y, w, h } => {
                    if let Some(Some(p)) = self.pages.get_mut(page) {
                        p.last_used = self.frame;
                    }
                    Some(self.atlas_ref(page, x, y, w, h))
                }
                Slot::Dedicated { tex, w, h } => Some(IconRef { tex, uv: [0.0, 0.0, 1.0, 1.0], w, h }),
            };
        }
        self.stats.misses += 1;
        if self.entries.len() > 8192 {
            // страховка от роста словаря отрицательных результатов
            self.entries.retain(|_, e| !matches!(e.slot, Slot::Missing));
        }
        let Some(img) = self.src.load(name, px) else {
            self.entries.insert(key, IEntry { slot: Slot::Missing, last_used: self.frame, warm: false });
            return None;
        };
        if img.w == 0 || img.h == 0 || img.rgba.len() != (img.w * img.h * 4) as usize {
            self.entries.insert(key, IEntry { slot: Slot::Missing, last_used: self.frame, warm: false });
            return None;
        }
        let r = if img.w > ICON_DEDICATED_MIN || img.h > ICON_DEDICATED_MIN { self.put_dedicated(q, key.clone(), img) } else { self.put_atlas(q, key.clone(), img) };
        if r.is_none() {
            self.stats.failures += 1;
        }
        r
    }

    fn atlas_ref(&self, page: usize, x: u32, y: u32, w: u32, h: u32) -> IconRef {
        let p = ICON_PAGE as f32;
        let tex = self.pages[page].as_ref().map(|p| p.tex).unwrap_or(TexId(0));
        IconRef { tex, uv: [x as f32 / p, y as f32 / p, (x + w) as f32 / p, (y + h) as f32 / p], w, h }
    }

    /// Освободить место `need` байт под бюджетом: вытеснить самые давние не использованные в этом кадре
    /// отдельные текстуры и страницы.
    fn make_room(&mut self, q: &mut TexQueue, need: usize) -> bool {
        while self.gpu_bytes() + need > self.budget {
            enum V {
                Page(usize),
                Ded(IconKey),
            }
            let mut best: Option<(u64, V)> = None;
            for (i, p) in self.pages.iter().enumerate() {
                if let Some(p) = p {
                    if !p.warm && p.last_used < self.frame && best.as_ref().map_or(true, |b| p.last_used < b.0) {
                        best = Some((p.last_used, V::Page(i)));
                    }
                }
            }
            for (k, e) in &self.entries {
                if matches!(e.slot, Slot::Dedicated { .. }) && !e.warm && e.last_used < self.frame && best.as_ref().map_or(true, |b| e.last_used < b.0) {
                    best = Some((e.last_used, V::Ded(k.clone())));
                }
            }
            match best {
                None => return false,
                Some((_, V::Page(i))) => {
                    let p = self.pages[i].take().unwrap();
                    q.drop_uploads(p.tex);
                    q.push(Op::Delete { id: p.tex });
                    self.entries.retain(|_, e| !matches!(e.slot, Slot::Atlas { page, .. } if page == i));
                    self.stats.page_evictions += 1;
                }
                Some((_, V::Ded(k))) => {
                    if let Some(IEntry { slot: Slot::Dedicated { tex, w, h }, .. }) = self.entries.remove(&k) {
                        q.drop_uploads(tex);
                        q.push(Op::Delete { id: tex });
                        self.dedicated_bytes -= (w * h * 4) as usize;
                        self.stats.entry_evictions += 1;
                    }
                }
            }
        }
        true
    }

    fn put_dedicated(&mut self, q: &mut TexQueue, key: IconKey, img: IconImage) -> Option<IconRef> {
        let bytes = (img.w * img.h * 4) as usize;
        if !self.make_room(q, bytes) {
            return None;
        }
        let tex = q.new_id();
        q.push(Op::Create { id: tex, w: img.w, h: img.h, fmt: TexFormat::Rgba8Premul });
        let (w, h) = (img.w, img.h);
        q.push(Op::Upload { id: tex, x: 0, y: 0, w, h, data: img.rgba });
        self.dedicated_bytes += bytes;
        self.entries.insert(key, IEntry { slot: Slot::Dedicated { tex, w, h }, last_used: self.frame, warm: false });
        Some(IconRef { tex, uv: [0.0, 0.0, 1.0, 1.0], w, h })
    }

    fn put_atlas(&mut self, q: &mut TexQueue, key: IconKey, img: IconImage) -> Option<IconRef> {
        let (pw, ph) = (img.w + 1, img.h + 1);
        let (page, x, y) = self.alloc(q, pw, ph)?;
        let mut buf = vec![0u8; (pw * ph * 4) as usize];
        for r in 0..img.h as usize {
            let d = r * pw as usize * 4;
            let s = r * img.w as usize * 4;
            buf[d..d + img.w as usize * 4].copy_from_slice(&img.rgba[s..s + img.w as usize * 4]);
        }
        let tex = self.pages[page].as_ref().unwrap().tex;
        q.push(Op::Upload { id: tex, x, y, w: pw, h: ph, data: buf });
        self.entries.insert(key, IEntry { slot: Slot::Atlas { page, x, y, w: img.w, h: img.h }, last_used: self.frame, warm: false });
        Some(self.atlas_ref(page, x, y, img.w, img.h))
    }

    fn alloc(&mut self, q: &mut TexQueue, w: u32, h: u32) -> Option<(usize, u32, u32)> {
        for i in (0..self.pages.len()).rev() {
            if let Some(p) = self.pages[i].as_mut() {
                if let Some((x, y)) = p.packer.alloc(w, h) {
                    p.last_used = self.frame;
                    return Some((i, x, y));
                }
            }
        }
        // новая страница, если влезает в бюджет (вытесняя отдельные текстуры/старые страницы при нужде)
        let idx = if self.gpu_bytes() + ICON_PAGE_BYTES <= self.budget || self.make_room(q, ICON_PAGE_BYTES) {
            let tex = q.new_id();
            q.push(Op::Create { id: tex, w: ICON_PAGE, h: ICON_PAGE, fmt: TexFormat::Rgba8Premul });
            let page = IPage { tex, packer: ShelfPacker::new(ICON_PAGE, ICON_PAGE), last_used: self.frame, warm: false };
            match self.pages.iter().position(|p| p.is_none()) {
                Some(i) => {
                    self.pages[i] = Some(page);
                    i
                }
                None => {
                    self.pages.push(Some(page));
                    self.pages.len() - 1
                }
            }
        } else {
            // бюджет исчерпан, вытеснять нечего (всё использовано в этом кадре)
            return None;
        };
        let p = self.pages[idx].as_mut().unwrap();
        let (x, y) = p.packer.alloc(w, h)?;
        Some((idx, x, y))
    }

    fn mark_warm(&mut self, key: &IconKey) {
        let page = {
            let Some(e) = self.entries.get_mut(key) else { return };
            let page = match &e.slot {
                Slot::Missing => return,
                Slot::Dedicated { .. } => None,
                Slot::Atlas { page, .. } => Some(*page),
            };
            e.last_used = self.frame;
            e.warm = true;
            page
        };
        if let Some(page) = page {
            if let Some(Some(p)) = self.pages.get_mut(page) {
                p.last_used = self.frame;
                p.warm = true;
            }
        }
    }

    /// Готовый RGBA в очередь. `None` и запись Missing — битый растр; `Full` — не влез в бюджет этого кадра.
    fn place_new(&mut self, q: &mut TexQueue, key: IconKey, img: IconImage) -> Result<Option<IconRef>, ()> {
        self.stats.misses += 1;
        let r = if img.w > ICON_DEDICATED_MIN || img.h > ICON_DEDICATED_MIN {
            self.put_dedicated(q, key.clone(), img)
        } else {
            self.put_atlas(q, key.clone(), img)
        };
        if r.is_none() {
            self.stats.failures += 1;
            return Err(());
        }
        self.mark_warm(&key);
        Ok(r)
    }

    /// Уже растеризованная иконка — в очередь, без кадра. Повтор не грузит заново.
    pub fn warmup_rgba(&mut self, q: &mut TexQueue, name: &str, px: u32, rgba: &[u8], w: u32, h: u32) -> Option<IconRef> {
        let key = IconKey { name: name.to_string(), px };
        if self.entries.contains_key(&key) {
            self.stats.hits += 1;
            return self.stored_ref(&key);
        }
        if w == 0 || h == 0 || rgba.len() != (w * h * 4) as usize {
            self.entries.insert(key, IEntry { slot: Slot::Missing, last_used: self.frame, warm: false });
            self.stats.misses += 1;
            return None;
        }
        self.place_new(q, key, IconImage { w, h, rgba: rgba.to_vec() }).ok().flatten()
    }

    fn stored_ref(&self, key: &IconKey) -> Option<IconRef> {
        let e = self.entries.get(key)?;
        match &e.slot {
            Slot::Missing => None,
            Slot::Atlas { page, x, y, w, h } => Some(self.atlas_ref(*page, *x, *y, *w, *h)),
            Slot::Dedicated { tex, w, h } => Some(IconRef { tex: *tex, uv: [0.0, 0.0, 1.0, 1.0], w: *w, h: *h }),
        }
    }

    /// До `budget` холодных имён через `IconSource::load`. На упоре бюджета байт — 0.
    pub fn warmup_chunk(&mut self, q: &mut TexQueue, names: &[String], px: u32, budget: usize) -> usize {
        let mut loaded = 0usize;
        for name in names {
            let key = IconKey { name: name.clone(), px };
            if self.entries.contains_key(&key) {
                continue;
            }
            if loaded >= budget {
                break;
            }
            let Some(img) = self.src.load(name, px) else {
                self.entries.insert(key, IEntry { slot: Slot::Missing, last_used: self.frame, warm: false });
                self.stats.misses += 1;
                loaded += 1;
                continue;
            };
            if img.w == 0 || img.h == 0 || img.rgba.len() != (img.w * img.h * 4) as usize {
                self.entries.insert(key, IEntry { slot: Slot::Missing, last_used: self.frame, warm: false });
                self.stats.misses += 1;
                loaded += 1;
                continue;
            }
            match self.place_new(q, key, img) {
                Ok(_) => loaded += 1,
                Err(()) => return 0,
            }
        }
        names.iter().filter(|n| !self.entries.contains_key(&IconKey { name: (*n).clone(), px })).count()
    }
}

// ---------------------------------------------------------------- всё вместе

/// Бюджет по умолчанию: глифы 2 страницы R8 2048^2 = 8 МБ + иконки 8 МБ = 16 МБ.
pub const GLYPH_MAX_PAGES: usize = 2;
pub const ICON_BUDGET_BYTES: usize = 8 << 20;

/// Кегли оболочки, dp. В px: `(dp as f32 * scale).round()`.
pub const UI_DP: [u32; 7] = [12, 13, 14, 15, 16, 26, 28];

pub fn ui_px(dp: u32, scale: f32) -> u32 {
    let px = (dp as f32 * scale).round();
    if px.is_finite() && px >= 1.0 { px as u32 } else { 1 }
}

/// Латиница, кириллица А–я и Ёё, цифры, пунктуация часов и даты.
pub fn ui_charset() -> String {
    let mut s = String::with_capacity(160);
    for c in 'A'..='Z' {
        s.push(c);
    }
    for c in 'a'..='z' {
        s.push(c);
    }
    for c in 'А'..='я' {
        s.push(c);
    }
    s.push('Ё');
    s.push('ё');
    for c in '0'..='9' {
        s.push(c);
    }
    s.push_str(" :,%.—!?+-/()");
    s
}

/// Атласы процесса: глифы + иконки + очередь загрузок + GL-текстуры. Один на процесс (как GL-контекст).
pub struct Atlases {
    pub glyphs: GlyphAtlas,
    pub icons: IconAtlas,
    pub queue: TexQueue,
    gl: GlBackendState,
}

impl Atlases {
    pub fn new(raster: Box<dyn GlyphRasterizer>, icons: Box<dyn IconSource>) -> Atlases {
        Atlases {
            glyphs: GlyphAtlas::new(raster, GLYPH_MAX_PAGES),
            icons: IconAtlas::new(icons, ICON_BUDGET_BYTES),
            queue: TexQueue::default(),
            gl: GlBackendState::default(),
        }
    }
    /// Всего GPU-памяти под атласы, байт (цель <= 16 МБ).
    pub fn gpu_bytes(&self) -> usize {
        self.glyphs.gpu_bytes() + self.icons.gpu_bytes()
    }
    /// Новый кадр (счётчик LRU) без GL; в GPU-режиме то же делает `TextureSource::begin_frame`.
    pub fn next_frame(&mut self) {
        self.glyphs.begin_frame();
        self.icons.begin_frame();
    }
    /// Иконка темы (кэш + очередь загрузки).
    pub fn app_icon(&mut self, name: &str, px: u32) -> Option<IconRef> {
        self.icons.get(&mut self.queue, name, px)
    }
    /// Применить накопленные операции к произвольному бэкенду (тесты / не-GL).
    pub fn flush_to(&mut self, b: &mut dyn TexBackend) {
        self.queue.flush(b);
    }
    /// В очереди ещё есть Create/Upload/Delete (кадр их не ждал).
    pub fn pending_uploads(&self) -> bool {
        self.queue.pending() > 0
    }
    /// Слить очередь в GL сразу, не дожидаясь `begin_frame`. Счётчик кадра не двигает.
    pub fn flush_pending(&mut self, gl: &glow::Context) {
        self.gl_flush(gl);
    }
    /// Глифы строки — в атлас и в очередь загрузки, без кадра. Тот же путь, что `layout_run` (sub = 0).
    pub fn warmup_glyphs(&mut self, font: u8, px: u32, text: &str) {
        self.glyphs.warmup(&mut self.queue, font, px, text);
    }
    /// Готовый RGBA иконки — в очередь, без кадра.
    pub fn warmup_icon_rgba(&mut self, name: &str, px: u32, rgba: &[u8], w: u32, h: u32) -> Option<IconRef> {
        self.icons.warmup_rgba(&mut self.queue, name, px, rgba, w, h)
    }
    /// До `budget` ещё холодных имён. Хвост при упоре байт — 0, чтобы не копить.
    pub fn warmup_icons(&mut self, names: &[String], px: u32, budget: usize) -> usize {
        self.icons.warmup_chunk(&mut self.queue, names, px, budget)
    }
    /// Обязательный набор UI-глифов (Regular и Medium) в очередь/атлас.
    pub fn preload_ui_glyphs(&mut self, scale: f32) {
        self.preload_ui_once(scale);
        if !self.glyphs.ready() {
            // страницы были заняты этим же прогревом — дать LRU сдвинуться и доложить хвост
            self.next_frame();
            self.preload_ui_once(scale);
        }
        if !self.glyphs.ready() {
            // нечем закрыть: лучше дорисовать недостающее в кадре, чем остановить оболочку
            self.glyphs.holes.clear();
        }
    }

    fn preload_ui_once(&mut self, scale: f32) {
        let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        let text = ui_charset();
        for dp in UI_DP {
            let px = ui_px(dp, scale);
            self.warmup_glyphs(0, px, &text);
            self.warmup_glyphs(1, px, &text);
        }
    }
    /// true, пока нет глифа, который просили и не смогли положить. Прогрев иконок сам по себе не держит false.
    pub fn ready(&self) -> bool {
        self.glyphs.ready()
    }
}

// ---------------------------------------------------------------- GL (glow)

#[derive(Default)]
struct GlBackendState {
    tex: HashMap<u32, (glow::Texture, TexFormat, u32, u32)>,
}

/// Бэкенд на glow: текстуры GL_R8 / GL_RGBA8, LINEAR, CLAMP_TO_EDGE, UNPACK_ALIGNMENT=1, загрузка glTexSubImage2D.
pub struct GlBackend<'a> {
    gl: &'a glow::Context,
    st: &'a mut GlBackendState,
}

impl TexBackend for GlBackend<'_> {
    fn create(&mut self, id: TexId, w: u32, h: u32, fmt: TexFormat) {
        use glow::HasContext;
        unsafe {
            let Ok(t) = self.gl.create_texture() else { return };
            self.gl.bind_texture(glow::TEXTURE_2D, Some(t));
            let (ifmt, f) = match fmt {
                TexFormat::R8 => (glow::R8, glow::RED),
                TexFormat::Rgba8Premul => (glow::RGBA8, glow::RGBA),
            };
            self.gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            self.gl.tex_image_2d(glow::TEXTURE_2D, 0, ifmt as i32, w as i32, h as i32, 0, f, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None));
            self.gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
            self.gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
            self.gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
            self.gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
            // тот же TexId снова: без delete_texture старое имя течёт. Первый create — ветка None.
            if let Some((old, ..)) = self.st.tex.insert(id.0, (t, fmt, w, h)) {
                self.gl.delete_texture(old);
            }
        }
    }
    fn upload(&mut self, id: TexId, x: u32, y: u32, w: u32, h: u32, data: &[u8]) {
        use glow::HasContext;
        let Some(&(t, fmt, _, _)) = self.st.tex.get(&id.0) else { return };
        let f = match fmt {
            TexFormat::R8 => glow::RED,
            TexFormat::Rgba8Premul => glow::RGBA,
        };
        unsafe {
            self.gl.bind_texture(glow::TEXTURE_2D, Some(t));
            self.gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            self.gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, x as i32, y as i32, w as i32, h as i32, f, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(data)));
        }
    }
    fn delete(&mut self, id: TexId) {
        use glow::HasContext;
        if let Some((t, ..)) = self.st.tex.remove(&id.0) {
            unsafe { self.gl.delete_texture(t) };
        }
    }
}

impl Atlases {
    fn gl_flush(&mut self, gl: &glow::Context) {
        if self.queue.pending() == 0 {
            return;
        }
        let mut b = GlBackend { gl, st: &mut self.gl };
        self.queue.flush(&mut b);
    }
}

impl TextureSource for Atlases {
    fn bind(&mut self, gl: &glow::Context, key: TexKey) -> Option<TexBinding> {
        self.gl_flush(gl);
        let &(tex, format, w, h) = self.gl.tex.get(&(key.0 as u32))?;
        Some(TexBinding { tex, format, w, h })
    }
    fn begin_frame(&mut self, gl: &glow::Context) {
        self.gl_flush(gl);
        self.next_frame();
    }
}

/// Общее владение: `Gpu::set_texture_source(Box::new(shared.clone()))`, а приложение раскладывает текст через
/// `shared.borrow_mut().layout_run(..)`. Borrow не пересекается: layout до `render`, `render` внутри зовёт bind.
pub type SharedAtlases = Rc<std::cell::RefCell<Atlases>>;

impl TextureSource for SharedAtlases {
    fn bind(&mut self, gl: &glow::Context, key: TexKey) -> Option<TexBinding> {
        self.borrow_mut().bind(gl, key)
    }
    fn begin_frame(&mut self, gl: &glow::Context) {
        self.borrow_mut().begin_frame(gl)
    }
    fn end_frame(&mut self, gl: &glow::Context) {
        self.borrow_mut().end_frame(gl)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glyph_raster::RasterGlyph;

    /// Растеризатор-заглушка: глиф w x h из кода символа, залитый кодом, advance = 10.
    struct Fake;
    impl GlyphRasterizer for Fake {
        fn rasterize(&mut self, _f: u8, c: char, px: u32, sub: u8) -> RasterGlyph {
            if c == ' ' {
                return RasterGlyph { advance: 5.0, ..Default::default() };
            }
            let (w, h) = (px as usize, px as usize);
            RasterGlyph { w, h, xmin: 1, ymin: -2, advance: 10.0, bmp: vec![(c as u32 & 0xff) as u8 | sub; w * h] }
        }
        fn advance(&mut self, _f: u8, c: char, _px: u32) -> f32 {
            if c == ' ' { 5.0 } else { 10.0 }
        }
        fn ascent(&self, _f: u8, px: u32) -> f32 { px as f32 }
        fn descent(&self, _f: u8, px: u32) -> f32 { -(px as f32) / 4.0 }
    }

    struct NoIcons;
    impl IconSource for NoIcons {
        fn load(&mut self, name: &str, px: u32) -> Option<IconImage> {
            if name == "none" { return None; }
            Some(IconImage { w: px, h: px, rgba: vec![7; (px * px * 4) as usize] })
        }
    }

    /// Бэкенд-зеркало: хранит содержимое текстур в памяти.
    #[derive(Default)]
    struct Mirror {
        tex: HashMap<u32, (u32, u32, usize, Vec<u8>)>,
        uploads: usize,
        deleted: Vec<u32>,
    }
    impl TexBackend for Mirror {
        fn create(&mut self, id: TexId, w: u32, h: u32, fmt: TexFormat) {
            let bpp = if fmt == TexFormat::R8 { 1 } else { 4 };
            self.tex.insert(id.0, (w, h, bpp, vec![0; (w * h) as usize * bpp]));
        }
        fn upload(&mut self, id: TexId, x: u32, y: u32, w: u32, h: u32, data: &[u8]) {
            self.uploads += 1;
            let t = self.tex.get_mut(&id.0).expect("загрузка в несуществующую текстуру");
            assert!(x + w <= t.0 && y + h <= t.1, "выход за границы текстуры");
            for r in 0..h as usize {
                let d = ((y as usize + r) * t.0 as usize + x as usize) * t.2;
                let s = r * w as usize * t.2;
                t.3[d..d + w as usize * t.2].copy_from_slice(&data[s..s + w as usize * t.2]);
            }
        }
        fn delete(&mut self, id: TexId) {
            self.tex.remove(&id.0);
            self.deleted.push(id.0);
        }
    }

    #[test]
    fn packer_no_overlap_and_bounds() {
        let mut p = ShelfPacker::new(256, 256);
        let mut rects = Vec::new();
        let mut seed = 12345u32;
        for _ in 0..400 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let (w, h) = (4 + (seed >> 8) % 40, 4 + (seed >> 16) % 30);
            if let Some((x, y)) = p.alloc(w, h) {
                assert!(x + w <= 256 && y + h <= 256);
                for &(a, b, c, d) in &rects {
                    let sep = x + w <= a || a + c <= x || y + h <= b || b + d <= y;
                    assert!(sep, "пересечение");
                }
                rects.push((x, y, w, h));
            }
        }
        assert!(rects.len() > 100);
        let area: u64 = rects.iter().map(|r| r.2 as u64 * r.3 as u64).sum();
        assert_eq!(area, p.used_area());
        assert!(p.alloc(300, 10).is_none());
        p.reset();
        assert_eq!(p.alloc(10, 10), Some((0, 0)));
    }

    #[test]
    fn packer_fills_page_of_equal_glyphs() {
        // 2048/21 = 97 колонок x 97 рядов при глифах 20x20 (+1 зазор)
        let mut p = ShelfPacker::new(GLYPH_PAGE, GLYPH_PAGE);
        let mut n = 0;
        while p.alloc(21, 21).is_some() {
            n += 1;
        }
        assert!(n as u64 * 441 * 100 / (2048 * 2048) >= 90, "заполнение страницы {n}");
    }

    fn atl() -> Atlases {
        Atlases::new(Box::new(Fake), Box::new(NoIcons))
    }

    #[test]
    fn glyph_hit_miss_and_upload_content() {
        let mut a = atl();
        let k = GlyphKey { font: 0, ch: 'A', px: 16, sub: 0 };
        let g1 = a.glyphs.get(&mut a.queue, k).unwrap();
        let g2 = a.glyphs.get(&mut a.queue, k).unwrap();
        assert_eq!((g1.tex, g1.uv), (g2.tex, g2.uv));
        assert_eq!((a.glyphs.stats.hits, a.glyphs.stats.misses), (1, 1));
        let mut m = Mirror::default();
        a.flush_to(&mut m);
        assert_eq!(a.queue.pending(), 0, "flush отпускает Upload");
        assert_eq!(m.uploads, 1);
        let (w, _, _, data) = &m.tex[&g1.tex.0];
        let x = (g1.uv[0] * GLYPH_PAGE as f32).round() as usize;
        let y = (g1.uv[1] * GLYPH_PAGE as f32).round() as usize;
        assert_eq!(data[y * *w as usize + x], b'A');
        // зазор справа/снизу пустой
        assert_eq!(data[y * *w as usize + x + 16], 0);
        assert_eq!(data[(y + 16) * *w as usize + x], 0);
        // пробел: без места в атласе
        let sp = a.glyphs.get(&mut a.queue, GlyphKey { font: 0, ch: ' ', px: 16, sub: 0 }).unwrap();
        assert_eq!((sp.w, sp.advance), (0, 5.0));
        // разные sub -- разные записи
        let s1 = a.glyphs.get(&mut a.queue, GlyphKey { sub: 1, ..k }).unwrap();
        assert_ne!(s1.uv, g1.uv);
    }

    #[test]
    fn glyph_pages_fill_then_lru_evict() {
        let mut a = atl();
        a.glyphs = GlyphAtlas::new(Box::new(Fake), 2);
        // глифы 255x255 (+1) -> 8x8 = 64 на страницу
        let mut n = 0u32;
        let key = |i: u32| GlyphKey { font: 0, ch: char::from_u32(0x400 + i).unwrap(), px: 255, sub: 0 };
        for i in 0..128 {
            assert!(a.glyphs.get(&mut a.queue, key(i)).is_some());
            n += 1;
        }
        assert_eq!(a.glyphs.pages(), 2);
        assert_eq!(a.gpu_bytes(), 8 << 20);
        // всё в одном кадре -> вытеснять нельзя
        assert!(a.glyphs.get(&mut a.queue, key(n)).is_none());
        assert_eq!(a.glyphs.stats.failures, 1);
        // новый кадр; освежим первую страницу (глиф 0), вытеснится вторая
        a.next_frame();
        let g0 = a.glyphs.get(&mut a.queue, key(0)).unwrap();
        let g = a.glyphs.get(&mut a.queue, key(n)).unwrap();
        assert_eq!(a.glyphs.stats.page_evictions, 1);
        assert_ne!(g.tex, g0.tex);
        assert_eq!(a.glyphs.len(), 64 + 1);
        assert_eq!(a.glyphs.pages(), 2);
        // вытесненные глифы возвращаются заново (промах), занятая память не растёт
        let miss = a.glyphs.stats.misses;
        a.glyphs.get(&mut a.queue, key(100)).unwrap();
        assert_eq!(a.glyphs.stats.misses, miss + 1);
        assert_eq!(a.gpu_bytes(), 8 << 20);
    }

    #[test]
    fn icons_cache_negative_and_budget() {
        let mut a = atl();
        assert!(a.app_icon("none", 48).is_none());
        assert!(a.app_icon("none", 48).is_none());
        assert_eq!(a.icons.stats.misses, 1);
        let r1 = a.app_icon("a", 48).unwrap();
        let r2 = a.app_icon("a", 48).unwrap();
        assert_eq!((r1.tex, r1.uv), (r2.tex, r2.uv));
        assert_eq!(a.icons.stats.misses, 2);
        let mut m = Mirror::default();
        a.flush_to(&mut m);
        let (w, _, _, d) = &m.tex[&r1.tex.0];
        let x = (r1.uv[0] * ICON_PAGE as f32).round() as usize;
        let y = (r1.uv[1] * ICON_PAGE as f32).round() as usize;
        assert_eq!(d[(y * *w as usize + x) * 4], 7);
        // большая иконка -- отдельная текстура
        let big = a.app_icon("big", 300).unwrap();
        assert_ne!(big.tex, r1.tex);
        assert_eq!(big.uv, [0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn icon_budget_evicts_old_dedicated_not_current_frame() {
        let mut a = atl();
        a.icons = IconAtlas::new(Box::new(NoIcons), 3 << 20); // меньше одной страницы: только отдельные текстуры
        // 300x300x4 = 360000 -> 8 штук = 2.88 МБ
        for i in 0..8 {
            assert!(a.app_icon(&format!("i{i}"), 300).is_some());
        }
        assert!(a.icons.gpu_bytes() <= 3 << 20);
        // девятая в том же кадре -- вытеснять нельзя
        assert!(a.app_icon("i8", 300).is_none());
        a.next_frame();
        assert!(a.app_icon("i8", 300).is_some());
        assert!(a.icons.gpu_bytes() <= 3 << 20);
        assert_eq!(a.icons.stats.entry_evictions, 1);
        // выполнение очереди: удалённая текстура удалена, а не только забыта
        let mut m = Mirror::default();
        a.flush_to(&mut m);
        assert_eq!(m.deleted.len(), 1);
        assert_eq!(m.tex.len(), 8);
    }

    #[test]
    fn icon_pages_within_budget_total_16mb() {
        let mut a = atl();
        // много мелких иконок разного размера: память иконок остаётся в бюджете
        for f in 0..20 {
            a.next_frame();
            for i in 0..300 {
                a.app_icon(&format!("n{}", f * 300 + i), 100 + (i % 5) * 20);
            }
            assert!(a.icons.gpu_bytes() <= ICON_BUDGET_BYTES);
        }
        assert!(a.gpu_bytes() <= 16 << 20);
    }

    #[test]
    fn flush_drops_upload_data() {
        let mut q = TexQueue::default();
        let id = q.new_id();
        q.push(Op::Create { id, w: 2, h: 2, fmt: TexFormat::R8 });
        q.push(Op::Upload { id, x: 0, y: 0, w: 2, h: 2, data: vec![9, 9, 9, 9] });
        assert_eq!(q.pending(), 2);
        struct Sink {
            seen: usize,
        }
        impl TexBackend for Sink {
            fn create(&mut self, _: TexId, _: u32, _: u32, _: TexFormat) {}
            fn upload(&mut self, _: TexId, _: u32, _: u32, _: u32, _: u32, data: &[u8]) {
                self.seen += data.len();
            }
            fn delete(&mut self, _: TexId) {}
        }
        let mut s = Sink { seen: 0 };
        q.flush(&mut s);
        assert_eq!(s.seen, 4);
        assert_eq!(q.pending(), 0, "после flush Upload.data не удерживается");
        assert!(q.ops.is_empty());
        q.flush(&mut s);
        assert_eq!(q.pending(), 0);
        assert_eq!(s.seen, 4, "повторный flush не видит старый Upload");
    }

    #[test]
    fn warmup_thousand_stays_within_ceilings() {
        let mut a = atl();
        let names: Vec<String> = (0..1000).map(|i| format!("ico{i}")).collect();
        let mut prev_pending = 0usize;
        for i in 0..1000 {
            let _ = a.warmup_icons(&names, 64, 32);
            a.warmup_glyphs(0, 16, "Warm");
            assert!(a.icons.gpu_bytes() <= ICON_BUDGET_BYTES);
            assert!(a.glyphs.pages() <= GLYPH_MAX_PAGES);
            let p = a.queue.pending();
            if i > 20 {
                assert!(p <= prev_pending, "повторный warmup не копит Upload");
            }
            prev_pending = p;
        }
        let n = a.icons.len();
        let bytes = a.icons.gpu_bytes();
        let pend = a.queue.pending();
        for _ in 0..1000 {
            let _ = a.warmup_icons(&names[..1], 64, 8);
            a.warmup_glyphs(0, 16, "Warm");
        }
        assert_eq!(a.icons.len(), n, "повторный warm того же ключа не дублирует запись");
        assert_eq!(a.icons.gpu_bytes(), bytes);
        assert_eq!(a.queue.pending(), pend);
        assert!(a.glyphs.gpu_bytes() <= GLYPH_MAX_PAGES * (GLYPH_PAGE as usize) * (GLYPH_PAGE as usize));
    }
}
