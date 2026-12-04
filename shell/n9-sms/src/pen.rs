//! Тонкая обёртка над `n9_gfx::Canvas`: координаты — физические пиксели (холст масштаба 1.0), цвета — `[u8; 4]` из `theme`.
//! Рисование, шрифты и значки целиком в n9-gfx (CPU и GPU-путь одинаковые).
use n9_gfx::{Canvas, Color, Rect, TextStyle, Weight};

pub use n9_gfx::icons::names::{ARROW_BACK as ICON_BACK, EDIT as ICON_EDIT, SEND as ICON_SEND};
/// Material «person» (e7fd): аватар номера без имени.
pub const ICON_PERSON: char = '\u{e7fd}';

pub struct Pen<'p, 'a> {
    pub c: &'p mut Canvas<'a>,
}

fn col(c: [u8; 4]) -> Color {
    Color::rgba(c[0], c[1], c[2], c[3])
}

fn style(px: f32, color: [u8; 4], medium: bool) -> TextStyle {
    TextStyle::new(px.max(1.0), if medium { Weight::Medium } else { Weight::Regular }, col(color))
}

impl<'p, 'a> Pen<'p, 'a> {
    pub fn new(c: &'p mut Canvas<'a>) -> Self {
        Pen { c }
    }

    /// Размер холста, физические пиксели.
    pub fn size(&self) -> (f32, f32) {
        let (w, h) = self.c.size_px();
        (w as f32, h as f32)
    }

    pub fn clear(&mut self, color: [u8; 4]) {
        self.c.clear(col(color));
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: [u8; 4]) {
        if w > 0.0 && h > 0.0 {
            self.c.rect(Rect::new(x, y, w, h), col(color));
        }
    }

    pub fn round(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, color: [u8; 4]) {
        if w > 0.0 && h > 0.0 {
            self.c.rrect(Rect::new(x, y, w, h), radius.min(w / 2.0).min(h / 2.0).max(0.0), col(color));
        }
    }

    pub fn circle(&mut self, cx: f32, cy: f32, r: f32, color: [u8; 4]) {
        if r > 0.0 {
            self.c.circle(cx, cy, r, col(color));
        }
    }

    /// Прямоугольный клип (физические пиксели); парный `unclip`.
    pub fn clip(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.c.push_clip(Rect::new(x, y, w.max(0.0), h.max(0.0)));
    }

    pub fn unclip(&mut self) {
        self.c.pop_clip();
    }

    pub fn width(&mut self, text: &str, px: f32, medium: bool) -> f32 {
        self.c.measure(text, &style(px, [0; 4], medium))
    }

    pub fn line_h(&self, px: f32) -> f32 {
        style(px, [0; 4], false).line_h()
    }

    /// Обрезка многоточием под ширину `max_w`.
    pub fn fit(&mut self, text: &str, px: f32, max_w: f32, medium: bool) -> String {
        self.c.ellipsize(text, &style(px, [0; 4], medium), max_w)
    }

    /// (x, y) — левый верх строки по метрике шрифта.
    pub fn draw(&mut self, x: f32, y: f32, text: &str, px: f32, color: [u8; 4], medium: bool) {
        self.c.text_top(x, y, text, &style(px, color, medium));
    }

    pub fn icon(&mut self, ch: char, cx: f32, cy: f32, px: f32, color: [u8; 4]) {
        self.c.icon(ch, cx, cy, px, col(color));
    }
}

/// CPU-кадр pw*ph (холст масштаба 1.0) в новый буфер RGBA (premultiplied). Для N9_DUMP и тестов.
pub fn render_cpu(gfx: &mut n9_gfx::Gfx, pw: u32, ph: u32, draw: impl FnOnce(&mut Pen)) -> Vec<u8> {
    let mut buf = vec![0u8; (pw * ph * 4) as usize];
    {
        let mut c = Canvas::new(&mut buf, pw, ph, 1.0, gfx);
        draw(&mut Pen::new(&mut c));
    }
    buf
}
