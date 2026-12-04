//! Canvas: рисование в логических координатах (dp) с масштабом поверх tiny_skia::PixmapMut.
//! Буфер — RGBA, премультиплицированный (ровно то, что ждёт wl_shm Abgr8888).

use crate::geom::{Color, Rect};
use crate::icons::AppIcons;
use crate::text::{self, Align, Fonts, FxBuild, Weight, F_ICON};
use crate::gpubk::GpuState;
use n9_gpu::{Cmd, Rect as GRect, RectPx as GRectPx};
use std::collections::HashMap;
use tiny_skia::{FillRule, Mask, Paint, PathBuilder, Pixmap, PixmapMut, PixmapPaint, Stroke, Transform};

/// Общие ресурсы рисования: шрифты, значки, тени. Живут дольше кадров.
pub struct Gfx {
    pub fonts: Fonts,
    pub app_icons: AppIcons,
    shadows: HashMap<(i32, i32, i32, i32), Pixmap, FxBuild>,
    /// Состояние GPU-пути (атласы, кэш растров); None, пока не включён `enable_gpu`.
    pub(crate) gpu: Option<GpuState>,
    /// CPU-путь: `Fonts::preload_ui` уже звали из первого `warmup_shell_chunk`.
    cpu_ui_preloaded: bool,
}

impl Gfx {
    pub fn new() -> Result<Gfx, String> {
        Ok(Gfx { fonts: Fonts::load()?, app_icons: AppIcons::new(), shadows: HashMap::default(), gpu: None, cpu_ui_preloaded: false })
    }

    /// Как `new`, но дополнительно грузит Noto Sans Light (`Weight::Light`; без него Light рисуется как Regular).
    pub fn new_light() -> Result<Gfx, String> {
        Ok(Gfx { fonts: Fonts::load_opts(true)?, app_icons: AppIcons::new(), shadows: HashMap::default(), gpu: None, cpu_ui_preloaded: false })
    }

    /// Подготовить GPU-путь (атласы n9-gpu с теми же шрифтами, что и CPU-растеризатор).
    pub fn enable_gpu(&mut self) -> Result<(), String> {
        if self.gpu.is_none() {
            self.gpu = Some(GpuState::new(self.fonts.bytes())?);
        }
        Ok(())
    }

    /// Глифы UI и частые значки Material на масштабе оболочки. Иконки приложений — отдельно, порциями.
    pub fn warmup_ui(&mut self, scale: f32) {
        let scale = if scale.is_finite() && scale > 0.0 { scale } else { 2.75 };
        let _ = self.fonts.preload_ui(scale);
        let mut chars = String::new();
        for name in ["search", "close", "volume_up", "volume_off", "brightness_medium"] {
            if let Some(ch) = crate::icons::by_name(name) {
                chars.push(ch);
            }
        }
        for dp in [22.0_f32, 24.0] {
            let px = (dp * scale).round().max(1.0) as u32;
            let _ = self.fonts.preload(crate::text::F_ICON, px, &chars);
            if let Some(gpu) = self.gpu.as_mut() {
                gpu.preload_icon_glyphs(&chars, px);
            }
        }
        if let Some(gpu) = self.gpu.as_mut() {
            gpu.preload_ui_glyphs(scale);
        }
        self.cpu_ui_preloaded = true;
    }

    /// Прогрев порции значков оболочки. Имена — те же строки, что у `Canvas::app_icon`
    /// (у оболочки это путь к файлу, не имя из .desktop). Размер — физические px.
    /// Возвращает, сколько имён среза ещё холодные; 0 на потолке байт значит «хвост не греем».
    pub fn warmup_shell_chunk(&mut self, icon_names: &[String], icon_px: u32, budget: usize) -> usize {
        if !self.cpu_ui_preloaded {
            // Своего scale у Gfx нет. Оболочка зовёт `warmup_ui(eff_scale)` сама;
            // прочие клиенты получают набор на 2.75.
            self.warmup_ui(2.75);
        }
        if let Some(gpu) = self.gpu.as_mut() {
            return gpu.warmup_chunk(icon_names, icon_px, budget);
        }
        self.app_icons.preload_some(icon_names, icon_px, budget)
    }

    /// Можно ли отдавать кадр. С GPU — `GpuState::ready`; без GPU текстур нет, ждать нечего.
    pub fn frame_textures_ready(&self) -> bool {
        match &self.gpu {
            Some(g) => g.ready(),
            None => true,
        }
    }
}

fn gc(c: Color) -> n9_gpu::Color {
    n9_gpu::Color::rgba(c.r, c.g, c.b, c.a)
}

impl Gfx {
    /// Перенос по словам без Canvas (для раскладки и hit-теста вне кадра): ширина `width` в dp при масштабе `scale`.
    pub fn wrap(&mut self, scale: f32, s: &str, st: &TextStyle, width: f32, max_lines: usize) -> Vec<String> {
        let px = (st.size * scale).round().max(1.0) as u32;
        text::wrap(&mut self.fonts, Fonts::idx(st.weight), s, px, width * scale, max_lines)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct IRect {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
}
impl IRect {
    fn isect(self, o: IRect) -> IRect {
        IRect { x0: self.x0.max(o.x0), y0: self.y0.max(o.y0), x1: self.x1.min(o.x1), y1: self.y1.min(o.y1) }
    }
    fn empty(self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }
    fn contains(self, o: IRect) -> bool {
        o.x0 >= self.x0 && o.y0 >= self.y0 && o.x1 <= self.x1 && o.y1 <= self.y1
    }
}

/// Стиль текста: размер в dp.
#[derive(Clone, Copy, Debug)]
pub struct TextStyle {
    pub size: f32,
    pub weight: Weight,
    pub color: Color,
}
impl TextStyle {
    pub const fn new(size: f32, weight: Weight, color: Color) -> Self {
        TextStyle { size, weight, color }
    }
    pub fn regular(size: f32, color: Color) -> Self {
        Self::new(size, Weight::Regular, color)
    }
    pub fn medium(size: f32, color: Color) -> Self {
        Self::new(size, Weight::Medium, color)
    }
    /// Высота строки, dp.
    pub fn line_h(&self) -> f32 {
        (self.size * 1.35).round()
    }
}

pub struct Canvas<'a> {
    /// None -- режим записи команд для GPU (`rec`).
    pm: Option<PixmapMut<'a>>,
    pw: u32,
    ph: u32,
    rec: bool,
    cmds: Vec<Cmd>,
    gfx: &'a mut Gfx,
    pub scale: f32,
    /// Логические размеры.
    pub w: f32,
    pub h: f32,
    clips: Vec<IRect>,
    mask: Option<(IRect, Mask)>,
    /// bbox видимых примитивов этого кадра (физ. px), до слияния.
    damage: Vec<IRect>,
    /// Был `clear`: сам по себе в список не кладётся, но пустой кадр после clear — это весь буфер.
    cleared: bool,
}

/// Предел памяти кэша теней (байт).
const SHADOW_CACHE_MAX_BYTES: usize = 3 << 20;

const KAPPA: f32 = 0.552_284_75;

/// Объединение bbox; пустые (после isect) игнорируются.
fn union_rect(a: Option<IRect>, b: IRect) -> IRect {
    match a {
        _ if b.empty() => a.unwrap_or(b),
        None => b,
        Some(a) if a.empty() => b,
        Some(a) => IRect { x0: a.x0.min(b.x0), y0: a.y0.min(b.y0), x1: a.x1.max(b.x1), y1: a.y1.max(b.y1) },
    }
}

fn div255(x: u32) -> u32 {
    ((x + 128) * 257) >> 16
}

impl<'a> Canvas<'a> {
    /// buf — RGBA, pw*ph*4 байт (например, shm-буфер).
    pub fn new(buf: &'a mut [u8], pw: u32, ph: u32, scale: f32, gfx: &'a mut Gfx) -> Canvas<'a> {
        let pm = PixmapMut::from_bytes(&mut buf[..(pw * ph * 4) as usize], pw, ph).expect("буфер canvas");
        Canvas { pm: Some(pm), pw, ph, rec: false, cmds: Vec::new(), gfx, scale, w: pw as f32 / scale, h: ph as f32 / scale, clips: Vec::new(), mask: None, damage: Vec::new(), cleared: false }
    }

    /// Режим записи: вместо пикселей копятся команды `n9_gpu::Cmd` (физические px). Требует `Gfx::enable_gpu`.
    pub fn new_rec(pw: u32, ph: u32, scale: f32, gfx: &'a mut Gfx) -> Canvas<'a> {
        gfx.gpu.as_mut().expect("Gfx::enable_gpu не вызван").begin_rec();
        Canvas { pm: None, pw, ph, rec: true, cmds: Vec::new(), gfx, scale, w: pw as f32 / scale, h: ph as f32 / scale, clips: Vec::new(), mask: None, damage: Vec::new(), cleared: false }
    }

    /// Забрать записанные команды (режим записи).
    pub fn take_cmds(&mut self) -> Vec<Cmd> {
        std::mem::take(&mut self.cmds)
    }

    /// Забрать повреждения кадра (физ. px, y вниз) и сбросить накопление.
    /// Пустой список — не было ни видимого примитива, ни `clear` («ничего не менялось»).
    /// Соседи слиты, не больше 8 прямоугольников; покрытие >70% — один прямоугольник на весь буфер.
    pub fn take_damage(&mut self) -> Vec<n9_gpu::RectPx> {
        let raw = std::mem::take(&mut self.damage);
        let cleared = self.cleared;
        self.cleared = false;
        self.finish_damage(&raw, cleared)
    }

    /// То же объединение, что у `take_damage`, но без сброса (можно спросить до отпускания canvas).
    pub fn damage_peek(&self) -> Vec<n9_gpu::RectPx> {
        self.finish_damage(&self.damage, self.cleared)
    }

    fn finish_damage(&self, raw: &[IRect], cleared: bool) -> Vec<n9_gpu::RectPx> {
        let rs: Vec<n9_gpu::RectPx> = raw.iter().filter(|r| !r.empty()).map(|r| n9_gpu::RectPx::new(r.x0, r.y0, r.x1 - r.x0, r.y1 - r.y0)).collect();
        let v = n9_gpu::present::coalesce_rects(&rs, self.pw, self.ph);
        // Один clear без примитивов — кадр сброшен (прозрачная шторка закрылась): показать весь буфер.
        // Если примитивы есть, clear в damage не раздуваем: на GPU он и так режется ножницами плана.
        if v.is_empty() && cleared {
            vec![n9_gpu::RectPx::new(0, 0, self.pw as i32, self.ph as i32)]
        } else {
            v
        }
    }

    /// bbox, пересечённый с текущим клипом. Пустое пересечение не пишем.
    fn mark(&mut self, r: IRect) {
        let r = r.isect(self.cur_clip());
        if !r.empty() {
            self.damage.push(r);
        }
    }

    fn mark_px(&mut self, x0: f32, y0: f32, x1: f32, y1: f32) {
        if !x0.is_finite() || !y0.is_finite() || !x1.is_finite() || !y1.is_finite() {
            return;
        }
        let (x0, x1) = if x0 <= x1 { (x0, x1) } else { (x1, x0) };
        let (y0, y1) = if y0 <= y1 { (y0, y1) } else { (y1, y0) };
        self.mark(IRect { x0: x0.floor() as i32, y0: y0.floor() as i32, x1: x1.ceil() as i32, y1: y1.ceil() as i32 });
    }

    fn mark_glyphs(&mut self, gs: &[n9_gpu::text_layout::PlacedGlyph]) {
        // одна запись на строку (объединение чернил), а не по прямоугольнику на глиф: меньше работы у coalesce_rects
        let mut run: Option<IRect> = None;
        for g in gs {
            if g.w == 0 || g.h == 0 {
                continue;
            }
            run = Some(union_rect(run, IRect { x0: g.x, y0: g.y, x1: g.x + g.w as i32, y1: g.y + g.h as i32 }.isect(self.cur_clip())));
        }
        if let Some(r) = run {
            self.mark(r);
        }
    }

    pub fn is_rec(&self) -> bool {
        self.rec
    }

    fn at(&self) -> std::rc::Rc<std::cell::RefCell<n9_gpu::atlas::Atlases>> {
        self.gfx.gpu.as_ref().expect("gpu").atlases.clone()
    }

    fn gr(r: IRect) -> GRect {
        GRect::new(r.x0 as f32, r.y0 as f32, (r.x1 - r.x0) as f32, (r.y1 - r.y0) as f32)
    }

    pub fn size_px(&self) -> (u32, u32) {
        (self.pw, self.ph)
    }
    pub fn bounds(&self) -> Rect {
        Rect::new(0.0, 0.0, self.w, self.h)
    }
    pub fn gfx(&mut self) -> &mut Gfx {
        self.gfx
    }

    fn full(&self) -> IRect {
        IRect { x0: 0, y0: 0, x1: self.pw as i32, y1: self.ph as i32 }
    }
    fn cur_clip(&self) -> IRect {
        self.clips.last().copied().unwrap_or_else(|| self.full())
    }
    fn irect(&self, r: Rect) -> IRect {
        let s = self.scale;
        IRect { x0: (r.x * s).round() as i32, y0: (r.y * s).round() as i32, x1: ((r.x + r.w) * s).round() as i32, y1: ((r.y + r.h) * s).round() as i32 }
    }

    // ---------- клип ----------
    pub fn push_clip(&mut self, r: Rect) {
        let c = self.irect(r).isect(self.cur_clip());
        self.clips.push(c);
        self.mask = None;
        if self.rec {
            self.cmds.push(Cmd::PushClip(GRectPx::new(c.x0, c.y0, (c.x1 - c.x0).max(0), (c.y1 - c.y0).max(0))));
        }
    }
    pub fn pop_clip(&mut self) {
        self.clips.pop();
        self.mask = None;
        if self.rec {
            self.cmds.push(Cmd::PopClip);
        }
    }
    /// Виден ли прямоугольник (пересекает текущий клип). Для отсечения невидимых элементов списка.
    pub fn visible(&self, r: Rect) -> bool {
        let ir = self.irect(r);
        !ir.isect(self.cur_clip()).empty()
    }

    fn ensure_mask(&mut self, bbox: IRect) -> Option<&Mask> {
        if self.rec {
            return None;
        }
        let clip = self.cur_clip();
        if self.clips.is_empty() || clip.contains(bbox) {
            return None;
        }
        if self.mask.as_ref().map(|m| m.0 != clip).unwrap_or(true) {
            let mut m = Mask::new(self.pw, self.ph)?;
            let mut pb = PathBuilder::new();
            pb.push_rect(tiny_skia::Rect::from_ltrb(clip.x0 as f32, clip.y0 as f32, clip.x1.max(clip.x0 + 1) as f32, clip.y1.max(clip.y0 + 1) as f32)?);
            m.fill_path(&pb.finish()?, FillRule::Winding, false, Transform::identity());
            self.mask = Some((clip, m));
        }
        self.mask.as_ref().map(|m| &m.1)
    }

    fn paint(c: Color) -> Paint<'static> {
        let mut p = Paint::default();
        p.set_color(c.to_skia());
        p.anti_alias = true;
        p
    }

    fn fill_path_px(&mut self, path: &tiny_skia::Path, c: Color) {
        if c.a == 0 {
            return;
        }
        let b = path.bounds();
        let bbox = IRect { x0: b.left().floor() as i32 - 1, y0: b.top().floor() as i32 - 1, x1: b.right().ceil() as i32 + 1, y1: b.bottom().ceil() as i32 + 1 };
        if bbox.isect(self.cur_clip()).empty() {
            return;
        }
        self.mark(bbox);
        let paint = Self::paint(c);
        // маска нужна, только если фигура вылезает за клип
        let need = !self.clips.is_empty() && !self.cur_clip().contains(bbox);
        if need {
            let _ = self.ensure_mask(bbox);
            let mask = self.mask.as_ref().map(|m| &m.1);
            self.pm.as_mut().unwrap().fill_path(path, &paint, FillRule::Winding, Transform::identity(), mask);
        } else {
            self.pm.as_mut().unwrap().fill_path(path, &paint, FillRule::Winding, Transform::identity(), None);
        }
    }

    // ---------- примитивы ----------
    pub fn clear(&mut self, c: Color) {
        // clear не кладёт свой прямоугольник: иначе каждый кадр оболочки (clear + сцена) был бы полным.
        // На GPU ножницы clear равны плану. Пустой кадр после clear — весь буфер (см. take_damage).
        self.cleared = true;
        if self.rec {
            self.cmds.push(Cmd::Clear(gc(c)));
            return;
        }
        self.pm.as_mut().unwrap().fill(c.to_skia());
    }

    /// Прямоугольник, привязанный к пикселям (чёткие края).
    pub fn rect(&mut self, r: Rect, c: Color) {
        if c.a == 0 {
            return;
        }
        let ir = self.irect(r).isect(self.cur_clip());
        if ir.empty() {
            return;
        }
        self.damage.push(ir);
        if self.rec {
            self.cmds.push(Cmd::Rect { r: Self::gr(ir), color: gc(c) });
            return;
        }
        let rr = tiny_skia::Rect::from_ltrb(ir.x0 as f32, ir.y0 as f32, ir.x1 as f32, ir.y1 as f32).unwrap();
        let mut p = Self::paint(c);
        p.anti_alias = false;
        self.pm.as_mut().unwrap().fill_rect(rr, &p, Transform::identity(), None);
    }

    fn rrect_path(&self, r: Rect, rad: [f32; 4]) -> Option<tiny_skia::Path> {
        let s = self.scale;
        let (x, y, w, h) = (r.x * s, r.y * s, r.w * s, r.h * s);
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        let m = w.min(h) / 2.0;
        let [tl, tr, br, bl] = rad.map(|v| (v * s).clamp(0.0, m));
        let mut pb = PathBuilder::new();
        pb.move_to(x + tl, y);
        pb.line_to(x + w - tr, y);
        pb.cubic_to(x + w - tr + tr * KAPPA, y, x + w, y + tr - tr * KAPPA, x + w, y + tr);
        pb.line_to(x + w, y + h - br);
        pb.cubic_to(x + w, y + h - br + br * KAPPA, x + w - br + br * KAPPA, y + h, x + w - br, y + h);
        pb.line_to(x + bl, y + h);
        pb.cubic_to(x + bl - bl * KAPPA, y + h, x, y + h - bl + bl * KAPPA, x, y + h - bl);
        pb.line_to(x, y + tl);
        pb.cubic_to(x, y + tl - tl * KAPPA, x + tl - tl * KAPPA, y, x + tl, y);
        pb.close();
        pb.finish()
    }

    /// Скруглённый прямоугольник; radius ≥ min(w,h)/2 даёт пилюлю.
    pub fn rrect(&mut self, r: Rect, radius: f32, c: Color) {
        self.rrect_corners(r, [radius; 4], c)
    }
    /// Скруглены только верхние углы (шторки, нижние листы).
    pub fn rrect_top(&mut self, r: Rect, radius: f32, c: Color) {
        self.rrect_corners(r, [radius, radius, 0.0, 0.0], c)
    }
    /// Углы по часовой от левого верхнего: [tl, tr, br, bl].
    pub fn rrect_corners(&mut self, r: Rect, rad: [f32; 4], c: Color) {
        if self.rec {
            if c.a == 0 {
                return;
            }
            let s = self.scale;
            let (x, y, w, h) = (r.x * s, r.y * s, r.w * s, r.h * s);
            if w <= 0.0 || h <= 0.0 {
                return;
            }
            let m = w.min(h) / 2.0;
            let rad = rad.map(|v| (v * s).clamp(0.0, m));
            // 1 px на сглаживание края
            self.mark_px(x - 1.0, y - 1.0, x + w + 1.0, y + h + 1.0);
            self.cmds.push(Cmd::RRect { r: GRect::new(x, y, w, h), rad, fill: gc(c), stroke: None });
            return;
        }
        if let Some(p) = self.rrect_path(r, rad) {
            self.fill_path_px(&p, c);
        }
    }

    pub fn stroke_rrect(&mut self, r: Rect, radius: f32, width: f32, c: Color) {
        if self.rec {
            let s = self.scale;
            let (x, y, w, h) = (r.x * s, r.y * s, r.w * s, r.h * s);
            if w <= 0.0 || h <= 0.0 {
                return;
            }
            if c.a != 0 && width > 0.0 {
                self.mark_px(x - 1.0, y - 1.0, x + w + 1.0, y + h + 1.0);
            }
            self.cmds.push(Cmd::RRect { r: GRect::new(x, y, w, h), rad: [(radius * s).clamp(0.0, w.min(h) / 2.0); 4], fill: n9_gpu::Color::rgba(0, 0, 0, 0), stroke: Some((width * s, gc(c))) });
            return;
        }
        let h = width / 2.0;
        let Some(p) = self.rrect_path(r.inset(h), [(radius - h).max(0.0); 4]) else { return };
        let b = p.bounds();
        let bbox = IRect { x0: b.left() as i32 - 4, y0: b.top() as i32 - 4, x1: b.right() as i32 + 4, y1: b.bottom() as i32 + 4 };
        if c.a != 0 {
            self.mark(bbox);
        }
        let _ = self.ensure_mask(bbox);
        let mask = self.mask.as_ref().map(|m| &m.1);
        let st = Stroke { width: width * self.scale, ..Default::default() };
        self.pm.as_mut().unwrap().stroke_path(&p, &Self::paint(c), &st, Transform::identity(), mask);
    }

    pub fn circle(&mut self, cx: f32, cy: f32, r: f32, c: Color) {
        let s = self.scale;
        if self.rec {
            if c.a != 0 {
                self.mark_px((cx - r) * s - 1.0, (cy - r) * s - 1.0, (cx + r) * s + 1.0, (cy + r) * s + 1.0);
                self.cmds.push(Cmd::Circle { cx: cx * s, cy: cy * s, r: r * s, color: gc(c) });
            }
            return;
        }
        if let Some(p) = PathBuilder::from_circle(cx * s, cy * s, r * s) {
            self.fill_path_px(&p, c);
        }
    }

    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, c: Color) {
        let s = self.scale;
        if self.rec {
            if c.a != 0 {
                let e = width * s / 2.0 + 1.0;
                self.mark_px(x0.min(x1) * s - e, y0.min(y1) * s - e, x0.max(x1) * s + e, y0.max(y1) * s + e);
            }
            self.cmds.push(Cmd::Line { x0: x0 * s, y0: y0 * s, x1: x1 * s, y1: y1 * s, width: width * s, color: gc(c) });
            return;
        }
        let mut pb = PathBuilder::new();
        pb.move_to(x0 * s, y0 * s);
        pb.line_to(x1 * s, y1 * s);
        let Some(p) = pb.finish() else { return };
        let b = p.bounds();
        let bbox = IRect { x0: b.left() as i32 - 8, y0: b.top() as i32 - 8, x1: b.right() as i32 + 8, y1: b.bottom() as i32 + 8 };
        if c.a != 0 {
            self.mark(bbox);
        }
        let _ = self.ensure_mask(bbox);
        let mask = self.mask.as_ref().map(|m| &m.1);
        let st = Stroke { width: width * s, line_cap: tiny_skia::LineCap::Round, ..Default::default() };
        self.pm.as_mut().unwrap().stroke_path(&p, &Self::paint(c), &st, Transform::identity(), mask);
    }

    /// Дуга окружности (обводка с круглыми концами): от верха по часовой, `a0` и `sweep` -- доли оборота.
    pub fn arc(&mut self, cx: f32, cy: f32, r: f32, width: f32, a0: f32, sweep: f32, c: Color) {
        if sweep <= 0.0 || c.a == 0 {
            return;
        }
        let s = self.scale;
        let n = ((sweep * 120.0) as usize).max(2);
        let pt = |i: usize| {
            let a = (a0 + sweep * i as f32 / n as f32) * std::f32::consts::TAU;
            ((cx + r * a.sin()) * s, (cy - r * a.cos()) * s)
        };
        if self.rec {
            let (mut x_min, mut y_min, mut x_max, mut y_max) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
            for i in 0..=n {
                let (x, y) = pt(i);
                x_min = x_min.min(x);
                y_min = y_min.min(y);
                x_max = x_max.max(x);
                y_max = y_max.max(y);
            }
            let m = width * s + 1.0;
            self.mark_px(x_min - m, y_min - m, x_max + m, y_max + m);
            for i in 0..n {
                let ((x0, y0), (x1, y1)) = (pt(i), pt(i + 1));
                self.cmds.push(Cmd::Line { x0, y0, x1, y1, width: width * s, color: gc(c) });
            }
            return;
        }
        let mut pb = PathBuilder::new();
        for i in 0..=n {
            let (x, y) = pt(i);
            if i == 0 {
                pb.move_to(x, y)
            } else {
                pb.line_to(x, y)
            }
        }
        let Some(p) = pb.finish() else { return };
        let b = p.bounds();
        let m = (width * s) as i32 + 8;
        let bbox = IRect { x0: b.left() as i32 - m, y0: b.top() as i32 - m, x1: b.right() as i32 + m, y1: b.bottom() as i32 + m };
        self.mark(bbox);
        let _ = self.ensure_mask(bbox);
        let mask = self.mask.as_ref().map(|m| &m.1);
        let st = Stroke { width: width * s, line_cap: tiny_skia::LineCap::Round, ..Default::default() };
        self.pm.as_mut().unwrap().stroke_path(&p, &Self::paint(c), &st, Transform::identity(), mask);
    }

    // ---------- растры ----------
    /// Растр в физических пикселях, левый верх в (x, y) dp.
    pub fn blit(&mut self, img: &Pixmap, x: f32, y: f32, alpha: f32) {
        let (px, py) = ((x * self.scale).round() as i32, (y * self.scale).round() as i32);
        let bbox = IRect { x0: px, y0: py, x1: px + img.width() as i32, y1: py + img.height() as i32 };
        if bbox.isect(self.cur_clip()).empty() {
            return;
        }
        if alpha > 0.0 {
            self.mark(bbox);
        }
        if self.rec {
            let id = self.gfx.gpu.as_mut().unwrap().image(img.data(), img.width(), img.height());
            self.cmds.push(Cmd::Image { tex: id.key(), dst: Self::gr(bbox), uv: [0.0, 0.0, 1.0, 1.0], alpha, tint: n9_gpu::Color::rgba(255, 255, 255, 255) });
            return;
        }
        let _ = self.ensure_mask(bbox);
        let mask = self.mask.as_ref().map(|m| &m.1);
        let paint = PixmapPaint { opacity: alpha, ..Default::default() };
        self.pm.as_mut().unwrap().draw_pixmap(px, py, img.as_ref(), &paint, Transform::identity(), mask);
    }

    /// Крупный растр, который живёт в видеопамяти под ключом `key` (обои): в режиме записи грузится один раз,
    /// не хэшируется на каждом кадре и не сбрасывается бюджетом `blit`. На CPU -- обычный `blit`.
    pub fn blit_pinned(&mut self, key: u64, img: &Pixmap, x: f32, y: f32) {
        if !self.rec {
            return self.blit(img, x, y, 1.0);
        }
        let (px, py) = ((x * self.scale).round() as i32, (y * self.scale).round() as i32);
        let id = self.gfx.gpu.as_mut().unwrap().pinned(key, img.data(), img.width(), img.height());
        let bbox = IRect { x0: px, y0: py, x1: px + img.width() as i32, y1: py + img.height() as i32 };
        if !bbox.isect(self.cur_clip()).empty() {
            self.mark(bbox);
            self.cmds.push(Cmd::Image { tex: id.key(), dst: Self::gr(bbox), uv: [0.0, 0.0, 1.0, 1.0], alpha: 1.0, tint: n9_gpu::Color::rgba(255, 255, 255, 255) });
        }
    }

    /// Лежит ли растр `key` уже в видеопамяти (только режим записи): тогда CPU-копию можно не держать и рисовать `blit_pinned_ready`.
    pub fn pinned_ready(&self, key: u64) -> bool {
        self.rec && self.gfx.gpu.as_ref().map(|g| g.pinned_size(key).is_some()).unwrap_or(false)
    }

    /// Нарисовать уже загруженный `blit_pinned` растр без пикселей (после `pinned_ready`).
    pub fn blit_pinned_ready(&mut self, key: u64, x: f32, y: f32) {
        let Some((id, w, h)) = self.gfx.gpu.as_ref().and_then(|g| g.pinned_size(key)) else { return };
        let (px, py) = ((x * self.scale).round() as i32, (y * self.scale).round() as i32);
        let bbox = IRect { x0: px, y0: py, x1: px + w as i32, y1: py + h as i32 };
        if self.rec && !bbox.isect(self.cur_clip()).empty() {
            self.mark(bbox);
            self.cmds.push(Cmd::Image { tex: id.key(), dst: Self::gr(bbox), uv: [0.0, 0.0, 1.0, 1.0], alpha: 1.0, tint: n9_gpu::Color::rgba(255, 255, 255, 255) });
        }
    }

    /// Выгрузить растр `key` из видеопамяти.
    pub fn unpin(&mut self, key: u64) {
        if let Some(g) = self.gfx.gpu.as_mut() {
            g.unpin(key);
        }
    }

    // ---------- тени ----------
    /// Мягкая тень под скруглённым прямоугольником. elevation в dp (1..12): больше — шире и ниже.
    /// Растры теней кэшируются по размеру.
    pub fn shadow(&mut self, r: Rect, radius: f32, elevation: f32) {
        let s = self.scale;
        let blur = ((elevation * 1.5 * s).round() as i32).max(2);
        let pad = blur * 2;
        let (w, h) = ((r.w * s).round() as i32, (r.h * s).round() as i32);
        if w <= 0 || h <= 0 {
            return;
        }
        if self.rec {
            let ir = IRect { x0: (r.x * s).round() as i32 - pad, y0: (r.y * s).round() as i32 - pad, x1: (r.x * s).round() as i32 + w + pad, y1: (r.y * s).round() as i32 + h + pad + (elevation * 0.5 * s).ceil() as i32 };
            if ir.isect(self.cur_clip()).empty() {
                return;
            }
            self.mark(ir);
            let base = GRect::new((r.x * s).round(), (r.y * s).round(), w as f32, h as f32);
            self.cmds.push(Cmd::shadow_dp(base, radius, elevation, s));
            return;
        }
        let rad = (radius * s).round() as i32;
        let key = (w, h, rad, blur);
        if !self.gfx.shadows.contains_key(&key) {
            if let Some(p) = make_shadow(w, h, rad as f32, blur, pad) {
                // лимит памяти кэша теней: при превышении сбрасываем целиком
                let used: usize = self.gfx.shadows.values().map(|p| p.data().len()).sum();
                if self.gfx.shadows.len() >= 24 || used + p.data().len() > SHADOW_CACHE_MAX_BYTES {
                    self.gfx.shadows.clear();
                }
                self.gfx.shadows.insert(key, p);
            }
        }
        let dy = elevation * 0.5;
        let Some(img) = self.gfx.shadows.get(&key) else { return };
        let (px, py) = ((r.x * s).round() as i32 - pad, ((r.y + dy) * s).round() as i32 - pad);
        let bbox = IRect { x0: px, y0: py, x1: px + img.width() as i32, y1: py + img.height() as i32 };
        if bbox.isect(self.cur_clip()).empty() {
            return;
        }
        self.mark(bbox);
        // маска может потребоваться; берём копию ссылки через временный перенос
        let img = self.gfx.shadows.remove(&key).unwrap();
        let _ = self.ensure_mask(bbox);
        let mask = self.mask.as_ref().map(|m| &m.1);
        let paint = PixmapPaint { opacity: (0.18 + elevation * 0.02).min(0.5), ..Default::default() };
        self.pm.as_mut().unwrap().draw_pixmap(px, py, img.as_ref(), &paint, Transform::identity(), mask);
        self.gfx.shadows.insert(key, img);
    }

    // ---------- значки ----------
    /// Значок Material (символ из `icons::names`), по центру (cx, cy), размер size dp (обычно 24).
    pub fn icon(&mut self, ch: char, cx: f32, cy: f32, size: f32, color: Color) {
        let px = (size * self.scale).round().max(1.0) as u32;
        if self.rec {
            let at = self.at();
            let mut out = Vec::new();
            at.borrow_mut().layout_icon(ch, cx * self.scale, cy * self.scale, px, &mut out);
            if color.a != 0 {
                self.mark_glyphs(&out);
            }
            self.cmds.extend(n9_gpu::atlas::Atlases::glyph_cmds(&out, gc(color)));
            return;
        }
        let (m_w, m_h, xmin, ymin) = {
            let g = self.gfx.fonts.glyph(F_ICON, ch, px);
            (g.m.width as f32, g.m.height as f32, g.m.xmin as f32, g.m.ymin as f32)
        };
        let ascent = self.gfx.fonts.ascent(F_ICON, px);
        let x = cx * self.scale - m_w / 2.0 - xmin;
        let base = cy * self.scale + m_h / 2.0 + ymin; // базовая линия
        let _ = ascent;
        let mut b = [0u8; 4];
        self.glyph_run(F_ICON, ch.encode_utf8(&mut b), px, x, base, color);
    }

    /// Значок приложения из темы (svg/png) в квадрате size dp с левым верхом (x, y). Если не найден — плашка с буквой.
    pub fn app_icon(&mut self, name: &str, x: f32, y: f32, size: f32) {
        self.app_icon_a(name, x, y, size, 1.0)
    }

    /// То же, но с прозрачностью `alpha` (0..1).
    pub fn app_icon_a(&mut self, name: &str, x: f32, y: f32, size: f32, alpha: f32) {
        let px = (size * self.scale).round().max(1.0) as u32;
        let rec_cmd = if self.rec {
            let at = self.at();
            let c = at.borrow_mut().app_icon_cmd(name, (x * self.scale).round() as i32, (y * self.scale).round() as i32, px, alpha);
            c
        } else {
            None
        };
        if let Some(c) = rec_cmd {
            if alpha > 0.0 {
                let x0 = (x * self.scale).round() as i32;
                let y0 = (y * self.scale).round() as i32;
                self.mark(IRect { x0, y0, x1: x0 + px as i32, y1: y0 + px as i32 });
            }
            self.cmds.push(c);
        } else if !self.rec && self.gfx.app_icons.get(name, px).is_some() {
            // без копии растра: кэш на время blit временно забираем у Gfx (перемещение, без аллокаций)
            let mut icons = std::mem::take(&mut self.gfx.app_icons);
            if let Some(img) = icons.get(name, px) {
                self.blit(img, x, y, alpha);
            }
            self.gfx.app_icons = icons;
        } else {
            let r = Rect::new(x, y, size, size);
            self.rrect(r, size * 0.28, crate::theme::SECONDARY_CONTAINER);
            let l = name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
            let st = TextStyle::medium(size * 0.5, crate::theme::ON_SECONDARY_CONTAINER);
            self.text_in(r, &l, &st, Align::Center);
        }
    }

    // ---------- текст ----------
    fn glyph_run(&mut self, font: u8, s: &str, px: u32, x: f32, base: f32, color: Color) {
        if self.rec {
            let at = self.at();
            let mut out = Vec::new();
            at.borrow_mut().layout_run(font, s, px, x, base, n9_gpu::text_layout::SubpixelMode::Snap, &mut out);
            if color.a != 0 {
                self.mark_glyphs(&out);
            }
            self.cmds.extend(n9_gpu::atlas::Atlases::glyph_cmds(&out, gc(color)));
            return;
        }
        let clip = self.cur_clip();
        let bw = self.pw as i32;
        let mut pen = x;
        let mut run: Option<IRect> = None;
        // `data` держит только borrow буфера, поля damage/gfx независимы: bbox пишем сразу, без временного Vec.
        {
            let data = self.pm.as_mut().unwrap().data_mut();
            for ch in s.chars() {
                let g = self.gfx.fonts.glyph(font, ch, px);
                let gx = pen.round() as i32 + g.m.xmin;
                let gy = (base - (g.m.height as i32 + g.m.ymin) as f32).round() as i32;
                pen += g.m.advance_width;
                let (gw, gh) = (g.m.width as i32, g.m.height as i32);
                if gw == 0 || gh == 0 {
                    continue;
                }
                if color.a != 0 {
                    let b = IRect { x0: gx, y0: gy, x1: gx + gw, y1: gy + gh }.isect(clip);
                    if !b.empty() {
                        run = Some(union_rect(run, b));
                    }
                }
                let (x0, x1) = (gx.max(clip.x0), (gx + gw).min(clip.x1));
                let (y0, y1) = (gy.max(clip.y0), (gy + gh).min(clip.y1));
                if x0 >= x1 || y0 >= y1 {
                    continue;
                }
                for yy in y0..y1 {
                    let row = ((yy - gy) * gw) as usize;
                    let mut di = ((yy * bw + x0) * 4) as usize;
                    for xx in x0..x1 {
                        let cov = g.bmp[row + (xx - gx) as usize] as u32;
                        if cov != 0 {
                            let a = if color.a == 255 { cov } else { div255(cov * color.a as u32) };
                            if a == 255 {
                                data[di] = color.r;
                                data[di + 1] = color.g;
                                data[di + 2] = color.b;
                                data[di + 3] = 255;
                            } else if a != 0 {
                                let ia = 255 - a;
                                data[di] = (div255(color.r as u32 * a) + div255(data[di] as u32 * ia)) as u8;
                                data[di + 1] = (div255(color.g as u32 * a) + div255(data[di + 1] as u32 * ia)) as u8;
                                data[di + 2] = (div255(color.b as u32 * a) + div255(data[di + 2] as u32 * ia)) as u8;
                                data[di + 3] = (a + div255(data[di + 3] as u32 * ia)) as u8;
                            }
                        }
                        di += 4;
                    }
                }
            }
        }
        if let Some(r) = run {
            self.damage.push(r);
        }
    }

    fn px_of(&self, size: f32) -> u32 {
        (size * self.scale).round().max(1.0) as u32
    }

    /// Ширина строки, dp.
    pub fn measure(&mut self, s: &str, st: &TextStyle) -> f32 {
        let px = self.px_of(st.size);
        self.gfx.fonts.width(Fonts::idx(st.weight), s, px) / self.scale
    }

    /// Строка одной линией; (x, y) — левый верх строки (высота st.line_h()). Возвращает ширину, dp.
    pub fn text(&mut self, x: f32, y: f32, s: &str, st: &TextStyle) -> f32 {
        let px = self.px_of(st.size);
        let font = Fonts::idx(st.weight);
        let asc = self.gfx.fonts.ascent(font, px);
        let desc = self.gfx.fonts.descent(font, px);
        let lh = st.line_h() * self.scale;
        let base = y * self.scale + (lh - (asc - desc)) / 2.0 + asc;
        self.glyph_run(font, s, px, x * self.scale, base.round(), st.color);
        self.gfx.fonts.width(font, s, px) / self.scale
    }

    /// Строка по базовой линии `base` (dp, от верха холста); `x` -- левый край. Возвращает ширину, dp.
    pub fn text_base(&mut self, x: f32, base: f32, s: &str, st: &TextStyle) -> f32 {
        let px = self.px_of(st.size);
        let font = Fonts::idx(st.weight);
        self.glyph_run(font, s, px, x * self.scale, (base * self.scale).round(), st.color);
        self.gfx.fonts.width(font, s, px) / self.scale
    }

    /// Строка, у которой `top` -- верх по метрике шрифта (базовая линия = top + ascent), `x` -- левый край.
    pub fn text_top(&mut self, x: f32, top: f32, s: &str, st: &TextStyle) -> f32 {
        let px = self.px_of(st.size);
        let asc = self.gfx.fonts.ascent(Fonts::idx(st.weight), px) / self.scale;
        self.text_base(x, top + asc, s, st)
    }

    /// То же, но строка центрируется по горизонтали вокруг `cx`.
    pub fn text_base_centered(&mut self, cx: f32, base: f32, s: &str, st: &TextStyle) -> f32 {
        let w = self.measure(s, st);
        self.text_base(cx - w / 2.0, base, s, st)
    }

    /// Высота цифр шрифта st (физические px) -- для вертикального центрирования по цифрам.
    pub fn digit_height_px(&mut self, st: &TextStyle) -> f32 {
        let px = self.px_of(st.size);
        self.gfx.fonts.glyph(Fonts::idx(st.weight), '0', px).m.height as f32
    }

    /// Строка в прямоугольнике: выравнивание по горизонтали, по вертикали — по центру, многоточие при нехватке места.
    pub fn text_in(&mut self, r: Rect, s: &str, st: &TextStyle, al: Align) {
        let px = self.px_of(st.size);
        let font = Fonts::idx(st.weight);
        let owned;
        let mut s = s;
        let mut w = self.gfx.fonts.width(font, s, px);
        if w > r.w * self.scale {
            owned = text::ellipsize(&mut self.gfx.fonts, font, s, px, r.w * self.scale, false);
            s = &owned;
            w = self.gfx.fonts.width(font, s, px);
        }
        let w = w / self.scale;
        let x = match al {
            Align::Left => r.x,
            Align::Center => r.x + (r.w - w) / 2.0,
            Align::Right => r.right() - w,
        };
        let y = r.y + (r.h - st.line_h()) / 2.0;
        self.text(x, y, s, st);
    }

    /// Перенос по словам в ширину r.w; рисует до max_lines строк (0 — без предела), последняя с «…».
    /// Возвращает занятую высоту, dp.
    pub fn text_wrapped(&mut self, r: Rect, s: &str, st: &TextStyle, al: Align, max_lines: usize) -> f32 {
        let lines = self.wrap(s, st, r.w, max_lines);
        let lh = st.line_h();
        for (i, l) in lines.iter().enumerate() {
            let w = self.measure(l, st);
            let x = match al {
                Align::Left => r.x,
                Align::Center => r.x + (r.w - w) / 2.0,
                Align::Right => r.right() - w,
            };
            self.text(x, r.y + i as f32 * lh, l, st);
        }
        lines.len() as f32 * lh
    }

    /// Только разбить на строки (для расчёта высоты).
    pub fn wrap(&mut self, s: &str, st: &TextStyle, width: f32, max_lines: usize) -> Vec<String> {
        let px = self.px_of(st.size);
        text::wrap(&mut self.gfx.fonts, Fonts::idx(st.weight), s, px, width * self.scale, max_lines)
    }

    /// Уместить текст в ширину `width` dp на `max_lines` строк: кегли `sizes_dp` по убыванию, перенос только по пробелам,
    /// иначе «…». Возвращает (кегль dp, строки, обрезано ли).
    pub fn fit_box(&mut self, s: &str, st: &TextStyle, sizes_dp: &[f32], width: f32, max_lines: usize) -> (f32, Vec<String>, bool) {
        let pxs: Vec<u32> = sizes_dp.iter().map(|&d| self.px_of(d)).collect();
        let r = text::fit_box(&mut self.gfx.fonts, Fonts::idx(st.weight), s, &pxs, width * self.scale, max_lines);
        let i = pxs.iter().position(|&p| p == r.px).unwrap_or(0);
        (sizes_dp.get(i).copied().unwrap_or(st.size), r.lines, r.clipped)
    }

    pub fn ellipsize(&mut self, s: &str, st: &TextStyle, width: f32) -> String {
        let px = self.px_of(st.size);
        text::ellipsize(&mut self.gfx.fonts, Fonts::idx(st.weight), s, px, width * self.scale, false)
    }

    /// Прямые байты буфера (для тестов/дампа).
    pub fn data(&self) -> &[u8] {
        self.pm.as_ref().map(|p| p.as_ref().data()).unwrap_or(&[])
    }
}

/// Размытая тень: чёрный скруглённый прямоугольник + три прохода box blur по альфе.
fn make_shadow(w: i32, h: i32, rad: f32, blur: i32, pad: i32) -> Option<Pixmap> {
    let (pw, ph) = ((w + 2 * pad) as u32, (h + 2 * pad) as u32);
    let mut pm = Pixmap::new(pw, ph)?;
    let mut pb = PathBuilder::new();
    let (x, y, fw, fh) = (pad as f32, pad as f32, w as f32, h as f32);
    let m = rad.min(fw.min(fh) / 2.0);
    pb.move_to(x + m, y);
    pb.line_to(x + fw - m, y);
    pb.cubic_to(x + fw - m + m * KAPPA, y, x + fw, y + m - m * KAPPA, x + fw, y + m);
    pb.line_to(x + fw, y + fh - m);
    pb.cubic_to(x + fw, y + fh - m + m * KAPPA, x + fw - m + m * KAPPA, y + fh, x + fw - m, y + fh);
    pb.line_to(x + m, y + fh);
    pb.cubic_to(x + m - m * KAPPA, y + fh, x, y + fh - m + m * KAPPA, x, y + fh - m);
    pb.line_to(x, y + m);
    pb.cubic_to(x, y + m - m * KAPPA, x + m - m * KAPPA, y, x + m, y);
    pb.close();
    let p = pb.finish()?;
    let mut paint = Paint::default();
    paint.set_color_rgba8(0, 0, 0, 255);
    pm.fill_path(&p, &paint, FillRule::Winding, Transform::identity(), None);
    // работаем только с альфой (RGB остаётся 0)
    let data = pm.data_mut();
    let (pw, ph) = (pw as usize, ph as usize);
    let mut a: Vec<u8> = data.chunks_exact(4).map(|p| p[3]).collect();
    let mut tmp = vec![0u8; a.len()];
    let r = (blur / 2).max(1) as usize;
    for _ in 0..3 {
        box_blur_h(&a, &mut tmp, pw, ph, r);
        box_blur_v(&tmp, &mut a, pw, ph, r);
    }
    for (p, v) in data.chunks_exact_mut(4).zip(a) {
        p[3] = v;
    }
    Some(pm)
}

fn box_blur_h(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize) {
    let d = (2 * r + 1) as u32;
    for y in 0..h {
        let row = &src[y * w..(y + 1) * w];
        let out = &mut dst[y * w..(y + 1) * w];
        let mut sum: u32 = 0;
        for i in 0..=r.min(w - 1) {
            sum += row[i] as u32;
        }
        for x in 0..w {
            out[x] = (sum / d) as u8;
            let add = x + r + 1;
            if add < w {
                sum += row[add] as u32;
            }
            if x >= r {
                sum -= row[x - r] as u32;
            }
        }
    }
}

fn box_blur_v(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize) {
    let d = (2 * r + 1) as u32;
    for x in 0..w {
        let mut sum: u32 = 0;
        for i in 0..=r.min(h - 1) {
            sum += src[i * w + x] as u32;
        }
        for y in 0..h {
            dst[y * w + x] = (sum / d) as u8;
            let add = y + r + 1;
            if add < h {
                sum += src[add * w + x] as u32;
            }
            if y >= r {
                sum -= src[(y - r) * w + x] as u32;
            }
        }
    }
}

#[cfg(test)]
mod damage_tests {
    use super::*;

    /// peek совпадает с take, повторный take пуст.
    fn take(pw: u32, ph: u32, draw: impl FnOnce(&mut Canvas)) -> Vec<n9_gpu::RectPx> {
        let mut g = Gfx::new().expect("шрифты");
        let mut buf = vec![0u8; (pw * ph * 4) as usize];
        let mut c = Canvas::new(&mut buf, pw, ph, 1.0, &mut g);
        draw(&mut c);
        let peek = c.damage_peek();
        let got = c.take_damage();
        assert_eq!(peek, got);
        assert!(c.take_damage().is_empty());
        assert!(c.damage_peek().is_empty());
        got
    }

    #[test]
    fn nothing_drawn_is_empty() {
        assert!(take(100, 100, |_| {}).is_empty());
    }

    #[test]
    fn transparent_rect_is_not_damage() {
        let d = take(100, 100, |c| c.rect(Rect::new(1.0, 2.0, 10.0, 8.0), Color::TRANSPARENT));
        assert!(d.is_empty());
    }

    #[test]
    fn clip_intersection_only() {
        let d = take(100, 100, |c| {
            c.push_clip(Rect::new(0.0, 0.0, 10.0, 10.0));
            c.rect(Rect::new(20.0, 20.0, 5.0, 5.0), Color::WHITE);
            assert!(c.damage_peek().is_empty());
            c.rect(Rect::new(5.0, 5.0, 20.0, 4.0), Color::WHITE);
        });
        assert_eq!(d, vec![n9_gpu::RectPx::new(5, 5, 5, 4)]);
    }

    #[test]
    fn neighbors_merge() {
        let d = take(100, 100, |c| {
            c.rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::WHITE);
            c.rect(Rect::new(10.0, 0.0, 10.0, 10.0), Color::BLACK);
        });
        assert_eq!(d, vec![n9_gpu::RectPx::new(0, 0, 20, 10)]);
    }

    #[test]
    fn clear_only_is_full_buffer() {
        let d = take(100, 100, |c| c.clear(Color::TRANSPARENT));
        assert_eq!(d, vec![n9_gpu::RectPx::new(0, 0, 100, 100)]);
    }

    #[test]
    fn clear_plus_small_rect_is_only_the_rect() {
        let d = take(100, 100, |c| {
            c.clear(Color::BLACK);
            c.rect(Rect::new(4.0, 6.0, 3.0, 5.0), Color::WHITE);
        });
        assert_eq!(d, vec![n9_gpu::RectPx::new(4, 6, 3, 5)]);
    }

    #[test]
    fn coverage_threshold() {
        let stay = take(100, 100, |c| c.rect(Rect::new(0.0, 0.0, 70.0, 100.0), Color::WHITE));
        assert_eq!(stay, vec![n9_gpu::RectPx::new(0, 0, 70, 100)]);
        let full = take(100, 100, |c| c.rect(Rect::new(0.0, 0.0, 71.0, 100.0), Color::WHITE));
        assert_eq!(full, vec![n9_gpu::RectPx::new(0, 0, 100, 100)]);
    }

    #[test]
    fn rrect_bbox_is_padded_and_transparent_is_skipped() {
        let d = take(80, 80, |c| {
            c.rrect(Rect::new(10.0, 12.0, 20.0, 16.0), 4.0, Color::TRANSPARENT);
            assert!(c.damage_peek().is_empty());
            c.rrect(Rect::new(10.0, 12.0, 20.0, 16.0), 4.0, Color::WHITE);
        });
        assert_eq!(d.len(), 1, "{d:?}");
        let r = d[0];
        assert!(r.x <= 10 && r.y <= 12 && r.right() >= 30 && r.bottom() >= 28, "{r:?}");
        assert!(r.x >= 8 && r.y >= 10 && r.right() <= 32 && r.bottom() <= 30, "{r:?}");
    }

    #[test]
    fn glyph_run_damage_stays_local() {
        let d = take(100, 100, |c| {
            let st = TextStyle::regular(16.0, Color::WHITE);
            c.text(4.0, 8.0, "Hi", &st);
        });
        assert!(!d.is_empty(), "у «Hi» должен быть bbox");
        let area: u64 = d.iter().map(|r| r.w.max(0) as u64 * r.h.max(0) as u64).sum();
        assert!(area > 0 && area * 5 < 100 * 100, "area {area} d {d:?}");
        for r in &d {
            assert!(r.x >= 0 && r.y >= 0 && r.right() <= 100 && r.bottom() <= 100, "{r:?}");
        }
    }

    #[test]
    fn text_run_is_one_damage_rect_covering_all_glyphs() {
        let d = take(400, 100, |c| {
            let st = TextStyle::regular(16.0, Color::WHITE);
            c.text(4.0, 8.0, "Hello wide world, many glyphs", &st);
        });
        assert_eq!(d.len(), 1, "{d:?}");
        assert!(d[0].x <= 5 && d[0].right() > 150, "{:?}", d[0]);
    }

    #[test]
    fn union_rect_ignores_empty() {
        let a = IRect { x0: 1, y0: 1, x1: 5, y1: 5 };
        let e = IRect { x0: 9, y0: 9, x1: 9, y1: 9 };
        assert_eq!(union_rect(Some(a), e), a);
        assert_eq!(union_rect(None, a), a);
        assert_eq!(union_rect(Some(e), a), a);
        assert_eq!(union_rect(Some(a), IRect { x0: 4, y0: 0, x1: 8, y1: 3 }), IRect { x0: 1, y0: 0, x1: 8, y1: 5 });
    }

    #[test]
    fn app_icon_cpu_draws_and_keeps_cache() {
        let d = std::env::temp_dir().join(format!("n9-cv-icon-{}.svg", std::process::id()));
        std::fs::write(&d, r##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="#ff0000"/></svg>"##).unwrap();
        let name = d.to_string_lossy().into_owned();
        let mut g = Gfx::new().expect("шрифты");
        let mut buf = vec![0u8; 64 * 64 * 4];
        for _ in 0..2 {
            let mut c = Canvas::new(&mut buf, 64, 64, 1.0, &mut g);
            c.app_icon(&name, 4.0, 4.0, 16.0);
        }
        assert_eq!(&buf[(8 * 64 + 8) * 4..(8 * 64 + 8) * 4 + 4], &[255, 0, 0, 255]);
        assert_eq!(g.app_icons.dirs.len(), 4, "кэш и каталоги вернулись на место");
    }

    #[test]
    fn cpu_path_reports_textures_ready() {
        let g = Gfx::new().expect("шрифты");
        assert!(g.frame_textures_ready());
    }
}
