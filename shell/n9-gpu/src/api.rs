//! Публичный контракт n9-gpu. СТАБИЛЕН: агенты P (ctx/present), T (atlas), I (интеграция) опираются на него.
//!
//! Соглашения:
//! * ВСЕ координаты команд -- в ФИЗИЧЕСКИХ пикселях буфера, начало (0,0) слева сверху, y вниз.
//!   Перевод dp -> px (умножение на масштаб, округление для `Rect`/клипа/глифов как в CPU-Canvas) делает вызывающий (агент I).
//! * Цвета -- как в n9-gfx: RGBA8, НЕ премультиплицированные. Внутри всё смешивается в premultiplied alpha
//!   (glBlendFunc(ONE, ONE_MINUS_SRC_ALPHA)); буфер получается premultiplied, как ждёт wl_shm/композитор.
//! * Порядок команд = порядок рисования. Смена текстуры, клипа или blend = граница батча.

use std::rc::Rc;

/// Цвет RGBA8, не премультиплицированный.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}
impl Color {
    pub const TRANSPARENT: Color = Color { r: 0, g: 0, b: 0, a: 0 };
    pub const WHITE: Color = Color { r: 255, g: 255, b: 255, a: 255 };
    pub const BLACK: Color = Color { r: 0, g: 0, b: 0, a: 255 };
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
        Color { r, g, b, a }
    }
    pub const fn hex(v: u32) -> Color {
        Color { r: (v >> 16) as u8, g: (v >> 8) as u8, b: v as u8, a: 255 }
    }
}

/// Прямоугольник в float-пикселях (x, y, ширина, высота).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}
impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }
}

/// Целочисленный прямоугольник в пикселях (клип, damage). x,y -- левый верх.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct RectPx {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}
impl RectPx {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> RectPx {
        RectPx { x, y, w, h }
    }
    pub fn right(&self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
    pub fn intersect(&self, o: &RectPx) -> RectPx {
        let x0 = self.x.max(o.x);
        let y0 = self.y.max(o.y);
        let x1 = self.right().min(o.right());
        let y1 = self.bottom().min(o.bottom());
        RectPx { x: x0, y: y0, w: (x1 - x0).max(0), h: (y1 - y0).max(0) }
    }
}

/// Непрозрачный ключ текстуры (глиф-страница атласа, иконка, картинка). Смысл придаёт `TextureSource`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TexKey(pub u64);

/// Формат текстуры.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TexFormat {
    /// RGBA8, премультиплицированный (иконки). Цвет берётся из текстуры.
    Rgba8Premul,
    /// R8 покрытие (глифы): цвет задаётся командой, альфа = покрытие * color.a.
    R8,
}

/// Что вернул источник текстур для ключа: GL-объект уже в нашем контексте.
#[derive(Clone, Copy, Debug)]
pub struct TexBinding {
    pub tex: glow::Texture,
    pub format: TexFormat,
    /// Размер текстуры в текселях (для справки/нормализации uv вызывающим).
    pub w: u32,
    pub h: u32,
}

/// Стык с атласом (агент T) и любым хранилищем текстур. Вызывается из `Gpu::render` на потоке GL-контекста.
pub trait TextureSource {
    /// Вернуть текстуру для ключа (загрузить/обновить при необходимости, gl -- текущий контекст).
    /// None -- ключ неизвестен/вытеснен: команда молча пропускается.
    fn bind(&mut self, gl: &glow::Context, key: TexKey) -> Option<TexBinding>;
    /// Вызывается в начале render (T может сбрасывать кадровые метки LRU).
    fn begin_frame(&mut self, _gl: &glow::Context) {}
    /// Вызывается в конце render (T может вытеснять страницы).
    fn end_frame(&mut self, _gl: &glow::Context) {}
    /// Страницы этого кадра уже в GL. false — `bind` может вернуть None, пока не вызван `flush_uploads`.
    fn ready(&self) -> bool {
        true
    }
    /// Залить отложенные текстуры (глифы/иконки) в текущий контекст.
    /// `Gpu::render` зовёт это после разбора команд и до draw.
    /// Если `ready` ещё false — ещё и до сборки квадов.
    /// По умолчанию пусто: старые реализации льют внутри `bind` / `begin_frame`.
    /// Обёртка `SharedAtlases` должна пробросить метод внутрь, иначе останется пустая заливка.
    fn flush_uploads(&mut self, _gl: &glow::Context) {}
}

/// Один квад текстуры (глиф или часть картинки): dst в пикселях, uv = [u0, v0, u1, v1] в 0..1
/// (v0 -- верх картинки, т.е. первая строка загруженных данных).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TexQuad {
    pub dst: Rect,
    pub uv: [f32; 4],
}

/// Команда рисования.
#[derive(Clone, Debug)]
pub enum Cmd {
    /// Залить весь clip-прямоугольник (без смешивания, замена). Обычно первая команда кадра.
    Clear(Color),
    /// Чёткий прямоугольник по пикселям (без сглаживания, как Canvas::rect). `r` -- целые координаты.
    Rect { r: Rect, color: Color },
    /// Скруглённый прямоугольник. rad = [tl, tr, br, bl] в пикселях (зажимаются до min(w,h)/2).
    /// fill -- заливка (a=0 -- нет). stroke = (ширина, цвет): обводка ВНУТРИ r (как Canvas::stroke_rrect).
    RRect { r: Rect, rad: [f32; 4], fill: Color, stroke: Option<(f32, Color)> },
    /// Круг: центр, радиус.
    Circle { cx: f32, cy: f32, r: f32, color: Color },
    /// Линия-капсула с круглыми концами, width -- толщина.
    Line { x0: f32, y0: f32, x1: f32, y1: f32, width: f32, color: Color },
    /// Мягкая тень (чёрная) под rrect: аналитический гаусс по SDF.
    /// `blur` -- как в CPU: round(elev*1.5*scale) px (sigma = blur/2), `dy` -- сдвиг вниз в px, `alpha` -- 0..1.
    /// Рисуется только тень (сам прямоугольник не вырезается).
    Shadow { r: Rect, rad: f32, blur: f32, dy: f32, alpha: f32 },
    /// Глифы R8-атласа одним цветом. Все квады из текстуры `tex`.
    Glyphs { tex: TexKey, quads: Vec<TexQuad>, color: Color },
    /// Текстурный квад: RGBA-премульт. текстура (иконка) или R8 (тогда tint обязателен смысл -- см. `tint`).
    /// alpha -- общая непрозрачность. tint: для R8 цвет; для RGBA игнорируется.
    Image { tex: TexKey, dst: Rect, uv: [f32; 4], alpha: f32, tint: Color },
    /// Клип (пересекается с текущим); реализуется scissor.
    PushClip(RectPx),
    PopClip,
}

impl Cmd {
    /// Тень в стиле CPU Canvas::shadow. `scale` -- физ. пикселей на dp; r -- уже в пикселях;
    /// radius_dp и elevation_dp -- в dp (как в Canvas::shadow).
    pub fn shadow_dp(r: Rect, radius_dp: f32, elevation_dp: f32, scale: f32) -> Cmd {
        let blur = ((elevation_dp * 1.5 * scale).round()).max(2.0);
        Cmd::Shadow {
            r,
            rad: (radius_dp * scale).round(),
            blur,
            dy: elevation_dp * 0.5 * scale,
            alpha: (0.18 + elevation_dp * 0.02).min(0.5),
        }
    }
}

/// Цель рисования: FBO (текстура/renderbuffer) либо окно (fbo = None, default framebuffer).
#[derive(Clone, Copy, Debug)]
pub struct Target {
    /// None -- framebuffer 0 (поверхность окна EGL); Some -- свой FBO.
    pub fbo: Option<glow::Framebuffer>,
    /// Размер в пикселях.
    pub w: u32,
    pub h: u32,
}

/// Разделяемый GL-контекст (создаёт агент P; в процессе он один).
pub type GlRef = Rc<glow::Context>;

pub use crate::gpu::Gpu;
