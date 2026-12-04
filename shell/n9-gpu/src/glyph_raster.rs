//! Растеризация глифов для атласа (агент T). Это копия алгоритма `n9-gfx/src/raster.rs`
//! (ttf-parser + точное покрытие по площади) с одним добавлением: субпиксельный сдвиг по x (0, 1/4, 1/2, 3/4 px).
//! При sub == 0 результат бит-в-бит совпадает с CPU-растеризатором n9-gfx (проверяет тест `matches_cpu_raster`).
//! Не зависит от GL.

use ttf_parser::{Face, GlyphId, OutlineBuilder};

/// Допуск уплощения кривых, px (как в n9-gfx).
const TOL: f32 = 0.08;

/// Растр одного глифа. Строки сверху вниз, `bmp.len() == w*h`.
#[derive(Clone, Debug, Default)]
pub struct RasterGlyph {
    pub w: usize,
    pub h: usize,
    /// Смещение левого края растра от пера по x (как fontdue Metrics::xmin).
    pub xmin: i32,
    /// Смещение нижнего края растра от базовой линии вверх (fontdue Metrics::ymin).
    pub ymin: i32,
    pub advance: f32,
    pub bmp: Vec<u8>,
}

/// Источник растров глифов и метрик шрифтов. Реализация по умолчанию -- [`TtfRaster`]; в тестах можно подменить.
pub trait GlyphRasterizer {
    /// Растр символа `c` кегля `px` со сдвигом вправо на `sub`/4 пикселя (sub в 0..4).
    fn rasterize(&mut self, font: u8, c: char, px: u32, sub: u8) -> RasterGlyph;
    /// Горизонтальный шаг пера, px (без растеризации).
    fn advance(&mut self, font: u8, c: char, px: u32) -> f32;
    fn ascent(&self, font: u8, px: u32) -> f32;
    fn descent(&self, font: u8, px: u32) -> f32;
}

/// Шрифты: индексы 0 Regular, 1 Medium, 2 значки (Material Icons Round) -- как в n9-gfx.
pub struct TtfRaster {
    faces: Vec<Face<'static>>,
}

impl TtfRaster {
    /// Байты шрифтов должны жить весь процесс (`&'static`, как в n9-gfx: Box::leak).
    pub fn new(fonts: &[&'static [u8]]) -> Result<TtfRaster, String> {
        let mut faces = Vec::new();
        for b in fonts {
            faces.push(Face::parse(b, 0).map_err(|e| e.to_string())?);
        }
        if faces.is_empty() {
            return Err("нет шрифтов".into());
        }
        Ok(TtfRaster { faces })
    }
    fn face(&self, font: u8) -> &Face<'static> {
        &self.faces[(font as usize).min(self.faces.len() - 1)]
    }
}

impl GlyphRasterizer for TtfRaster {
    fn rasterize(&mut self, font: u8, c: char, px: u32, sub: u8) -> RasterGlyph {
        rasterize(self.face(font), c, px as f32, sub as f32 * 0.25)
    }
    fn advance(&mut self, font: u8, c: char, px: u32) -> f32 {
        let f = self.face(font);
        let gid = f.glyph_index(c).unwrap_or(GlyphId(0));
        f.glyph_hor_advance(gid).unwrap_or(0) as f32 * px as f32 / f.units_per_em() as f32
    }
    fn ascent(&self, font: u8, px: u32) -> f32 {
        let f = self.face(font);
        f.ascender() as f32 * px as f32 / f.units_per_em() as f32
    }
    fn descent(&self, font: u8, px: u32) -> f32 {
        let f = self.face(font);
        f.descender() as f32 * px as f32 / f.units_per_em() as f32
    }
}

struct Acc {
    w: usize,
    h: usize,
    stride: usize,
    a: Vec<f32>,
    last: (f32, f32),
    start: (f32, f32),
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

/// Глиф `c` кегля `px` со сдвигом контура вправо на `subx` пикселей (0 <= subx < 1).
/// `xmin/ymin` не зависят от сдвига (растр при сдвиге может стать на 1 пиксель шире).
pub fn rasterize(face: &Face<'_>, c: char, px: f32, subx: f32) -> RasterGlyph {
    let gid = face.glyph_index(c).unwrap_or(GlyphId(0));
    let sc = px / face.units_per_em() as f32;
    let advance = face.glyph_hor_advance(gid).unwrap_or(0) as f32 * sc;
    let empty = RasterGlyph { advance, ..Default::default() };
    let Some(bb) = face.glyph_bounding_box(gid) else { return empty };
    let (bx0, by0, bx1, by1) = (bb.x_min as f32 * sc, bb.y_min as f32 * sc, bb.x_max as f32 * sc, bb.y_max as f32 * sc);
    let (ox, oy) = (bx0.floor(), by0.floor());
    let w = ((bx1 + subx).ceil() - ox).max(0.0) as usize;
    let h = (by1.ceil() - oy).max(0.0) as usize;
    if w == 0 || h == 0 {
        return empty;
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
        ox: ox - subx,
        top: oy + h as f32,
    };
    if face.outline_glyph(gid, &mut acc).is_none() {
        return empty;
    }
    let mut bmp = vec![0u8; w * h];
    for y in 0..h {
        let mut s = 0.0f32;
        for x in 0..w {
            s += acc.a[y * stride + x];
            bmp[y * w + x] = (s.abs().min(1.0) * 255.0 + 0.5) as u8;
        }
    }
    RasterGlyph { w, h, xmin: ox as i32, ymin: oy as i32, advance, bmp }
}

/// Шрифты системы так же, как n9-gfx (NotoSans Regular/Medium по стандартным каталогам, затем fc-match).
/// Возвращает (regular, medium) с продлённым временем жизни; Medium при отсутствии -- те же байты Regular.
pub fn load_noto_sans() -> Result<(&'static [u8], &'static [u8]), String> {
    fn find(name: &str, fc_query: &str) -> Option<Vec<u8>> {
        for dir in ["/usr/share/fonts/noto", "/usr/share/fonts/TTF", "/usr/share/fonts/noto-sans", "/usr/share/fonts/truetype/noto"] {
            if let Ok(b) = std::fs::read(format!("{dir}/{name}")) {
                return Some(b);
            }
        }
        let o = std::process::Command::new("fc-match").args(["-f", "%{file}", fc_query]).output().ok()?;
        std::fs::read(String::from_utf8_lossy(&o.stdout).as_ref()).ok()
    }
    let reg = find("NotoSans-Regular.ttf", "Noto Sans:lang=ru").ok_or("нет шрифта NotoSans Regular")?;
    let reg: &'static [u8] = Box::leak(reg.into_boxed_slice());
    let med: &'static [u8] =
        find("NotoSans-Medium.ttf", "Noto Sans:medium:lang=ru").map(|v| &*Box::leak(v.into_boxed_slice())).unwrap_or(reg);
    Ok((reg, med))
}

/// Эталон для теста: CPU-растеризатор n9-gfx (только в тестах; каталог n9-gfx рядом с n9-gpu).
#[cfg(test)]
#[allow(dead_code)]
#[path = "../../n9-gfx/src/raster.rs"]
mod cpu_ref;

#[cfg(test)]
mod tests {
    use super::*;
    use super::cpu_ref as cpu;

    fn font() -> Option<&'static [u8]> {
        load_noto_sans().ok().map(|f| f.0)
    }

    /// Субпиксель 0 даёт ровно то же, что CPU-растеризатор n9-gfx (метрики и покрытие).
    #[test]
    fn matches_cpu_raster() {
        let Some(b) = font() else { return eprintln!("нет NotoSans -- пропуск") };
        let face = Face::parse(b, 0).unwrap();
        for px in [12.0f32, 22.0, 33.0, 64.0] {
            for c in "АЖЯабвgQ@й,.|Wm".chars() {
                let (m, bmp) = cpu::rasterize(&face, c, px);
                let g = rasterize(&face, c, px, 0.0);
                assert_eq!((g.w, g.h, g.xmin, g.ymin), (m.width, m.height, m.xmin, m.ymin), "{c} {px}");
                assert_eq!(g.advance, m.advance_width);
                assert_eq!(g.bmp, bmp, "{c} {px}");
            }
        }
    }

    /// Сдвиг на 1/4 px: центр масс покрытия смещается вправо примерно на 0.25 px, суммарная масса сохраняется.
    #[test]
    fn subpixel_shifts_mass() {
        let Some(b) = font() else { return };
        let face = Face::parse(b, 0).unwrap();
        for c in ['l', 'Ж', 'o'] {
            let mut prev: Option<(f64, f64)> = None;
            for sub in 0..4 {
                let g = rasterize(&face, c, 40.0, sub as f32 * 0.25);
                let (mut m, mut mx) = (0.0f64, 0.0f64);
                for y in 0..g.h {
                    for x in 0..g.w {
                        let v = g.bmp[y * g.w + x] as f64;
                        m += v;
                        mx += v * x as f64;
                    }
                }
                let cx = mx / m;
                if let Some((pm, pcx)) = prev {
                    assert!((m - pm).abs() / m < 0.01, "масса {c}");
                    assert!((cx - pcx - 0.25f64).abs() < 0.06, "сдвиг {c} sub {sub}: {}", cx - pcx);
                }
                prev = Some((m, cx));
            }
        }
    }
}
