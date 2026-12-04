//! Растеризатор глифов: ttf-parser (контуры берутся из таблиц шрифта на лету, без копии всех глифов в памяти)
//! + точное покрытие по площади (алгоритм font-rs / stb_truetype v2). Заменяет fontdue::Font, который при загрузке
//! разворачивает контуры ВСЕХ глифов (по ~8-10 МБ на шрифт). Метрики отдаются в формате fontdue::Metrics.

use fontdue::{Metrics, OutlineBounds};
use ttf_parser::{Face, GlyphId, OutlineBuilder};

/// Допуск уплощения кривых, px.
const TOL: f32 = 0.08;

struct Acc {
    w: usize,
    h: usize,
    stride: usize,
    a: Vec<f32>,
    last: (f32, f32),
    start: (f32, f32),
    /// Преобразование: x' = x*sc - ox, y' = top - y*sc
    sc: f32,
    ox: f32,
    top: f32,
}

impl Acc {
    fn pt(&self, x: f32, y: f32) -> (f32, f32) {
        (x * self.sc - self.ox, self.top - y * self.sc)
    }

    fn line(&mut self, p0: (f32, f32), p1: (f32, f32)) {
        if p0.1 == p1.1 {
            return;
        }
        let (dir, p0, p1) = if p0.1 < p1.1 { (1.0f32, p0, p1) } else { (-1.0f32, p1, p0) };
        let dxdy = (p1.0 - p0.0) / (p1.1 - p0.1);
        let mut x = p0.0;
        if p0.1 < 0.0 {
            x -= p0.1 * dxdy;
        }
        let y0 = p0.1.max(0.0) as usize;
        let yend = self.h.min(p1.1.ceil().max(0.0) as usize);
        let maxx = self.w as f32;
        for y in y0..yend {
            let ls = y * self.stride;
            let dy = ((y + 1) as f32).min(p1.1) - (y as f32).max(p0.1);
            let xnext = x + dxdy * dy;
            let d = dy * dir;
            let (x0, x1) = if x < xnext { (x, xnext) } else { (xnext, x) };
            let (x0, x1) = (x0.clamp(0.0, maxx), x1.clamp(0.0, maxx));
            let x0floor = x0.floor();
            let x0i = x0floor as usize;
            let x1ceil = x1.ceil();
            let x1i = x1ceil as usize;
            if x1i <= x0i + 1 {
                let xmf = 0.5 * (x0 + x1) - x0floor;
                self.a[ls + x0i] += d - d * xmf;
                self.a[ls + x0i + 1] += d * xmf;
            } else {
                let s = 1.0 / (x1 - x0);
                let x0f = x0 - x0floor;
                let a0 = 0.5 * s * (1.0 - x0f) * (1.0 - x0f);
                let x1f = x1 - x1ceil + 1.0;
                let am = 0.5 * s * x1f * x1f;
                self.a[ls + x0i] += d * a0;
                if x1i == x0i + 2 {
                    self.a[ls + x0i + 1] += d * (1.0 - a0 - am);
                } else {
                    let a1 = s * (1.5 - x0f);
                    self.a[ls + x0i + 1] += d * (a1 - a0);
                    for xi in x0i + 2..x1i - 1 {
                        self.a[ls + xi] += d * s;
                    }
                    let a2 = a1 + (x1i - x0i - 3) as f32 * s;
                    self.a[ls + x1i - 1] += d * (1.0 - a2 - am);
                }
                self.a[ls + x1i] += d * am;
            }
            x = xnext;
        }
    }
}

impl OutlineBuilder for Acc {
    fn move_to(&mut self, x: f32, y: f32) {
        let p = self.pt(x, y);
        self.last = p;
        self.start = p;
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.pt(x, y);
        let l = self.last;
        self.line(l, p);
        self.last = p;
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (p0, p1, p2) = (self.last, self.pt(x1, y1), self.pt(x, y));
        let dd = ((p0.0 - 2.0 * p1.0 + p2.0).powi(2) + (p0.1 - 2.0 * p1.1 + p2.1).powi(2)).sqrt();
        let n = ((dd / (4.0 * TOL)).sqrt().ceil() as usize).clamp(1, 64);
        let mut prev = p0;
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let u = 1.0 - t;
            let q = (u * u * p0.0 + 2.0 * u * t * p1.0 + t * t * p2.0, u * u * p0.1 + 2.0 * u * t * p1.1 + t * t * p2.1);
            self.line(prev, q);
            prev = q;
        }
        self.last = p2;
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (p0, p1, p2, p3) = (self.last, self.pt(x1, y1), self.pt(x2, y2), self.pt(x, y));
        let d1 = ((p0.0 - 2.0 * p1.0 + p2.0).powi(2) + (p0.1 - 2.0 * p1.1 + p2.1).powi(2)).sqrt();
        let d2 = ((p1.0 - 2.0 * p2.0 + p3.0).powi(2) + (p1.1 - 2.0 * p2.1 + p3.1).powi(2)).sqrt();
        let n = ((0.75 * d1.max(d2) / TOL).sqrt().ceil() as usize).clamp(1, 64);
        let mut prev = p0;
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let u = 1.0 - t;
            let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
            let q = (a * p0.0 + b * p1.0 + c * p2.0 + d * p3.0, a * p0.1 + b * p1.1 + c * p2.1 + d * p3.1);
            self.line(prev, q);
            prev = q;
        }
        self.last = p3;
    }
    fn close(&mut self) {
        let (l, s) = (self.last, self.start);
        self.line(l, s);
        self.last = s;
    }
}

/// Глиф `c` кегля `px` (физические пиксели): метрики и 8-битная маска покрытия (строки сверху вниз).
pub(crate) fn rasterize(face: &Face<'_>, c: char, px: f32) -> (Metrics, Vec<u8>) {
    let gid = face.glyph_index(c).unwrap_or(GlyphId(0));
    let sc = px / face.units_per_em() as f32;
    let advance = face.glyph_hor_advance(gid).unwrap_or(0) as f32 * sc;
    let empty = Metrics { advance_width: advance, ..Metrics::default() };
    let Some(bb) = face.glyph_bounding_box(gid) else { return (empty, Vec::new()) };
    let (bx0, by0, bx1, by1) = (bb.x_min as f32 * sc, bb.y_min as f32 * sc, bb.x_max as f32 * sc, bb.y_max as f32 * sc);
    let (ox, oy) = (bx0.floor(), by0.floor());
    let w = (bx1.ceil() - ox).max(0.0) as usize;
    let h = (by1.ceil() - oy).max(0.0) as usize;
    if w == 0 || h == 0 {
        return (empty, Vec::new());
    }
    let stride = w + 2;
    let mut acc = Acc {
        w,
        h,
        stride,
        a: vec![0.0; stride * h + 2],
        last: (0.0, 0.0),
        start: (0.0, 0.0),
        sc,
        ox,
        top: oy + h as f32,
    };
    if face.outline_glyph(gid, &mut acc).is_none() {
        return (empty, Vec::new());
    }
    let mut bmp = vec![0u8; w * h];
    for y in 0..h {
        let mut s = 0.0f32;
        for x in 0..w {
            s += acc.a[y * stride + x];
            bmp[y * w + x] = (s.abs().min(1.0) * 255.0 + 0.5) as u8;
        }
    }
    let m = Metrics {
        xmin: ox as i32,
        ymin: oy as i32,
        width: w,
        height: h,
        advance_width: advance,
        advance_height: 0.0,
        bounds: OutlineBounds { xmin: bx0, ymin: by0, width: bx1 - bx0, height: by1 - by0 },
    };
    (m, bmp)
}
