//! Раскладка строки в список глифов с позициями (агент T). Совпадает с CPU-рендером n9-gfx (`Canvas::glyph_run`):
//! перо += advance (дробный, БЕЗ кернинга -- в CPU-пути его нет), глиф в x = round(pen) + xmin,
//! y = round(base - (h + ymin)). Эллипсис/перенос остаются вызывающему (n9-gfx `text::ellipsize/wrap`; ширину даёт [`Atlases::width`]).
//!
//! Режимы: `Snap` (по умолчанию, как CPU: целые позиции, sub = 0) и `Quarter` (позиция пера округляется до 1/4 px,
//! глиф берётся из атласа с соответствующим сдвигом -- плавный бег текста при анимации без дрожания).

use crate::api::{Cmd, Color, Rect, TexQuad};
use crate::atlas::{Atlases, GlyphKey, TexId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubpixelMode {
    Snap,
    Quarter,
}

/// Глиф, готовый к рисованию: прямоугольник в физ. пикселях + uv.
#[derive(Clone, Copy, Debug)]
pub struct PlacedGlyph {
    pub ch: char,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub tex: TexId,
    pub uv: [f32; 4],
}

impl PlacedGlyph {
    pub fn quad(&self) -> TexQuad {
        TexQuad { dst: Rect::new(self.x as f32, self.y as f32, self.w as f32, self.h as f32), uv: self.uv }
    }
}

impl Atlases {
    /// Ширина строки, физ. px (сумма advance без округления, как `Fonts::width`).
    pub fn width(&mut self, font: u8, s: &str, px: u32) -> f32 {
        let r = self.glyphs.rasterizer();
        s.chars().map(|c| r.advance(font, c, px)).sum()
    }

    pub fn ascent(&mut self, font: u8, px: u32) -> f32 {
        self.glyphs.rasterizer().ascent(font, px)
    }
    pub fn descent(&mut self, font: u8, px: u32) -> f32 {
        self.glyphs.rasterizer().descent(font, px)
    }

    /// Базовая линия строки, физ. px -- как `Canvas::text`: `y_px` верх строки, `line_h_px` высота строки.
    pub fn text_baseline(&mut self, font: u8, px: u32, y_px: f32, line_h_px: f32) -> f32 {
        let asc = self.ascent(font, px);
        let desc = self.descent(font, px);
        (y_px + (line_h_px - (asc - desc)) / 2.0 + asc).round()
    }

    /// Разложить `s`: перо стартует в `x` (физ. px, дробное), базовая линия `base`. Возвращает суммарный advance.
    /// Глифы, которым не нашлось места в атласе, пропускаются (см. `GlyphAtlas::get`).
    pub fn layout_run(&mut self, font: u8, s: &str, px: u32, x: f32, base: f32, mode: SubpixelMode, out: &mut Vec<PlacedGlyph>) -> f32 {
        let mut pen = x;
        let px16 = px.min(u16::MAX as u32) as u16;
        for ch in s.chars() {
            let (ix, sub) = match mode {
                SubpixelMode::Snap => (pen.round() as i32, 0u8),
                SubpixelMode::Quarter => {
                    let q = (pen * 4.0).round() as i32;
                    (q.div_euclid(4), q.rem_euclid(4) as u8)
                }
            };
            let Some(g) = self.glyphs.get(&mut self.queue, GlyphKey { font, ch, px: px16, sub }) else {
                // нет места -- продвигаем перо по метрике без растеризации
                pen += self.glyphs.rasterizer().advance(font, ch, px);
                continue;
            };
            pen += g.advance;
            if g.w == 0 || g.h == 0 {
                continue;
            }
            out.push(PlacedGlyph {
                ch,
                x: ix + g.xmin,
                y: (base - (g.h as i32 + g.ymin) as f32).round() as i32,
                w: g.w,
                h: g.h,
                tex: g.tex,
                uv: g.uv,
            });
        }
        pen - x
    }

    /// Значок Material (глиф шрифта 2) по центру (cx, cy) физ. px размера `px` -- как `Canvas::icon`.
    pub fn layout_icon(&mut self, ch: char, cx: f32, cy: f32, px: u32, out: &mut Vec<PlacedGlyph>) {
        let px16 = px.min(u16::MAX as u32) as u16;
        let Some(g) = self.glyphs.get(&mut self.queue, GlyphKey { font: 2, ch, px: px16, sub: 0 }) else { return };
        if g.w == 0 {
            return;
        }
        let x = cx - g.w as f32 / 2.0 - g.xmin as f32;
        let base = cy + g.h as f32 / 2.0 + g.ymin as f32;
        self.layout_run(2, &ch.to_string(), px, x, base, SubpixelMode::Snap, out);
    }

    /// Команды рисования для готовых глифов одного цвета: подряд идущие глифы одной страницы -- один `Cmd::Glyphs`.
    pub fn glyph_cmds(glyphs: &[PlacedGlyph], color: Color) -> Vec<Cmd> {
        let mut cmds: Vec<Cmd> = Vec::new();
        let mut cur: Option<(TexId, Vec<TexQuad>)> = None;
        for g in glyphs {
            match &mut cur {
                Some((t, v)) if *t == g.tex => v.push(g.quad()),
                _ => {
                    if let Some((t, v)) = cur.take() {
                        cmds.push(Cmd::Glyphs { tex: t.key(), quads: v, color });
                    }
                    cur = Some((g.tex, vec![g.quad()]));
                }
            }
        }
        if let Some((t, v)) = cur {
            cmds.push(Cmd::Glyphs { tex: t.key(), quads: v, color });
        }
        cmds
    }

    /// Строка целиком: layout_run + glyph_cmds. Возвращает (команды, ширина px).
    pub fn text_cmds(&mut self, font: u8, s: &str, px: u32, x: f32, base: f32, color: Color, mode: SubpixelMode) -> (Vec<Cmd>, f32) {
        let mut g = Vec::new();
        let w = self.layout_run(font, s, px, x, base, mode, &mut g);
        (Self::glyph_cmds(&g, color), w)
    }

    /// Иконка темы как `Cmd::Image` в квадрате `px` с левым верхом (x, y) физ. px; None -- нет иконки
    /// (вызывающий рисует плашку с буквой, как `Canvas::app_icon`).
    pub fn app_icon_cmd(&mut self, name: &str, x: i32, y: i32, px: u32, alpha: f32) -> Option<Cmd> {
        let r = self.app_icon(name, px)?;
        Some(Cmd::Image {
            tex: r.tex.key(),
            dst: Rect::new(x as f32, y as f32, r.w as f32, r.h as f32),
            uv: r.uv,
            alpha,
            tint: Color::rgba(255, 255, 255, 255),
        })
    }
}
