//! Render elements for compositor-drawn Recents pieces ([`crate::shell::Decor`]).
//!
//! Solid fills are `SolidColorRenderElement`s with a stable id per key: the
//! damage tracker repaints only what moved or changed colour. Text, the pill
//! and the corner masks are small memory textures, cached by content.
//! Text is rasterized with fontdue (MIT/Apache/Zlib) at the panel pixel size,
//! so it is crisp at 2.75×; without a font the text is simply not drawn.

use std::{
    any::{Any, TypeId},
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
};

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            element::{
                solid::SolidColorRenderElement,
                texture::{TextureBuffer, TextureRenderElement},
                Id, Kind,
            },
            utils::CommitCounter,
            Color32F, ImportAll, ImportMem, Renderer,
        },
    },
    utils::{Logical, Physical, Point, Rectangle, Size, Transform},
};

use crate::{render::N9RenderElement, shell::Decor};

const PILL_PRESSED: [f32; 3] = [0xdc as f32 / 255.0, 0xde as f32 / 255.0, 0xe0 as f32 / 255.0];
const PILL_BORDER: [f32; 3] = [0xc4 as f32 / 255.0, 0xc8 as f32 / 255.0, 0xcc as f32 / 255.0];
const CACHE_MAX: usize = 256;

thread_local! {
    static SOLIDS: RefCell<HashMap<String, (Id, CommitCounter, [f32; 4])>> = RefCell::new(HashMap::new());
    static TEXTURES: RefCell<Lru<(TypeId, String), Box<dyn Any>>> = RefCell::new(Lru::new(CACHE_MAX));
    static FONT: Option<Rc<fontdue::Font>> = load_font().map(Rc::new);
}

/// Logical rectangle to the panel pixel grid (edges rounded, not size).
pub fn phys_rect(rect: Rectangle<f64, Logical>, scale: f64) -> Rectangle<i32, Physical> {
    let x0 = (rect.loc.x * scale).round() as i32;
    let y0 = (rect.loc.y * scale).round() as i32;
    let x1 = ((rect.loc.x + rect.size.w) * scale).round() as i32;
    let y1 = ((rect.loc.y + rect.size.h) * scale).round() as i32;
    Rectangle::new(Point::from((x0, y0)), Size::from(((x1 - x0).max(0), (y1 - y0).max(0))))
}

/// Front-to-back elements for one decoration, appended to `out`.
pub fn push_decor<R>(renderer: &mut R, decor: &Decor, scale: f64, out: &mut Vec<N9RenderElement<R>>)
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Clone + 'static,
{
    match decor {
        Decor::Fill { key, rect, rgb, alpha } => {
            let geometry = phys_rect(*rect, scale);
            if geometry.size.w > 0 && geometry.size.h > 0 && *alpha > 0.0 {
                out.push(N9RenderElement::Solid(solid(key, geometry, *rgb, *alpha)));
            }
        }
        Decor::Corners { key: _, rect, radius, rgb, alpha } => {
            let r = (radius * scale).round() as i32;
            let geometry = phys_rect(*rect, scale);
            let r = r.min(geometry.size.w / 2).min(geometry.size.h / 2);
            if r < 1 {
                return;
            }
            let corners = [
                (0u8, geometry.loc.x, geometry.loc.y),
                (1, geometry.loc.x + geometry.size.w - r, geometry.loc.y),
                (2, geometry.loc.x, geometry.loc.y + geometry.size.h - r),
                (3, geometry.loc.x + geometry.size.w - r, geometry.loc.y + geometry.size.h - r),
            ];
            for (corner, x, y) in corners {
                let tex_key = format!("corner:{corner}:{r}:{rgb:?}");
                let Some(buffer) = texture(renderer, &tex_key, || corner_mask(corner, r, *rgb)) else {
                    continue;
                };
                out.push(N9RenderElement::Texture(texture_element(&buffer, Point::from((x, y)), r, r, scale, *alpha)));
            }
        }
        Decor::Shadow { key: _, rect, radius, alpha } => {
            push_shadow(renderer, *rect, *radius, scale, *alpha, out);
        }
        Decor::Text { key: _, text, size, cx, y, max_w, rgb, alpha } => {
            let px = (size * scale).round().max(4.0) as f32;
            let max_px = (max_w * scale).floor().max(1.0) as i32;
            let tex_key = format!("text:{text}:{px}:{max_px}:{rgb:?}");
            let Some(raster) = with_font(|font| text_line(font, text, px, max_px, *rgb)) else {
                return;
            };
            // Centre on the unpadded width, then pad so the texture maps 1:1.
            let x = (cx * scale).round() as i32 - raster.w / 2;
            let (pw, ph) = (pad_px(raster.w, scale), pad_px(raster.h, scale));
            let raster = pad_raster(raster, pw, ph);
            let (w, h) = (raster.w, raster.h);
            let Some(buffer) = texture(renderer, &tex_key, move || Some(raster)) else {
                return;
            };
            let y = (y * scale).round() as i32;
            out.push(N9RenderElement::Texture(texture_element(&buffer, Point::from((x, y)), w, h, scale, *alpha)));
        }
        Decor::Pill { rect, label, pressed, alpha } => {
            let geometry = phys_rect(*rect, scale);
            let (w, h) = (geometry.size.w, geometry.size.h);
            if w < 2 || h < 2 {
                return;
            }
            let px = (15.0 * scale).round() as f32;
            let tex_key = format!("pill:{label}:{w}x{h}:{pressed}:{px}");
            let label = label.clone();
            let pressed = *pressed;
            let Some(buffer) = texture(renderer, &tex_key, move || Some(pill(w, h, &label, pressed, px))) else {
                return;
            };
            out.push(N9RenderElement::Texture(texture_element(&buffer, geometry.loc, w, h, scale, *alpha)));
        }
    }
}

/// Стрелка курсора, логический размер [`CURSOR_LOGICAL`].
pub const CURSOR_LOGICAL: f64 = 20.0;

/// Встроенная стрелка (остриё в `tip`), когда клиент просит именованный курсор
/// или курсор над оболочкой. Тема курсоров не грузится: одна стрелка Breeze-вида.
pub fn push_cursor<R>(renderer: &mut R, tip: Point<f64, Logical>, scale: f64, out: &mut Vec<N9RenderElement<R>>)
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Clone + 'static,
{
    let px = (CURSOR_LOGICAL * scale).round().max(8.0) as i32;
    let size = pad_px(px, scale);
    let Some(buffer) = texture(renderer, &format!("cursor:{size}"), || Some(cursor_arrow(size))) else {
        return;
    };
    let loc = tip.to_physical(scale);
    let loc = Point::from((loc.x.round() as i32, loc.y.round() as i32));
    out.push(N9RenderElement::Texture(texture_element(&buffer, loc, size, size, scale, 1.0)));
}

/// Стрелка `size`×`size`: чёрная с белой обводкой, остриё в (0,0).
/// Контур — многоугольник в долях размера, заливка по чётности пересечений.
pub fn cursor_arrow(size: i32) -> Raster {
    let s = f64::from(size.max(1));
    // Классическая стрелка: остриё, вниз по левому краю, хвостик, вправо.
    let poly: [(f64, f64); 7] = [
        (0.0, 0.0),
        (0.0, 0.86),
        (0.22, 0.66),
        (0.36, 0.98),
        (0.50, 0.92),
        (0.36, 0.61),
        (0.62, 0.61),
    ];
    let pts: Vec<(f64, f64)> = poly.iter().map(|(x, y)| (x * s * 0.95 + 0.5, y * s * 0.95 + 0.5)).collect();
    let border = (s / 14.0).max(1.0);
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            let (px, py) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
            if !point_in_poly(px, py, &pts) {
                continue;
            }
            let edge = edge_distance(px, py, &pts);
            let v = if edge < border { 255u8 } else { 0x23 };
            let i = ((y * size + x) * 4) as usize;
            rgba[i..i + 4].copy_from_slice(&[v, v, v, 255]);
        }
    }
    Raster { w: size, h: size, rgba }
}

fn point_in_poly(x: f64, y: f64, pts: &[(f64, f64)]) -> bool {
    let mut inside = false;
    let mut j = pts.len() - 1;
    for i in 0..pts.len() {
        let (xi, yi) = pts[i];
        let (xj, yj) = pts[j];
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn edge_distance(x: f64, y: f64, pts: &[(f64, f64)]) -> f64 {
    let mut best = f64::MAX;
    let mut j = pts.len() - 1;
    for i in 0..pts.len() {
        let (ax, ay) = pts[j];
        let (bx, by) = pts[i];
        let (dx, dy) = (bx - ax, by - ay);
        let len2 = dx * dx + dy * dy;
        let t = if len2 > 0.0 { (((x - ax) * dx + (y - ay) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
        let (cx, cy) = (ax + t * dx - x, ay + t * dy - y);
        best = best.min((cx * cx + cy * cy).sqrt());
        j = i;
    }
    best
}

/// Blur reach and vertical offset of card shadows, dp.
pub const SHADOW_BLUR: f64 = 14.0;
pub const SHADOW_DY: f64 = 4.0;
const SHADOW_PEAK: f32 = 0.30;

/// Whole-dp pieces of the nine-slice, as (x0, y0, x1, y1) logical edges.
/// None when the card is too small for corner pieces.
pub fn shadow_layout(rect: Rectangle<f64, Logical>, radius: f64) -> Option<([f64; 4], i32)> {
    let lc = (SHADOW_BLUR + radius).ceil() as i32;
    let x0 = (rect.loc.x - SHADOW_BLUR).floor();
    let y0 = (rect.loc.y - SHADOW_BLUR + SHADOW_DY).floor();
    let x1 = (rect.loc.x + rect.size.w + SHADOW_BLUR).ceil();
    let y1 = (rect.loc.y + rect.size.h + SHADOW_BLUR + SHADOW_DY).ceil();
    if x1 - x0 < f64::from(2 * lc) || y1 - y0 < f64::from(2 * lc) {
        return None;
    }
    Some(([x0, y0, x1, y1], lc))
}

fn push_shadow<R>(
    renderer: &mut R,
    rect: Rectangle<f64, Logical>,
    radius: f64,
    scale: f64,
    alpha: f32,
    out: &mut Vec<N9RenderElement<R>>,
) where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Clone + 'static,
{
    let Some(([x0, y0, x1, y1], lc)) = shadow_layout(rect, radius) else {
        return;
    };
    let cpx = (f64::from(lc) * scale).round() as i32;
    let mpx = SHADOW_BLUR * scale;
    let rpx = radius * scale;
    let key = format!("shadow:{cpx}:{mpx:.1}:{rpx:.1}");
    let Some(buffer) = texture(renderer, &key, || shadow_texture(cpx, mpx, rpx)) else {
        return;
    };
    let n = 2 * cpx + 2;
    let lcf = f64::from(lc);
    let xs = [x0, x0 + lcf, x1 - lcf, x1];
    let ys = [y0, y0 + lcf, y1 - lcf, y1];
    let sx = [0, cpx, cpx + 2, n];
    let sy = [0, cpx, cpx + 2, n];
    for j in 0..3 {
        for i in 0..3 {
            let (dw, dh) = (xs[i + 1] - xs[i], ys[j + 1] - ys[j]);
            if dw < 0.5 || dh < 0.5 {
                continue;
            }
            let src = Rectangle::<f64, Logical>::new(
                Point::from((f64::from(sx[i]), f64::from(sy[j]))),
                Size::from((f64::from(sx[i + 1] - sx[i]), f64::from(sy[j + 1] - sy[j]))),
            );
            let loc = Point::<f64, Physical>::from(((xs[i] * scale).round(), (ys[j] * scale).round()));
            let size = Size::<i32, Logical>::from((dw as i32, dh as i32));
            out.push(N9RenderElement::Texture(TextureRenderElement::from_texture_buffer(
                loc,
                &buffer,
                Some(alpha.clamp(0.0, 1.0)),
                Some(src),
                Some(size),
                Kind::Unspecified,
            )));
        }
    }
}

/// Square `2·c+2` texture: a rounded rectangle inset by `margin` px, blurred
/// over `margin` px (smooth falloff of its signed distance). Premultiplied black.
pub fn shadow_texture(c: i32, margin: f64, radius: f64) -> Option<Raster> {
    if c < 2 {
        return None;
    }
    let n = (2 * c + 2) as usize;
    let half = n as f64 / 2.0;
    let inner = half - margin - radius;
    let mut rgba = vec![0u8; n * n * 4];
    for j in 0..n {
        for i in 0..n {
            let qx = ((i as f64 + 0.5 - half).abs() - inner).max(0.0);
            let qy = ((j as f64 + 0.5 - half).abs() - inner).max(0.0);
            let d = (qx * qx + qy * qy).sqrt() - radius;
            let u = ((d + margin) / (2.0 * margin)).clamp(0.0, 1.0);
            let falloff = 1.0 - u * u * (3.0 - 2.0 * u);
            put(&mut rgba[(j * n + i) * 4..][..4], [0.0; 3], SHADOW_PEAK * falloff as f32);
        }
    }
    Some(Raster { w: n as i32, h: n as i32, rgba })
}

fn solid(key: &str, geometry: Rectangle<i32, Physical>, rgb: [f32; 3], alpha: f32) -> SolidColorRenderElement {
    let a = alpha.clamp(0.0, 1.0);
    let color = [rgb[0] * a, rgb[1] * a, rgb[2] * a, a];
    let (id, commit) = SOLIDS.with(|solids| {
        let mut solids = solids.borrow_mut();
        if solids.len() > CACHE_MAX * 4 {
            solids.clear();
        }
        let entry = solids
            .entry(key.to_string())
            .or_insert_with(|| (Id::new(), CommitCounter::default(), color));
        if entry.2 != color {
            entry.1.increment();
            entry.2 = color;
        }
        (entry.0.clone(), entry.1)
    });
    SolidColorRenderElement::new(
        id,
        geometry,
        commit,
        Color32F::new(color[0], color[1], color[2], color[3]),
        Kind::Unspecified,
    )
}

/// `w`×`h` panel pixels at `loc`, drawn 1:1 (see [`fit_logical`]).
fn texture_element<T: smithay::backend::renderer::Texture + Clone + 'static>(
    buffer: &TextureBuffer<T>,
    loc: Point<i32, Physical>,
    w: i32,
    h: i32,
    scale: f64,
    alpha: f32,
) -> TextureRenderElement<T> {
    let logical = fit_logical(w, h, scale);
    TextureRenderElement::from_texture_buffer(
        loc.to_f64(),
        buffer,
        Some(alpha.clamp(0.0, 1.0)),
        Some(Rectangle::from_size(Size::from((f64::from(w), f64::from(h))))),
        Some(logical),
        Kind::Unspecified,
    )
}

/// Logical size whose physical size is exactly `w`×`h` px at `scale`.
/// Textures are padded by [`pad_px`] so this is exact.
fn fit_logical(w: i32, h: i32, scale: f64) -> Size<i32, Logical> {
    let s = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    Size::from(((f64::from(w) / s).round() as i32, (f64::from(h) / s).round() as i32))
}

/// Smallest width ≥ `w` px that is a whole number of logical units at `scale`.
pub fn pad_px(w: i32, scale: f64) -> i32 {
    let s = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    let l = (f64::from(w) / s - 1e-9).ceil();
    ((l * s).round() as i32).max(w)
}

/// Grow a raster to `w`×`h` with transparent pixels on the right and bottom.
fn pad_raster(raster: Raster, w: i32, h: i32) -> Raster {
    if raster.w == w && raster.h == h {
        return raster;
    }
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    let row = (raster.w * 4) as usize;
    for y in 0..raster.h.min(h) as usize {
        let src = y * row;
        let dst = y * (w * 4) as usize;
        rgba[dst..dst + row].copy_from_slice(&raster.rgba[src..src + row]);
    }
    Raster { w, h, rgba }
}

/// Premultiplied RGBA8 (memory R,G,B,A) raster.
pub struct Raster {
    pub w: i32,
    pub h: i32,
    pub rgba: Vec<u8>,
}

fn texture<R, F>(renderer: &mut R, key: &str, make: F) -> Option<TextureBuffer<R::TextureId>>
where
    R: Renderer + ImportMem,
    R::TextureId: Clone + 'static,
    F: FnOnce() -> Option<Raster>,
{
    let cache_key = (TypeId::of::<R::TextureId>(), key.to_string());
    let hit = TEXTURES.with(|cache| {
        cache
            .borrow_mut()
            .get(&cache_key)
            .and_then(|entry| entry.downcast_ref::<TextureBuffer<R::TextureId>>())
            .cloned()
    });
    if hit.is_some() {
        return hit;
    }
    let raster = make()?;
    if raster.w <= 0 || raster.h <= 0 {
        return None;
    }
    let buffer = TextureBuffer::from_memory(
        renderer,
        &raster.rgba,
        Fourcc::Abgr8888,
        (raster.w, raster.h),
        false,
        1,
        Transform::Normal,
        None,
    )
    .map_err(|err| tracing::warn!("decor texture: {err:?}"))
    .ok()?;
    TEXTURES.with(|cache| cache.borrow_mut().insert(cache_key, Box::new(buffer.clone())));
    Some(buffer)
}

/// Кэш с вытеснением самого давно использованного. Записей мало (сотни):
/// поиск старейшей перебором дешевле лишних структур.
struct Lru<K, V> {
    cap: usize,
    clock: u64,
    map: HashMap<K, (u64, V)>,
}

impl<K: std::hash::Hash + Eq, V> Lru<K, V> {
    fn new(cap: usize) -> Self {
        Self { cap: cap.max(1), clock: 0, map: HashMap::new() }
    }

    fn get(&mut self, key: &K) -> Option<&V> {
        self.clock += 1;
        let clock = self.clock;
        self.map.get_mut(key).map(|entry| {
            entry.0 = clock;
            &entry.1
        })
    }

    fn insert(&mut self, key: K, value: V) {
        self.clock += 1;
        if !self.map.contains_key(&key) && self.map.len() >= self.cap {
            self.evict_oldest();
        }
        self.map.insert(key, (self.clock, value));
    }

    fn evict_oldest(&mut self) {
        let Some(oldest) = self.map.values().map(|(used, _)| *used).min() else {
            return;
        };
        self.map.retain(|_, (used, _)| *used != oldest);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.map.len()
    }
}

// ---------------------------------------------------------------- rasters

/// Mask outside a quarter circle of radius `r`. corner: 0 TL, 1 TR, 2 BL, 3 BR.
pub fn corner_mask(corner: u8, r: i32, rgb: [f32; 3]) -> Option<Raster> {
    if r < 1 {
        return None;
    }
    let n = r as usize;
    let mut rgba = vec![0u8; n * n * 4];
    let rf = f64::from(r);
    for j in 0..n {
        for i in 0..n {
            // Circle centre at the inner corner of this mask.
            let cx = if corner % 2 == 0 { rf } else { 0.0 };
            let cy = if corner < 2 { rf } else { 0.0 };
            let dx = i as f64 + 0.5 - cx;
            let dy = j as f64 + 0.5 - cy;
            let outside = ((dx * dx + dy * dy).sqrt() - rf + 0.5).clamp(0.0, 1.0);
            let p = (j * n + i) * 4;
            put(&mut rgba[p..p + 4], rgb, outside as f32);
        }
    }
    Some(Raster { w: r, h: r, rgba })
}

fn put(px: &mut [u8], rgb: [f32; 3], a: f32) {
    let a = a.clamp(0.0, 1.0);
    px[0] = (rgb[0] * a * 255.0).round() as u8;
    px[1] = (rgb[1] * a * 255.0).round() as u8;
    px[2] = (rgb[2] * a * 255.0).round() as u8;
    px[3] = (a * 255.0).round() as u8;
}

/// Source-over a premultiplied pixel onto `px`.
fn over(px: &mut [u8], rgb: [f32; 3], a: f32) {
    let a = a.clamp(0.0, 1.0);
    for c in 0..3 {
        let dst = f32::from(px[c]) / 255.0;
        px[c] = ((rgb[c] * a + dst * (1.0 - a)) * 255.0).round() as u8;
    }
    let da = f32::from(px[3]) / 255.0;
    px[3] = ((a + da * (1.0 - a)) * 255.0).round() as u8;
}

fn load_font() -> Option<fontdue::Font> {
    let mut paths: Vec<std::path::PathBuf> = Vec::new();
    if let Some(path) = std::env::var_os("N9_FONT") {
        paths.push(path.into());
    }
    for path in [
        "/usr/share/fonts/noto/NotoSans-Medium.ttf",
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Medium.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ] {
        paths.push(path.into());
    }
    for path in paths {
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        match fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()) {
            Ok(font) => {
                tracing::debug!(path = %path.display(), "recents font");
                return Some(font);
            }
            Err(err) => tracing::warn!(path = %path.display(), "font: {err}"),
        }
    }
    tracing::warn!("no font for Recents labels; text is not drawn");
    None
}

fn with_font<T>(f: impl FnOnce(&fontdue::Font) -> Option<T>) -> Option<T> {
    let font = FONT.with(|font| font.clone())?;
    f(&font)
}

/// Fit `text` into `max_px`, cutting with «…». Returns the kept string and its width.
pub fn ellipsize(font: &fontdue::Font, text: &str, px: f32, max_px: i32) -> (String, i32) {
    let width = |s: &str| -> f32 { s.chars().map(|ch| font.metrics(ch, px).advance_width).sum() };
    let full = width(text);
    if full.ceil() as i32 <= max_px {
        return (text.to_string(), full.ceil() as i32);
    }
    let dots = width("…");
    let mut kept: Vec<char> = text.chars().collect();
    while !kept.is_empty() {
        kept.pop();
        let s: String = kept.iter().collect::<String>().trim_end().to_string();
        let w = width(&s) + dots;
        if w.ceil() as i32 <= max_px {
            return (format!("{s}…"), w.ceil() as i32);
        }
    }
    (String::new(), 0)
}

/// Draw `text` with its pen at (`x0`, baseline `base`) onto an RGBA canvas.
fn draw_text(font: &fontdue::Font, canvas: &mut Raster, text: &str, px: f32, x0: f32, base: f32, rgb: [f32; 3]) {
    let mut pen = x0;
    for ch in text.chars() {
        let (metrics, coverage) = font.rasterize(ch, px);
        let gx = (pen + metrics.xmin as f32).round() as i32;
        let gy = (base - metrics.height as f32 - metrics.ymin as f32).round() as i32;
        for row in 0..metrics.height {
            for col in 0..metrics.width {
                let a = f32::from(coverage[row * metrics.width + col]) / 255.0;
                if a <= 0.0 {
                    continue;
                }
                let x = gx + col as i32;
                let y = gy + row as i32;
                if x < 0 || y < 0 || x >= canvas.w || y >= canvas.h {
                    continue;
                }
                let p = ((y * canvas.w + x) * 4) as usize;
                over(&mut canvas.rgba[p..p + 4], rgb, a);
            }
        }
        pen += metrics.advance_width;
    }
}

/// One line of text, ellipsized to `max_px`.
pub fn text_line(font: &fontdue::Font, text: &str, px: f32, max_px: i32, rgb: [f32; 3]) -> Option<Raster> {
    let (line, width) = ellipsize(font, text, px, max_px);
    if line.is_empty() || width <= 0 {
        return None;
    }
    let lm = font.horizontal_line_metrics(px)?;
    let h = (lm.ascent - lm.descent).ceil() as i32 + 2;
    let w = width + 2;
    let mut canvas = Raster { w, h, rgba: vec![0; (w * h * 4) as usize] };
    draw_text(font, &mut canvas, &line, px, 1.0, 1.0 + lm.ascent, rgb);
    Some(canvas)
}

/// Rounded «Закрыть все» button: fill, 1 px border, centred label.
pub fn pill(w: i32, h: i32, label: &str, pressed: bool, px: f32) -> Raster {
    let mut canvas = Raster { w, h, rgba: vec![0; (w * h * 4) as usize] };
    let fill = if pressed { PILL_PRESSED } else { crate::shell::colors::TILE };
    let r = f64::from(h) / 2.0;
    for j in 0..h {
        for i in 0..w {
            let x = f64::from(i) + 0.5;
            let y = f64::from(j) + 0.5;
            // Distance from the stadium's spine.
            let sx = x.clamp(r, f64::from(w) - r);
            let d = ((x - sx).powi(2) + (y - r).powi(2)).sqrt();
            let inside = (r - d + 0.5).clamp(0.0, 1.0) as f32;
            if inside <= 0.0 {
                continue;
            }
            let border = (1.0 - ((r - 1.0) - d + 0.5).clamp(0.0, 1.0)) as f32;
            let p = ((j * w + i) * 4) as usize;
            put(&mut canvas.rgba[p..p + 4], fill, inside);
            if border > 0.0 {
                over(&mut canvas.rgba[p..p + 4], PILL_BORDER, border * inside);
            }
        }
    }
    let _ = with_font(|font| {
        let (line, width) = ellipsize(font, label, px, w - h);
        let lm = font.horizontal_line_metrics(px)?;
        let base = (f64::from(h) / 2.0) as f32 + (lm.ascent + lm.descent) / 2.0;
        let x0 = ((w - width) / 2) as f32;
        draw_text(font, &mut canvas, &line, px, x0, base, crate::shell::colors::TEXT);
        Some(())
    });
    canvas
}

#[cfg(test)]
mod tests {
    use super::{corner_mask, cursor_arrow, fit_logical, pad_px, phys_rect, pill, shadow_layout, shadow_texture, Lru, SHADOW_BLUR};

    use smithay::utils::{Logical, Point, Rectangle, Size};

    #[test]
    fn cursor_arrow_tip_is_top_left_with_white_rim_and_dark_body() {
        let a = cursor_arrow(55); // 20 логических × 2.75
        assert_eq!((a.w, a.h), (55, 55));
        let px = |x: i32, y: i32| {
            let i = ((y * a.w + x) * 4) as usize;
            [a.rgba[i], a.rgba[i + 1], a.rgba[i + 2], a.rgba[i + 3]]
        };
        // Остриё в углу: непрозрачная белая обводка.
        assert_eq!(px(1, 2), [255, 255, 255, 255]);
        // Внутри стрелки тёмное тело.
        assert_eq!(px(10, 25)[3], 255);
        assert!(px(10, 25)[0] < 0x40);
        // Справа сверху пусто.
        assert_eq!(px(50, 3)[3], 0);
        // Правый нижний угол пуст.
        assert_eq!(px(54, 54)[3], 0);
    }

    #[test]
    fn corner_mask_is_opaque_at_the_outer_corner_and_clear_inside() {
        let r = 10;
        let tl = corner_mask(0, r, [1.0, 1.0, 1.0]).unwrap();
        assert_eq!(tl.rgba[3], 255, "outer corner pixel masked");
        let inner = ((9 * r + 9) * 4 + 3) as usize;
        assert_eq!(tl.rgba[inner], 0, "pixel next to the card is clear");
        let br = corner_mask(3, r, [1.0, 1.0, 1.0]).unwrap();
        assert_eq!(br.rgba[((9 * r + 9) * 4 + 3) as usize], 255);
        assert_eq!(br.rgba[3], 0);
    }

    #[test]
    fn shadow_texture_is_dark_inside_and_fades_to_clear_at_the_edge() {
        let t = shadow_texture(30, 14.0, 12.0).unwrap();
        let n = t.w as usize;
        let a = |i: usize, j: usize| t.rgba[(j * n + i) * 4 + 3];
        assert!(a(n / 2, n / 2) >= 70, "центр держит пик");
        assert_eq!(a(0, 0), 0, "угол пуст");
        assert_eq!(a(n / 2, 0), 0, "край пуст");
        // Монотонно гаснет от центра к краю по средней линии.
        for i in 1..n / 2 {
            assert!(a(i - 1, n / 2) <= a(i, n / 2));
        }
        // Premultiplied чёрный.
        assert!(t.rgba.chunks(4).all(|p| p[0] == 0 && p[1] == 0 && p[2] == 0));
    }

    #[test]
    fn shadow_layout_snaps_to_whole_dp_and_skips_tiny_cards() {
        let r = Rectangle::<f64, Logical>::new(Point::from((10.3, 100.6)), Size::from((200.4, 300.2)));
        let (e, lc) = shadow_layout(r, 16.0).unwrap();
        assert_eq!(lc, 30);
        assert!(e.iter().all(|v| v.fract() == 0.0));
        assert!(e[0] <= 10.3 - SHADOW_BLUR && e[2] >= 210.7 + SHADOW_BLUR);
        let tiny = Rectangle::<f64, Logical>::new(Point::from((0.0, 0.0)), Size::from((10.0, 10.0)));
        assert!(shadow_layout(tiny, 16.0).is_none());
    }

    #[test]
    fn physical_edges_are_rounded_not_sizes() {
        let rect = Rectangle::<f64, Logical>::new(Point::from((10.2, 0.0)), Size::from((100.0, 50.0)));
        let p = phys_rect(rect, 2.75);
        assert_eq!(p.loc.x, 28);
        assert_eq!(p.loc.x + p.size.w, 303);
        assert_eq!(p.size.h, 138);
    }

    #[test]
    fn padded_sizes_map_back_to_the_same_pixels() {
        for w in [1, 11, 44, 57, 99, 330, 431] {
            let p = pad_px(w, 2.75);
            assert!(p >= w && p - w < 3, "{w} -> {p}");
            let l = fit_logical(p, p, 2.75);
            assert_eq!((f64::from(l.w) * 2.75).round() as i32, p);
        }
    }

    #[test]
    fn lru_evicts_least_recently_used_not_everything() {
        let mut lru = Lru::new(3);
        lru.insert("a", 1);
        lru.insert("b", 2);
        lru.insert("c", 3);
        assert_eq!(lru.get(&"a"), Some(&1));
        lru.insert("d", 4);
        assert_eq!(lru.len(), 3);
        assert_eq!(lru.get(&"b"), None, "b старейшая");
        assert_eq!(lru.get(&"a"), Some(&1));
        assert_eq!(lru.get(&"c"), Some(&3));
        assert_eq!(lru.get(&"d"), Some(&4));
        // Перезапись ключа не вытесняет соседей.
        lru.insert("d", 5);
        assert_eq!(lru.len(), 3);
        assert_eq!(lru.get(&"d"), Some(&5));
    }

    #[test]
    fn pill_has_clear_corners_and_a_filled_middle() {
        let p = pill(120, 40, "", false, 20.0);
        assert_eq!(p.rgba[3], 0);
        let mid = ((20 * 120 + 60) * 4 + 3) as usize;
        assert_eq!(p.rgba[mid], 255);
    }
}
