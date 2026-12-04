//! Размер экрана для режимов БЕЗ Wayland (N9_DUMP, тесты, эталоны).
//!
//! В живой работе размер окна берётся ТОЛЬКО из xdg configure / layer-surface configure,
//! wl_output (режим вывода) и wp_fractional_scale; ничего отсюда там не используется.
//!
//! Факт с телефона (25.10): панель 1080×2244, масштаб 2.75 ⇒ 393×816 dp (снимок экрана 1080×2242).
//! Переопределение для кадров: `N9_SIZE=1080x2340` (WxH, физические px) или `N9_PANEL_W` / `N9_PANEL_H`,
//! масштаб `N9_SCALE`.

/// Физическая ширина панели Meizu Note 9.
pub const PANEL_W: u32 = 1080;
/// Физическая высота панели Meizu Note 9 (режим wl_output; НЕ 2340).
pub const PANEL_H: u32 = 2244;
/// Логический масштаб оболочки.
pub const SCALE: f32 = 2.75;

/// Разбор «WxH» (допускает ×/X). Нули и мусор отвергаются.
pub fn parse_size(s: &str) -> Option<(u32, u32)> {
    let s = s.trim().replace(['×', 'X'], "x");
    let (a, b) = s.split_once('x')?;
    let (w, h) = (a.trim().parse::<u32>().ok()?, b.trim().parse::<u32>().ok()?);
    (w >= 16 && h >= 16 && w <= 16384 && h <= 16384).then_some((w, h))
}

fn pick(size: Option<&str>, w: Option<&str>, h: Option<&str>) -> (u32, u32) {
    if let Some(s) = size.and_then(parse_size) {
        return s;
    }
    let num = |v: Option<&str>, d: u32| v.and_then(|s| s.trim().parse::<u32>().ok()).filter(|n| (16..=16384).contains(n)).unwrap_or(d);
    (num(w, PANEL_W), num(h, PANEL_H))
}

/// Физический размер кадра в режимах без Wayland.
pub fn dump_size() -> (u32, u32) {
    let g = |k: &str| std::env::var(k).ok();
    pick(g("N9_SIZE").as_deref(), g("N9_PANEL_W").as_deref(), g("N9_PANEL_H").as_deref())
}

/// Масштаб для кадров: N9_SCALE или 2.75.
pub fn dump_scale() -> f32 {
    std::env::var("N9_SCALE").ok().and_then(|s| s.parse::<f32>().ok()).filter(|s| s.is_finite() && *s > 0.0).unwrap_or(SCALE)
}

/// Логический размер (dp) для кадров: dump_size / dump_scale. Для 1080×2244 при 2.75 = 392.7 × 816.
pub fn dump_logical() -> (f32, f32) {
    let (w, h) = dump_size();
    let s = dump_scale();
    (w as f32 / s, h as f32 / s)
}

/// Логический размер, как его сообщает композитор: целые dp (393×816 для панели).
pub fn logical_int(pw: u32, ph: u32, scale: f32) -> (u32, u32) {
    ((pw as f32 / scale).round() as u32, (ph as f32 / scale).round() as u32)
}

/// Всё для кадра без Wayland: (физ. ширина, физ. высота, масштаб, логич. ширина, логич. высота) —
/// логический размер целыми dp, как его присылает композитор в configure.
pub fn dump_geometry() -> (u32, u32, f32, u32, u32) {
    let (pw, ph) = dump_size();
    let s = dump_scale();
    let (lw, lh) = logical_int(pw, ph, s);
    (pw, ph, s, lw, lh)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn default_is_real_panel() {
        assert_eq!(pick(None, None, None), (1080, 2244));
        assert_eq!(logical_int(1080, 2244, 2.75), (393, 816));
        assert_eq!(2244.0 / 2.75, 816.0);
    }
    #[test]
    fn overrides() {
        assert_eq!(pick(Some("1080x2340"), None, None), (1080, 2340));
        assert_eq!(pick(Some("1080×2242"), None, None), (1080, 2242));
        assert_eq!(pick(None, None, Some("2244")), (1080, 2244));
        assert_eq!(pick(Some("0x0"), None, Some("bad")), (1080, 2244));
        assert_eq!(pick(Some("abc"), Some("720"), Some("1520")), (720, 1520));
    }
}
