// zwlr_screencopy_frame_v1: Flags::YInvert. Переворот только если флаг истинен:
// строка 0 протокола становится нижней строкой pixmap. После cdef409 композитор
// шлёт Flags::empty() (буфер уже сверху вниз). Флаг не подменяем и не игнорируем.

use std::collections::HashMap;

use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fmt {
    Xrgb,
    Argb,
}

pub struct Spec {
    pub width: u32,
    pub height: u32,
    pub stride: u32, // байт на строку, >= width*4
    pub fmt: Fmt,
    pub y_invert: bool,
}

/// None если размеры нулевые, stride короткий или buf короче height*stride.
pub fn decode(spec: &Spec, buf: &[u8]) -> Option<Pixmap> {
    if spec.width == 0 || spec.height == 0 {
        return None;
    }
    let row = spec.width.checked_mul(4)?;
    if spec.stride < row {
        return None;
    }
    let height = usize::try_from(spec.height).ok()?;
    let stride = usize::try_from(spec.stride).ok()?;
    let need = height.checked_mul(stride)?;
    if buf.len() < need {
        return None;
    }
    let width = spec.width as usize;
    let mut pm = Pixmap::new(spec.width, spec.height)?;
    let dst = pm.data_mut();
    for y in 0..height {
        let src_y = if spec.y_invert { height - 1 - y } else { y };
        let src_off = src_y * stride;
        let dst_off = y * width * 4;
        for x in 0..width {
            let s = src_off + x * 4;
            let d = dst_off + x * 4;
            // Little-endian Xrgb8888/Argb8888: байты B, G, R, x/A.
            let (r, g, b, a) = match spec.fmt {
                Fmt::Xrgb => (buf[s + 2], buf[s + 1], buf[s], 255),
                Fmt::Argb => {
                    let a = buf[s + 3];
                    (premul(buf[s + 2], a), premul(buf[s + 1], a), premul(buf[s], a), a)
                }
            };
            dst[d] = r;
            dst[d + 1] = g;
            dst[d + 2] = b;
            dst[d + 3] = a;
        }
    }
    Some(pm)
}

fn premul(c: u8, a: u8) -> u8 {
    match a {
        0 => 0,
        255 => c,
        _ => ((u16::from(c) * u16::from(a)) / 255) as u8,
    }
}

/// Вписать кадр в лунку карточки (cover): заполнить dw×dh, лишнее обрезать по центру.
/// dw/dh < 2 или пустой src → None.
pub fn fit_cover(src: &Pixmap, dw: u32, dh: u32) -> Option<Pixmap> {
    if dw < 2 || dh < 2 || src.width() == 0 || src.height() == 0 {
        return None;
    }
    let mut out = Pixmap::new(dw, dh)?;
    let k = (dw as f32 / src.width() as f32).max(dh as f32 / src.height() as f32);
    let (ox, oy) = ((dw as f32 - src.width() as f32 * k) / 2.0, (dh as f32 - src.height() as f32 * k) / 2.0);
    let paint = PixmapPaint { quality: FilterQuality::Bilinear, ..Default::default() };
    out.draw_pixmap(0, 0, src.as_ref(), &paint, Transform::from_translate(ox, oy).pre_scale(k, k), None);
    Some(out)
}

#[derive(Default)]
pub struct Store {
    // app_id → кадр
    frames: HashMap<String, Pixmap>,
}

impl Store {
    pub fn insert(&mut self, app_id: &str, pm: Pixmap) {
        self.frames.insert(app_id.to_owned(), pm);
    }

    pub fn get(&self, app_id: &str) -> Option<&Pixmap> {
        self.frames.get(app_id)
    }

    pub fn remove(&mut self, app_id: &str) {
        self.frames.remove(app_id);
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// После перестройки списка окон: оставить только эти app_id.
    pub fn retain_ids(&mut self, ids: &[String]) {
        self.frames.retain(|id, _| ids.contains(id));
    }
}

/// Копия кадра: `Pixmap` в крошечном skia не всегда `Clone` в той версии, что в дереве.
pub fn clone_pm(pm: &Pixmap) -> Option<Pixmap> {
    let size = tiny_skia::IntSize::from_wh(pm.width(), pm.height())?;
    Pixmap::from_vec(pm.data().to_vec(), size)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(width: u32, height: u32, stride: u32, fmt: Fmt, y_invert: bool) -> Spec {
        Spec { width, height, stride, fmt, y_invert }
    }

    fn rgba(pm: &Pixmap, x: u32, y: u32) -> (u8, u8, u8, u8) {
        let p = pm.pixel(x, y).expect("px");
        (p.red(), p.green(), p.blue(), p.alpha())
    }

    /// 2×2 Xrgb, stride 8. Пиксель (0,0): байты 0,0,255,0.
    fn red_corner() -> Vec<u8> {
        let mut buf = vec![0u8; 16];
        buf[2] = 255;
        buf
    }

    #[test]
    fn xrgb_top_left_without_invert() {
        let pm = decode(&spec(2, 2, 8, Fmt::Xrgb, false), &red_corner()).expect("frame");
        assert_eq!(rgba(&pm, 0, 0), (255, 0, 0, 255));
        assert_eq!(rgba(&pm, 0, 1).0, 0);
    }

    #[test]
    fn y_invert_puts_row0_at_bottom() {
        let pm = decode(&spec(2, 2, 8, Fmt::Xrgb, true), &red_corner()).expect("frame");
        assert_eq!(rgba(&pm, 0, 0).0, 0);
        assert_eq!(rgba(&pm, 0, 1), (255, 0, 0, 255));
    }

    #[test]
    fn stride_tail_is_not_a_pixel() {
        // width 2, stride 16: второй пиксель — нули в первых 8 байтах, хвост 0xFF.
        let mut buf = vec![0xFFu8; 32];
        buf[..8].fill(0);
        buf[2] = 255;
        let pm = decode(&spec(2, 2, 16, Fmt::Xrgb, false), &buf).expect("frame");
        assert_eq!(rgba(&pm, 0, 0), (255, 0, 0, 255));
        assert_eq!(rgba(&pm, 1, 0), (0, 0, 0, 255));
    }

    #[test]
    fn short_buffer_is_none() {
        assert!(decode(&spec(2, 2, 8, Fmt::Xrgb, false), &[0u8; 15]).is_none());
        assert!(decode(&spec(0, 2, 8, Fmt::Xrgb, false), &[0u8; 32]).is_none());
        assert!(decode(&spec(2, 0, 8, Fmt::Xrgb, false), &[0u8; 32]).is_none());
        assert!(decode(&spec(2, 2, 7, Fmt::Xrgb, false), &[0u8; 32]).is_none());
    }

    #[test]
    fn argb_zero_alpha_is_zero_pixel() {
        let buf = [9u8, 8, 7, 0];
        let pm = decode(&spec(1, 1, 4, Fmt::Argb, false), &buf).expect("frame");
        assert_eq!(rgba(&pm, 0, 0), (0, 0, 0, 0));
    }

    #[test]
    fn retain_ids_drops_foreign() {
        let mut store = Store::default();
        store.insert("mine", Pixmap::new(2, 2).expect("pm"));
        store.insert("other", Pixmap::new(2, 2).expect("pm"));
        assert_eq!(store.len(), 2);
        store.retain_ids(&["mine".to_string()]);
        assert!(store.get("other").is_none());
        assert!(store.get("mine").is_some());
        assert_eq!(store.len(), 1);
        store.remove("mine");
        assert!(store.is_empty());
    }

    #[test]
    fn fit_cover_fills_well_px() {
        let mut src = Pixmap::new(4, 8).expect("pixmap");
        src.fill(tiny_skia::Color::from_rgba8(200, 10, 10, 255));
        assert!(fit_cover(&src, 1, 10).is_none());
        let out = fit_cover(&src, 20, 10).expect("cover");
        assert_eq!((out.width(), out.height()), (20, 10));
        // cover, не contain: x=6 у contain пустой (картинка с x≈7.5), у cover занят
        let a = out.pixel(6, 5).expect("px").alpha();
        assert!(a > 200, "alpha={a}");
    }
}
