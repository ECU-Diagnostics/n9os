//! Тонкая обёртка над `n9_gfx::Canvas`: те же вызовы в dp и цвета `[u8; 3]`, что были у прежнего рисовальщика,
//! чтобы экраны (ui_pad, ui_lists, ui_call) не менялись. Шрифты, значки и GPU-запись команд — в n9-gfx.

use n9_gfx::{Canvas, Color, Rect, TextStyle};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ptr {
    Down,
    Move,
    Up,
}

fn col(rgb: [u8; 3]) -> Color {
    Color::rgba(rgb[0], rgb[1], rgb[2], 255)
}

pub struct Gfx<'a, 'b> {
    pub c: &'a mut Canvas<'b>,
}

impl<'a, 'b> Gfx<'a, 'b> {
    pub fn new(c: &'a mut Canvas<'b>) -> Self {
        Gfx { c }
    }

    pub fn w_dp(&self) -> f32 {
        self.c.w
    }
    pub fn h_dp(&self) -> f32 {
        self.c.h
    }
    pub fn px(&self, dp: f32) -> f32 {
        dp * self.c.scale
    }

    pub fn clear(&mut self, rgb: [u8; 3]) {
        self.c.clear(col(rgb));
    }

    pub fn round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, rgb: [u8; 3]) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        self.c.rrect(Rect::new(x, y, w, h), r, col(rgb));
    }

    pub fn circle(&mut self, cx: f32, cy: f32, r: f32, rgb: [u8; 3]) {
        if r <= 0.0 {
            return;
        }
        self.c.circle(cx, cy, r, col(rgb));
    }

    pub fn text(&mut self, x: f32, y: f32, s: &str, size_dp: f32, rgb: [u8; 3]) {
        if s.is_empty() {
            return;
        }
        // y — левый верх строки по метрике шрифта (базовая линия = y + ascent), как у прежнего рисовальщика
        self.c.text_top(x, y, s, &TextStyle::regular(size_dp, col(rgb)));
    }
    pub fn title(&mut self, x: f32, y: f32, s: &str, size_dp: f32, rgb: [u8; 3]) {
        if s.is_empty() {
            return;
        }
        self.c.text_top(x, y, s, &TextStyle::medium(size_dp, col(rgb)));
    }
    pub fn text_center(&mut self, cx: f32, y: f32, s: &str, size_dp: f32, rgb: [u8; 3]) {
        let w = self.text_width(s, size_dp);
        self.text(cx - w / 2.0, y, s, size_dp, rgb);
    }
    pub fn title_center(&mut self, cx: f32, y: f32, s: &str, size_dp: f32, rgb: [u8; 3]) {
        let w = self.title_width(s, size_dp);
        self.title(cx - w / 2.0, y, s, size_dp, rgb);
    }
    pub fn text_width(&mut self, s: &str, size_dp: f32) -> f32 {
        self.c.measure(s, &TextStyle::regular(size_dp, Color::WHITE))
    }
    pub fn title_width(&mut self, s: &str, size_dp: f32) -> f32 {
        self.c.measure(s, &TextStyle::medium(size_dp, Color::WHITE))
    }

    /// Центр значка в dp. `cp` — кодовая точка Material Icons Round.
    pub fn icon(&mut self, cx: f32, cy: f32, cp: char, size_dp: f32, rgb: [u8; 3]) {
        self.c.icon(cp, cx, cy, size_dp, col(rgb));
    }
}
