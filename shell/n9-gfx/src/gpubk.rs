//! Общее состояние GPU-пути рисования: атласы глифов/иконок (n9-gpu), кэш растров `blit`, источник текстур для `Gpu`.

use n9_gpu::atlas::{Atlases, Op, TexId};
use n9_gpu::glyph_raster::TtfRaster;
use n9_gpu::icon_load::ThemeIcons;
use n9_gpu::{TexBinding, TexKey, TextureSource};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

/// Предел байт текстур для `Canvas::blit` (RGBA); при превышении кэш сбрасывается целиком между кадрами.
const IMG_BUDGET: usize = 6 << 20;

/// Отложенная заливка blit: пиксели здесь, пока кадр реально не покажут.
struct BlitTex {
    id: TexId,
    w: u32,
    h: u32,
    staged: Option<Vec<u8>>,
    /// Create уже поставлен в очередь (текстура доживёт до GL).
    live: bool,
}

/// Одна картинка крупнее [`IMG_BUDGET`]: в общий учёт не входит, предыдущая заменяется.
struct OverflowBlit {
    key: u64,
    tex: BlitTex,
}

pub struct GpuState {
    pub atlases: Rc<RefCell<Atlases>>,
    imgs: HashMap<u64, BlitTex>,
    /// Старые ключи с головы: `(hash, байты)`.
    img_order: VecDeque<(u64, usize)>,
    overflow: Option<OverflowBlit>,
    /// Постоянные растры (обои): не входят в бюджет `blit`.
    pinned: HashMap<u64, (TexId, u32, u32)>,
    img_bytes: usize,
}

/// Новая заливка pinned: записи не было или размер другой.
pub(crate) fn pin_needs_upload(prev: Option<(u32, u32)>, w: u32, h: u32) -> bool {
    match prev {
        None => true,
        Some((pw, ph)) => pw != w || ph != h,
    }
}

/// Что сделать с ключом кэша `image`.
#[derive(Debug)]
pub(crate) enum ImageAdmit {
    /// Тот же ключ уже лежит — новую запись не заводим.
    Hit,
    /// Вставить; `evict` уже вынуты из порядка и из суммы.
    Insert { evict: Vec<u64> },
    /// Крупнее бюджета: в учёт не берём.
    TooBig,
}

/// Учёт байт кэша blit. Повтор ключа не плодит запись и не растит сумму.
/// Новые записи вытесняют старые с головы, пока сумма не выше `budget`.
pub(crate) fn admit_image_bytes(
    order: &mut VecDeque<(u64, usize)>,
    total: &mut usize,
    key: u64,
    len: usize,
    budget: usize,
) -> ImageAdmit {
    if order.iter().any(|(k, _)| *k == key) {
        return ImageAdmit::Hit;
    }
    if len > budget {
        return ImageAdmit::TooBig;
    }
    let mut evict = Vec::new();
    while *total + len > budget {
        let Some((k, n)) = order.pop_front() else {
            *total = 0;
            break;
        };
        *total = total.saturating_sub(n);
        evict.push(k);
    }
    order.push_back((key, len));
    *total += len;
    ImageAdmit::Insert { evict }
}

fn hash_image(rgba: &[u8], w: u32, h: u32) -> u64 {
    let mut hs: u64 = 0xcbf2_9ce4_8422_2325 ^ ((w as u64) << 32 | h as u64);
    let mut chunks = rgba.chunks_exact(8);
    for c in &mut chunks {
        hs = (hs.rotate_left(5) ^ u64::from_le_bytes(c.try_into().unwrap())).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    for &b in chunks.remainder() {
        hs = (hs.rotate_left(5) ^ b as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    hs
}

/// `TextureSource` поверх общих атласов.
pub struct AtlasSrc(pub Rc<RefCell<Atlases>>);
impl TextureSource for AtlasSrc {
    fn bind(&mut self, gl: &glow::Context, key: TexKey) -> Option<TexBinding> {
        self.0.borrow_mut().bind(gl, key)
    }
    fn begin_frame(&mut self, gl: &glow::Context) {
        self.0.borrow_mut().begin_frame(gl)
    }
    fn end_frame(&mut self, gl: &glow::Context) {
        self.0.borrow_mut().end_frame(gl)
    }
}

impl GpuState {
    pub fn new(font_bytes: [&'static [u8]; 4]) -> Result<GpuState, String> {
        let raster = TtfRaster::new(&font_bytes)?;
        let at = Atlases::new(Box::new(raster), Box::new(ThemeIcons::new()));
        Ok(GpuState {
            atlases: Rc::new(RefCell::new(at)),
            imgs: HashMap::new(),
            img_order: VecDeque::new(),
            overflow: None,
            pinned: HashMap::new(),
            img_bytes: 0,
        })
    }

    pub fn source(&self) -> Box<dyn TextureSource> {
        Box::new(AtlasSrc(self.atlases.clone()))
    }

    /// Начало записи кадра: при переполнении кэша растров -- сбросить его (команды ещё не записаны).
    pub fn begin_rec(&mut self) {
        if self.img_bytes > IMG_BUDGET {
            self.discard_blit_cache();
        }
    }

    fn discard_blit_cache(&mut self) {
        let mut drop_ids = Vec::new();
        for (_, img) in self.imgs.drain() {
            if img.live {
                drop_ids.push(img.id);
            }
        }
        if let Some(over) = self.overflow.take() {
            if over.tex.live {
                drop_ids.push(over.tex.id);
            }
        }
        self.img_order.clear();
        self.img_bytes = 0;
        let mut a = self.atlases.borrow_mut();
        for id in drop_ids {
            a.queue.push(Op::Delete { id });
        }
    }

    fn delete_blit(&mut self, key: u64) {
        let Some(img) = self.imgs.remove(&key) else { return };
        // Непоказанная запись в очередь не попадала: байты просто отпускаем.
        if img.live {
            self.atlases.borrow_mut().queue.push(Op::Delete { id: img.id });
        }
    }

    pub fn pinned_size(&self, key: u64) -> Option<(TexId, u32, u32)> {
        self.pinned.get(&key).copied()
    }

    pub fn pinned(&mut self, key: u64, rgba: &[u8], w: u32, h: u32) -> TexId {
        let cached = self.pinned.get(&key).copied();
        let prev = cached.as_ref().map(|&(_, pw, ph)| (pw, ph));
        // Тот же ключ и размер — старый TexId, без копии пикселей и без Create/Upload.
        if !pin_needs_upload(prev, w, h) {
            if let Some((id, _, _)) = cached {
                return id;
            }
        }
        self.unpin(key);
        let mut a = self.atlases.borrow_mut();
        let id = a.queue.new_id();
        a.queue.push(Op::Create { id, w, h, fmt: n9_gpu::TexFormat::Rgba8Premul });
        a.queue.push(Op::Upload { id, x: 0, y: 0, w, h, data: rgba.to_vec() });
        self.pinned.insert(key, (id, w, h));
        id
    }

    pub fn unpin(&mut self, key: u64) {
        if let Some((id, ..)) = self.pinned.remove(&key) {
            self.atlases.borrow_mut().queue.push(Op::Delete { id });
        }
    }

    /// Прогреть до `budget` ещё холодных значков приложений (resvg в простое, не в кадре).
    /// Сколько имён списка ещё холодные; на упоре байт — 0.
    pub fn warmup_chunk(&mut self, icon_names: &[String], icon_px: u32, budget: usize) -> usize {
        self.atlases.borrow_mut().warmup_icons(icon_names, icon_px, budget)
    }

    /// Обязательные UI-глифы в атлас/очередь. Домашний экран можно рисовать и до этого.
    pub fn preload_ui_glyphs(&mut self, scale: f32) {
        self.atlases.borrow_mut().preload_ui_glyphs(scale);
    }

    /// Значки Material (шрифт 2) в атлас до первого кадра, который их рисует.
    pub fn preload_icon_glyphs(&mut self, text: &str, px: u32) {
        if px == 0 || text.is_empty() {
            return;
        }
        self.atlases.borrow_mut().warmup_glyphs(2, px, text);
    }

    /// false только если глиф уже просили, а растра в атласе нет (дырка). Прогрев иконок не держит false.
    pub fn ready(&self) -> bool {
        self.atlases.borrow().ready()
    }

    pub fn pending_uploads(&self) -> bool {
        self.atlases.borrow().pending_uploads()
    }

    /// Слить очередь в GL в простое, чтобы кадр не ждал `glTexSubImage`.
    pub fn flush_pending(&mut self, gl: &glow::Context) {
        self.commit_blit_uploads();
        self.atlases.borrow_mut().flush_pending(gl);
    }

    /// Отдать отложенные заливки blit в очередь. Звать прямо перед показом кадра.
    pub(crate) fn commit_blit_uploads(&mut self) {
        let mut batch = Vec::new();
        for img in self.imgs.values_mut() {
            if let Some(data) = img.staged.take() {
                img.live = true;
                batch.push((img.id, img.w, img.h, data));
            }
        }
        if let Some(over) = self.overflow.as_mut() {
            if let Some(data) = over.tex.staged.take() {
                over.tex.live = true;
                batch.push((over.tex.id, over.tex.w, over.tex.h, data));
            }
        }
        if batch.is_empty() {
            return;
        }
        let mut a = self.atlases.borrow_mut();
        for (id, w, h, data) in batch {
            a.queue.push(Op::Create { id, w, h, fmt: n9_gpu::TexFormat::Rgba8Premul });
            a.queue.push(Op::Upload { id, x: 0, y: 0, w, h, data });
        }
    }

    /// Текстура для premul-RGBA растра (кэш по содержимому).
    /// Повтор тех же байт не заводит вторую запись. Сумма кэша не выше [`IMG_BUDGET`].
    /// Пиксели остаются здесь, пока кадр не покажут: пустой damage не копит копии в очереди.
    pub fn image(&mut self, rgba: &[u8], w: u32, h: u32) -> TexId {
        let key = hash_image(rgba, w, h);
        let len = rgba.len();
        match admit_image_bytes(&mut self.img_order, &mut self.img_bytes, key, len, IMG_BUDGET) {
            ImageAdmit::Hit => self.imgs[&key].id,
            ImageAdmit::TooBig => self.stage_ephemeral(key, rgba, w, h),
            ImageAdmit::Insert { evict } => {
                for k in evict {
                    self.delete_blit(k);
                }
                let id = self.atlases.borrow_mut().queue.new_id();
                self.imgs.insert(key, BlitTex { id, w, h, staged: Some(rgba.to_vec()), live: false });
                id
            }
        }
    }

    /// Крупнее бюджета: держим одну, с тем же ключом не копируем снова.
    fn stage_ephemeral(&mut self, key: u64, rgba: &[u8], w: u32, h: u32) -> TexId {
        if let Some(over) = self.overflow.as_ref() {
            if over.key == key {
                return over.tex.id;
            }
        }
        if let Some(over) = self.overflow.take() {
            if over.tex.live {
                self.atlases.borrow_mut().queue.push(Op::Delete { id: over.tex.id });
            }
        }
        let id = self.atlases.borrow_mut().queue.new_id();
        self.overflow = Some(OverflowBlit { key, tex: BlitTex { id, w, h, staged: Some(rgba.to_vec()), live: false } });
        id
    }
}

#[cfg(test)]
mod cache_tests {
    use super::{admit_image_bytes, pin_needs_upload, ImageAdmit, IMG_BUDGET};
    use std::collections::VecDeque;

    #[test]
    fn pin_needs_upload_none_same_and_other_size() {
        assert!(pin_needs_upload(None, 10, 20));
        assert!(!pin_needs_upload(Some((10, 20)), 10, 20));
        assert!(pin_needs_upload(Some((10, 20)), 9, 20));
        assert!(pin_needs_upload(Some((10, 20)), 10, 21));
    }

    #[test]
    fn same_key_thousand_times_is_one_record() {
        let mut order = VecDeque::new();
        let mut total = 0usize;
        let mut inserts = 0;
        for _ in 0..1000 {
            match admit_image_bytes(&mut order, &mut total, 7, 64, IMG_BUDGET) {
                ImageAdmit::Insert { .. } => inserts += 1,
                ImageAdmit::Hit => {}
                ImageAdmit::TooBig => panic!("64 байта меньше бюджета"),
            }
        }
        assert_eq!(inserts, 1);
        assert_eq!(order.len(), 1);
        assert_eq!(total, 64);
    }

    #[test]
    fn thousand_distinct_images_stay_within_budget() {
        let mut order = VecDeque::new();
        let mut total = 0usize;
        // Две такие уже не влезают: кэш обязан вытеснять, а не копить.
        let len = (IMG_BUDGET / 2) + 1;
        for i in 0..1000u64 {
            match admit_image_bytes(&mut order, &mut total, i, len, IMG_BUDGET) {
                ImageAdmit::Insert { .. } => {}
                other => panic!("новая картинка не записана: {other:?}"),
            }
            assert!(total <= IMG_BUDGET, "сумма {total} выше бюджета");
            assert_eq!(order.iter().map(|(_, n)| *n).sum::<usize>(), total);
            assert!(order.len() <= 1, "две картинки по {len} не должны жить вместе");
        }
        assert_eq!(order.len(), 1);
        assert_eq!(total, len);
    }

    #[test]
    fn image_larger_than_budget_is_not_accounted() {
        let mut order = VecDeque::new();
        let mut total = 0usize;
        assert!(matches!(admit_image_bytes(&mut order, &mut total, 1, 32, IMG_BUDGET), ImageAdmit::Insert { .. }));
        assert!(matches!(
            admit_image_bytes(&mut order, &mut total, 2, IMG_BUDGET + 1, IMG_BUDGET),
            ImageAdmit::TooBig
        ));
        assert_eq!(total, 32);
        assert_eq!(order.len(), 1);
        assert!(matches!(admit_image_bytes(&mut order, &mut total, 1, 32, IMG_BUDGET), ImageAdmit::Hit));
        assert_eq!(total, 32);
    }
}
