//! Батч квадов: одна вершинная лента, 4 вершины на квад, индексы статические.
use crate::shaders::*;

/// Вершина (60 байт). Все 4 вершины квада несут одинаковые flat-параметры.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Vertex {
    pub pos: [f32; 2],
    pub local: [f32; 2],
    pub kind: f32,
    pub a: [f32; 4],
    pub b: [f32; 4],
    pub c0: [u8; 4],
    pub c1: [u8; 4],
}

pub const VERTEX_STRIDE: i32 = std::mem::size_of::<Vertex>() as i32;
/// Максимум квадов в одном draw (индексы u16: 4 * 16383 < 65536).
pub const MAX_QUADS: usize = 8192;

pub fn col(c: crate::api::Color) -> [u8; 4] {
    [c.r, c.g, c.b, c.a]
}

#[derive(Default)]
pub struct Batch {
    pub verts: Vec<Vertex>,
}

impl Batch {
    pub fn new() -> Batch {
        Batch { verts: Vec::with_capacity(MAX_QUADS * 4) }
    }
    pub fn quads(&self) -> usize {
        self.verts.len() / 4
    }
    pub fn is_empty(&self) -> bool {
        self.verts.is_empty()
    }
    pub fn full(&self) -> bool {
        self.quads() >= MAX_QUADS
    }
    pub fn clear(&mut self) {
        self.verts.clear();
    }

    /// Универсальный квад: углы (x0,y0)-(x1,y1) в пикселях; local на углах считает `loc`.
    #[allow(clippy::too_many_arguments)]
    fn quad(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, loc: [[f32; 2]; 4], kind: f32, a: [f32; 4], b: [f32; 4], c0: [u8; 4], c1: [u8; 4]) {
        let p = [[x0, y0], [x1, y0], [x0, y1], [x1, y1]];
        for i in 0..4 {
            self.verts.push(Vertex { pos: p[i], local: loc[i], kind, a, b, c0, c1 });
        }
    }

    /// Квад, local = положение относительно центра (cx, cy).
    #[allow(clippy::too_many_arguments)]
    fn quad_centered(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, cx: f32, cy: f32, kind: f32, a: [f32; 4], b: [f32; 4], c0: [u8; 4], c1: [u8; 4]) {
        let loc = [[x0 - cx, y0 - cy], [x1 - cx, y0 - cy], [x0 - cx, y1 - cy], [x1 - cx, y1 - cy]];
        self.quad(x0, y0, x1, y1, loc, kind, a, b, c0, c1);
    }

    pub fn solid(&mut self, x: f32, y: f32, w: f32, h: f32, c: [u8; 4]) {
        let z = [0.0; 4];
        self.quad(x, y, x + w, y + h, [[0.0; 2]; 4], K_SOLID, z, z, c, c);
    }

    pub fn rrect(&mut self, x: f32, y: f32, w: f32, h: f32, rad: [f32; 4], fill: [u8; 4], stroke: Option<(f32, [u8; 4])>) {
        let rad = clamp_rad(w, h, rad);
        let (sw, sc) = stroke.unwrap_or((0.0, [0; 4]));
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        self.quad_centered(x - 1.0, y - 1.0, x + w + 1.0, y + h + 1.0, cx, cy, K_RRECT, [w / 2.0, h / 2.0, sw, 0.0], rad, fill, sc);
    }

    /// Кусок того же скруглённого прямоугольника (тот же центр и SDF), другим квадом.
    /// Нужен рамке непрозрачного rrect: внутренность рисуется сплошняком без blend.
    pub fn rrect_slice(&mut self, x: f32, y: f32, w: f32, h: f32, rad: [f32; 4], fill: [u8; 4], dst: (f32, f32, f32, f32)) {
        let rad = clamp_rad(w, h, rad);
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        let (x0, y0, dw, dh) = dst;
        self.quad_centered(x0, y0, x0 + dw, y0 + dh, cx, cy, K_RRECT, [w / 2.0, h / 2.0, 0.0, 0.0], rad, fill, [0; 4]);
    }

    pub fn circle(&mut self, cx: f32, cy: f32, r: f32, c: [u8; 4]) {
        let e = r + 1.0;
        self.quad_centered(cx - e, cy - e, cx + e, cy + e, cx, cy, K_CIRCLE, [r, 0.0, 0.0, 0.0], [0.0; 4], c, c);
    }

    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, c: [u8; 4]) {
        let hw = width / 2.0;
        let e = hw + 1.0;
        let (bx0, by0, bx1, by1) = (x0.min(x1) - e, y0.min(y1) - e, x0.max(x1) + e, y0.max(y1) + e);
        self.quad(bx0, by0, bx1, by1, [[0.0; 2]; 4], K_LINE, [x0, y0, x1, y1], [hw, 0.0, 0.0, 0.0], c, c);
    }

    pub fn shadow(&mut self, x: f32, y: f32, w: f32, h: f32, rad: f32, sigma: f32, c: [u8; 4]) {
        let (hx, hy) = (w / 2.0, h / 2.0);
        let (cx, cy) = (x + hx, y + hy);
        let e = 3.0 * sigma + 1.0;
        self.quad_centered(x - e, y - e, x + w + e, y + h + e, cx, cy, K_SHADOW, [hx, hy, rad.clamp(0.0, hx.min(hy)), sigma.max(0.5)], [0.0; 4], c, c);
    }

    /// Текстурный квад. `r8` -- глиф (цвет c), иначе RGBA premult с множителем alpha = c[3].
    pub fn tex(&mut self, dst: crate::api::Rect, uv: [f32; 4], r8: bool, c: [u8; 4]) {
        let loc = [[uv[0], uv[1]], [uv[2], uv[1]], [uv[0], uv[3]], [uv[2], uv[3]]];
        let z = [0.0; 4];
        self.quad(dst.x, dst.y, dst.x + dst.w, dst.y + dst.h, loc, if r8 { K_TEX_R8 } else { K_TEX_RGBA }, z, z, c, c);
    }
}

fn clamp_rad(w: f32, h: f32, rad: [f32; 4]) -> [f32; 4] {
    let m = w.min(h) / 2.0;
    rad.map(|v| v.clamp(0.0, m))
}

/// Разбиение непрозрачного rrect без обводки.
/// `solid` — ось-прямоугольник, где покрытие точно 1 (его можно писать без blend).
/// `bands` — рамка с AA (со смешиванием): полосы не пересекаются между собой
/// и на 1px заходят в solid, чтобы шов между draw не дал щель. Перекрытие сплошное, не полупрозрачное.
/// None — внутренность уже рамки (пилюля): весь квад только со смешиванием.
pub struct RRectSplit {
    pub solid: (f32, f32, f32, f32),
    pub bands: [(f32, f32, f32, f32); 4],
    pub n: usize,
}

pub fn rrect_opaque_split(x: f32, y: f32, w: f32, h: f32, rad: [f32; 4]) -> Option<RRectSplit> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let rad = clamp_rad(w, h, rad);
    let il = rad[0].max(rad[3]).max(1.0);
    let ir = rad[1].max(rad[2]).max(1.0);
    let it = rad[0].max(rad[1]).max(1.0);
    let ib = rad[2].max(rad[3]).max(1.0);
    let iw = w - il - ir;
    let ih = h - it - ib;
    // Уже 2px — верх и низ не наезжают друг на друга в зоне частичного покрытия.
    if iw < 2.0 || ih < 2.0 {
        return None;
    }
    let mut bands = [(0.0, 0.0, 0.0, 0.0); 4];
    let mut n = 0;
    bands[n] = (x - 1.0, y - 1.0, w + 2.0, it + 2.0);
    n += 1;
    bands[n] = (x - 1.0, y + h - ib - 1.0, w + 2.0, ib + 2.0);
    n += 1;
    let mid_h = ih - 2.0;
    if mid_h > 0.0 {
        let mid_y = y + it + 1.0;
        bands[n] = (x - 1.0, mid_y, il + 2.0, mid_h);
        n += 1;
        bands[n] = (x + w - ir - 1.0, mid_y, ir + 2.0, mid_h);
        n += 1;
    }
    Some(RRectSplit { solid: (x + il, y + it, iw, ih), bands, n })
}

/// Статические индексы для MAX_QUADS квадов: (0,1,2),(2,1,3).
pub fn make_indices() -> Vec<u16> {
    let mut v = Vec::with_capacity(MAX_QUADS * 6);
    for q in 0..MAX_QUADS as u16 {
        let b = q * 4;
        v.extend_from_slice(&[b, b + 1, b + 2, b + 2, b + 1, b + 3]);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contains(px: f32, py: f32, b: (f32, f32, f32, f32)) -> bool {
        px >= b.0 && py >= b.1 && px < b.0 + b.2 && py < b.1 + b.3
    }

    /// Покрытие SDF как в шейдере: углы solid должны быть строго внутри (sd <= -1).
    fn sd(px: f32, py: f32, x: f32, y: f32, w: f32, h: f32, rad: [f32; 4]) -> f32 {
        let p = (px - (x + w / 2.0), py - (y + h / 2.0));
        let r = if p.0 > 0.0 {
            if p.1 > 0.0 { rad[2] } else { rad[1] }
        } else if p.1 > 0.0 {
            rad[3]
        } else {
            rad[0]
        };
        let qx = p.0.abs() - w / 2.0 + r;
        let qy = p.1.abs() - h / 2.0 + r;
        qx.max(qy).min(0.0) + (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() - r
    }

    fn assert_cover(x: f32, y: f32, w: f32, h: f32, rad: [f32; 4]) {
        let s = rrect_opaque_split(x, y, w, h, rad).expect("ожидалось разбиение");
        let rad = {
            let m = w.min(h) / 2.0;
            rad.map(|v| v.clamp(0.0, m))
        };
        let mut t = y - 1.0 + 0.25;
        while t < y + h + 1.0 {
            let mut u = x - 1.0 + 0.25;
            while u < x + w + 1.0 {
                let mut nb = 0;
                for i in 0..s.n {
                    if contains(u, t, s.bands[i]) {
                        nb += 1;
                    }
                }
                let inn = contains(u, t, s.solid);
                assert!(nb <= 1, "полосы пересеклись в ({u},{t})");
                assert!(nb + usize::from(inn) >= 1, "дыра в ({u},{t})");
                if inn {
                    let d = sd(u, t, x, y, w, h, rad);
                    assert!(d <= -0.5, "solid вылез в AA, sd={d} в ({u},{t})");
                }
                u += 0.5;
            }
            t += 0.5;
        }
    }

    #[test]
    fn opaque_rrect_split_no_holes() {
        assert_cover(0.0, 0.0, 100.0, 80.0, [10.0; 4]);
        assert_cover(0.5, 1.5, 90.0, 40.0, [0.0; 4]);
        assert_cover(3.0, 4.0, 120.0, 70.0, [20.0, 4.0, 0.0, 8.0]);
        assert!(rrect_opaque_split(0.0, 0.0, 30.0, 30.0, [15.0; 4]).is_none());
    }
}
