// Модель шторки: ОДИН лист на весь экран. Палец ведёт лист 1:1, отпускание — твин
// к «открыто» (1) или «закрыто» (0). Промежуточных стадий нет. Без Shell и без отрисовки.

/// Скорость броска (dp/с): быстрее решает направление пальца, а не пройденный путь.
pub const FLING_V: f32 = 350.0;
/// Доля пути листа, после которой отпускание открывает (от закрытого) / не закрывает (от открытого).
pub const OPEN_FRAC: f32 = 0.25;

/// Выезд листа по пальцу. p0 — выезд на момент касания, dy > 0 — вниз, h — высота экрана в dp.
/// Лист (его нижний край) идёт за пальцем один к одному. NaN/inf не паникуют.
pub fn drag(p0: f32, dy: f32, h: f32) -> f32 {
    let p0 = if p0.is_finite() { p0.clamp(0.0, 1.0) } else { 0.0 };
    if !dy.is_finite() || !h.is_finite() || h <= 1.0 {
        return p0;
    }
    (p0 + dy / h).clamp(0.0, 1.0)
}

/// Отпускание. p0 — выезд в начале жеста, p — сейчас, vy > 0 — палец вниз.
/// Быстрый бросок решает сразу. Иначе открытие от закрытого легче (порог 0.25),
/// закрытие от открытого — тяжелее (порог 0.75), чтобы случайный сдвиг не сворачивал лист.
/// Возвращает целевое значение: 0.0 или 1.0.
pub fn release(p0: f32, p: f32, vy: f32) -> f32 {
    let vy = if vy.is_finite() { vy } else { 0.0 };
    if vy > FLING_V {
        return 1.0;
    }
    if vy < -FLING_V {
        return 0.0;
    }
    let thr = if p0 >= 0.5 { 1.0 - OPEN_FRAC } else { OPEN_FRAC };
    if p > thr { 1.0 } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: f32 = 851.0;

    #[test]
    fn sheet_follows_finger_one_to_one() {
        assert!((drag(0.0, 200.0, H) - 200.0 / H).abs() < 1e-6);
        assert!((drag(1.0, -200.0, H) - (1.0 - 200.0 / H)).abs() < 1e-6);
    }

    #[test]
    fn drag_is_clamped_to_full_screen() {
        assert_eq!(drag(0.0, 5000.0, H), 1.0);
        assert_eq!(drag(1.0, -5000.0, H), 0.0);
        assert_eq!(drag(1.0, 300.0, H), 1.0, "ниже полного экрана лист не едет");
    }

    #[test]
    fn release_snaps_to_open_or_closed_only() {
        assert_eq!(release(0.0, 0.35, 0.0), 1.0);
        assert_eq!(release(0.0, 0.2, 0.0), 0.0);
        assert_eq!(release(1.0, 0.8, 0.0), 1.0);
        assert_eq!(release(1.0, 0.6, 0.0), 0.0);
        assert_eq!(release(0.0, 0.1, 800.0), 1.0);
        assert_eq!(release(1.0, 0.9, -800.0), 0.0);
    }

    #[test]
    fn nan_is_safe() {
        assert!(drag(f32::NAN, f32::NAN, f32::INFINITY).is_finite());
        assert!(drag(0.5, 10.0, f32::NAN).is_finite());
        assert_eq!(release(f32::NAN, 0.0, f32::NAN), 0.0);
    }
}
