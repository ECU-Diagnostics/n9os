// Рисование оболочки: тонкая обёртка над n9_gfx::Canvas с прежним интерфейсом (dp, цвет Rgb + прозрачность).
// Весь вывод идёт через Canvas: CPU-буфер (shm) или запись команд для GPU (n9_gfx::present::GpuWin).
use n9_gfx::geom::{Color, Rect};
use n9_gfx::theme as th;
use n9_gfx::{Canvas, TextStyle, Weight};
use std::cell::RefCell;
use std::collections::HashMap;

/// Ключ закреплённых в видеопамяти обоев.
pub const WALL_KEY: u64 = 0x57414c4c;

pub type Rgb = [u8; 3];

const fn rgb(c: Color) -> Rgb {
    [c.r, c.g, c.b]
}

// Палитра Material You (тёмная) -- из темы n9-gfx
pub const SURFACE: Rgb = rgb(th::SURFACE);
pub const TILE_OFF: Rgb = rgb(th::TILE_OFF);
pub const PRIMARY: Rgb = rgb(th::PRIMARY);
pub const ON_PRIMARY: Rgb = rgb(th::ON_PRIMARY);
pub const TEXT: Rgb = rgb(th::TEXT);
pub const TEXT2: Rgb = rgb(th::TEXT2);
pub const ERROR: Rgb = rgb(th::ERROR);
pub const WHITE: Rgb = [255, 255, 255];
pub const BLACK: Rgb = [0, 0, 0];
pub const TONAL: Rgb = [0xe8, 0xea, 0xf0];
// Светлая Breeze (Plasma Mobile): фон, плитка, рамка, текст, акцент, активная плитка.
pub const BZ_BG: Rgb = [0xef, 0xf0, 0xf1];
pub const BZ_TILE: Rgb = [0xfc, 0xfc, 0xfc];
pub const BZ_BORDER: Rgb = [0xd4, 0xd6, 0xd8];
pub const BZ_TEXT: Rgb = [0x23, 0x26, 0x29];
pub const BZ_TEXT2: Rgb = [0x7f, 0x8c, 0x8d];
pub const BZ_ACCENT: Rgb = [0x3d, 0xae, 0xe9];
pub const BZ_ACCENT_D: Rgb = [0x1d, 0x99, 0xf3];
pub const BZ_ON: Rgb = [0xb3, 0xdc, 0xf4];

/// Начертание шрифта (сами шрифты живут в n9_gfx::Gfx).
#[derive(Clone, Copy)]
pub struct Font(pub Weight);

pub struct Fonts {
    pub reg: Font,
    pub med: Font,
}

impl Fonts {
    pub fn new() -> Self {
        Fonts { reg: Font(Weight::Regular), med: Font(Weight::Medium) }
    }
}

fn col(c: Rgb, a: f32) -> Color {
    Color::rgba(c[0], c[1], c[2], (a.clamp(0.0, 1.0) * 255.0).round() as u8)
}

fn icon_char(name: &str) -> char {
    thread_local! {
        static M: RefCell<HashMap<String, char>> = RefCell::new(HashMap::new());
    }
    M.with(|m| *m.borrow_mut().entry(name.to_string()).or_insert_with(|| n9_gfx::icons::by_name(name).unwrap_or('?')))
}

pub struct Cv<'a, 'b> {
    pub c: &'b mut Canvas<'a>,
    pub s: f32,
    pub ox: f32, // сдвиг по горизонтали (dp) для всех операций рисования
    pub oy: f32, // сдвиг по вертикали (dp)
    clipped: bool,
}

impl<'a, 'b> Cv<'a, 'b> {
    pub fn new(c: &'b mut Canvas<'a>) -> Self {
        let s = c.scale;
        Cv { c, s, ox: 0.0, oy: 0.0, clipped: false }
    }
    pub fn w(&self) -> f32 {
        self.c.w
    }
    pub fn h(&self) -> f32 {
        self.c.h
    }
    pub fn size_px(&self) -> (u32, u32) {
        self.c.size_px()
    }
    pub fn clear(&mut self) {
        self.c.clear(Color::TRANSPARENT);
    }
    pub fn fill(&mut self, c: Rgb) {
        self.c.clear(col(c, 1.0));
    }

    /// Отсечение прямоугольником (dp, без учёта oy); None -- снять.
    pub fn set_clip(&mut self, r: Option<[f32; 4]>) {
        if self.clipped {
            self.c.pop_clip();
            self.clipped = false;
        }
        if let Some([x, y, w, h]) = r {
            self.c.push_clip(Rect::new(x, y, w, h));
            self.clipped = true;
        }
    }

    pub fn rr(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Rgb, a: f32) {
        self.c.rrect(Rect::new(x + self.ox, y + self.oy, w, h), r, col(c, a));
    }
    pub fn rr4(&mut self, x: f32, y: f32, w: f32, h: f32, r: [f32; 4], c: Rgb, a: f32) {
        self.c.rrect_corners(Rect::new(x + self.ox, y + self.oy, w, h), r, col(c, a));
    }
    pub fn pill(&mut self, x: f32, y: f32, w: f32, h: f32, c: Rgb, a: f32) {
        self.rr(x, y, w, h, h / 2.0, c, a);
    }
    pub fn circle(&mut self, cx: f32, cy: f32, r: f32, c: Rgb, a: f32) {
        self.c.circle(cx + self.ox, cy + self.oy, r, col(c, a));
    }
    /// Линия с круглыми концами (штрихи значков статуса).
    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, c: Rgb, a: f32) {
        self.c.line(x0 + self.ox, y0 + self.oy, x1 + self.ox, y1 + self.oy, width, col(c, a));
    }
    /// Дуга с круглыми концами: от верха по часовой, `a0` и `sweep` — доли оборота.
    pub fn arc(&mut self, cx: f32, cy: f32, r: f32, width: f32, a0: f32, sweep: f32, c: Rgb, a: f32) {
        self.c.arc(cx + self.ox, cy + self.oy, r, width, a0, sweep, col(c, a));
    }
    /// Контур скруглённого прямоугольника толщиной `width` внутри (x, y, w, h).
    pub fn stroke_rr(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, width: f32, c: Rgb, a: f32) {
        self.c.stroke_rrect(Rect::new(x + self.ox, y + self.oy, w, h), r, width, col(c, a));
    }
    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, c: Rgb, a: f32) {
        self.c.rect(Rect::new(x + self.ox, y + self.oy, w, h), col(c, a));
    }

    /// Обои: растр в физических px в левом верхнем углу, закреплён в видеопамяти под ключом `key`.
    pub fn wall(&mut self, key: u64, img: &tiny_skia::Pixmap) {
        self.c.blit_pinned(key, img, 0.0, 0.0);
    }

    /// Значок приложения по абсолютному пути, в квадрате size dp с центром (cx, cy).
    pub fn app_icon_c(&mut self, path: &str, cx: f32, cy: f32, size: f32, a: f32) {
        self.c.app_icon_a(path, cx + self.ox - size / 2.0, cy + self.oy - size / 2.0, size, a);
    }

    fn style(&self, f: &Font, size: f32, c: Rgb, a: f32) -> TextStyle {
        TextStyle::new(size, f.0, col(c, a))
    }

    /// Текст: x -- левый край, cy -- центр строки по вертикали (dp).
    pub fn txt(&mut self, f: &mut Font, x: f32, cy: f32, size: f32, s: &str, c: Rgb, a: f32) {
        let st = self.style(f, size, c, a);
        let y = cy + self.oy - st.line_h() / 2.0;
        self.c.text(x + self.ox, y, s, &st);
    }
    pub fn txt_w(&mut self, f: &mut Font, size: f32, s: &str) -> f32 {
        let st = self.style(f, size, BLACK, 1.0);
        self.c.measure(s, &st)
    }
    pub fn txt_c(&mut self, f: &mut Font, cx: f32, cy: f32, size: f32, s: &str, c: Rgb, a: f32) {
        let w = self.txt_w(f, size, s);
        self.txt(f, cx - w / 2.0, cy, size, s, c, a);
    }
    pub fn txt_r(&mut self, f: &mut Font, rx: f32, cy: f32, size: f32, s: &str, c: Rgb, a: f32) {
        let w = self.txt_w(f, size, s);
        self.txt(f, rx - w, cy, size, s, c, a);
    }
    fn fit(&mut self, f: &Font, size: f32, s: &str, maxw: f32) -> String {
        let st = self.style(f, size, BLACK, 1.0);
        self.c.ellipsize(s, &st, maxw)
    }
    /// Строка, вписанная в ширину maxw (dp) с многоточием, по центру.
    pub fn txt_fit_c(&mut self, f: &mut Font, cx: f32, cy: f32, size: f32, s: &str, maxw: f32, c: Rgb, a: f32) {
        let t = self.fit(f, size, s, maxw);
        self.txt_c(f, cx, cy, size, &t, c, a);
    }
    /// Подпись в одну или две строки (перенос по пробелу), вторая -- с многоточием.
    /// cy -- центр одной строки; для двух строк центры cy-7 и cy+7.
    pub fn txt_fit2_c(&mut self, f: &mut Font, cx: f32, cy: f32, size: f32, s: &str, maxw: f32, c: Rgb, a: f32) {
        if self.txt_w(f, size, s) <= maxw || !s.contains(' ') {
            return self.txt_fit_c(f, cx, cy, size, s, maxw, c, a);
        }
        // пробел, дающий наиболее ровное деление
        let mut best: Option<(usize, f32)> = None;
        for (i, ch) in s.char_indices() {
            if ch != ' ' {
                continue;
            }
            let (l, r) = (self.txt_w(f, size, &s[..i]), self.txt_w(f, size, &s[i + 1..]));
            let m = l.max(r);
            if l <= maxw && best.map_or(true, |(_, bm)| m < bm) {
                best = Some((i, m));
            }
        }
        match best {
            Some((i, _)) => {
                let (l, r) = (s[..i].to_string(), s[i + 1..].to_string());
                self.txt_fit_c(f, cx, cy - 7.0, size, &l, maxw, c, a);
                self.txt_fit_c(f, cx, cy + 7.0, size, &r, maxw, c, a);
            }
            None => self.txt_fit_c(f, cx, cy, size, s, maxw, c, a),
        }
    }
    /// Уместить текст в ширину maxw (dp) на max_lines строк: кегли sizes по убыванию, перенос только по пробелам
    /// (общая раскладка n9_gfx::text::fit_box). Возвращает (кегль, строки, обрезано ли).
    pub fn fit_lines(&mut self, f: &Font, sizes: &[f32], s: &str, maxw: f32, max_lines: usize) -> (f32, Vec<String>, bool) {
        let st = self.style(f, sizes.first().copied().unwrap_or(12.0), BLACK, 1.0);
        self.c.fit_box(s, &st, sizes, maxw, max_lines)
    }
    pub fn txt_fit(&mut self, f: &mut Font, x: f32, cy: f32, size: f32, s: &str, maxw: f32, c: Rgb, a: f32) {
        let t = self.fit(f, size, s, maxw);
        self.txt(f, x, cy, size, &t, c, a);
    }

    /// Значок Material по центру (cx, cy).
    pub fn ico(&mut self, _f: &mut Fonts, name: &str, cx: f32, cy: f32, size: f32, c: Rgb, a: f32) {
        self.c.icon(icon_char(name), cx + self.ox, cy + self.oy, size, col(c, a));
    }

    pub fn shadow(&mut self, x: f32, y: f32, w: f32, h: f32, rad: f32, elev: f32) {
        if w <= 0.5 || h <= 0.5 {
            return;
        }
        self.c.shadow(Rect::new(x + self.ox, y + self.oy, w, h), rad, elev);
    }

    pub fn blit(&mut self, img: &tiny_skia::Pixmap, x: f32, y: f32, a: f32) {
        self.c.blit(img, x + self.ox, y + self.oy, a);
    }

    /// Текст поверх обоев, как в Plasma Mobile: белый с мягкой тёмной тенью.
    /// Читается и на тёмных, и на светлых обоях; тёмный текст с белым ореолом на тёмных
    /// обоях выглядел «тиснением». `k` -- яркость (1.0 основной, ~0.85 вторичный).
    pub fn txt_wall(&mut self, f: &mut Font, cx: f32, cy: f32, size: f32, s: &str, k: f32, a: f32) {
        let d = (size / 16.0).clamp(0.6, 1.6);
        self.txt_c(f, cx, cy + d * 1.2, size, s, BLACK, 0.30 * a);
        self.txt_c(f, cx, cy + d * 0.6, size, s, BLACK, 0.40 * a);
        self.txt_c(f, cx, cy, size, s, WHITE, k * a);
    }

    /// Подпись в одну-две строки. Кегли 12, 11, 10 dp; перенос только по пробелам, слово не рвётся.
    /// Не влезло и на 10 dp -- «…». `halo` -- текст поверх обоев: белый с тенью (`txt_wall`), `c` не используется.
    pub fn caption(&mut self, f: &mut Font, cx: f32, top: f32, max_w: f32, s: &str, c: Rgb, a: f32, halo: bool) {
        if s.is_empty() || a <= 0.0 || max_w < 8.0 {
            return;
        }
        let st = self.style(f, 12.0, c, a);
        let (size, lines, _) = self.c.fit_box(s, &st, &[12.0, 11.0, 10.0], max_w, 2);
        let lh = self.style(f, size, c, a).line_h().max(size + 2.0);
        for (i, line) in lines.iter().enumerate() {
            let cy = top + lh * 0.5 + i as f32 * lh;
            if halo {
                self.txt_wall(f, cx, cy, size, line, 1.0, a);
            } else {
                self.txt_c(f, cx, cy, size, line, c, a);
            }
        }
    }
}
