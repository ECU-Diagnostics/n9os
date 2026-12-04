// Плашка OSD громкости и яркости: светлая Breeze на прозрачном слое.
// Справа процент. Появление и уход — ease-out cubic, между ними удержание.
use crate::draw::{Cv, Fonts, Rgb};

pub const IN_MS: u32 = 180;
pub const HOLD_MS: u32 = 1400;
pub const OUT_MS: u32 = 220;

/// Размер слоя OSD, dp.
pub const W: f32 = 240.0;
pub const H: f32 = 56.0;
/// Зазор между плашкой и верхом полоски жестов. Как в Plasma Mobile и Android: OSD у нижнего края
/// по центру, а не над часами и датой рабочего стола. Слой якорится к низу, и композитор сам
/// отсчитывает отступ от exclusive-зоны полоски жестов.
pub const BOTTOM_GAP: f32 = 16.0;

/// Прямоугольник слоя OSD [x, y, w, h] в логических dp экрана sw×sh при полоске жестов `gest_h`.
pub fn rect(sw: f32, sh: f32, gest_h: f32) -> [f32; 4] {
    [(sw - W) * 0.5, sh - gest_h - BOTTOM_GAP - H, W, H]
}

// Отступ плашки от края слоя: снизу как раз помещается тень +2 dp.
const INSET: f32 = 2.0;
const SHADOW_DY: f32 = 2.0;
const SHADOW_K: f32 = 0.18;
const ICON_DP: f32 = 24.0;
const TRACK_H: f32 = 6.0;
// Внутри плашки: поле слева до значка, зазор до дорожки, поле справа.
const PAD_L: f32 = 16.0;
const GAP: f32 = 12.0;
const PAD_R: f32 = 18.0;
// Кегль, который читается на плашке 56 dp, не раздувая её.
const PCT_SIZE: f32 = 14.0;

const PLATE: Rgb = [0xfc, 0xfc, 0xfc];
const TRACK: Rgb = [0xd4, 0xd6, 0xd8];
const FILL: Rgb = [0x3d, 0xae, 0xe9];
const ICON_C: Rgb = [0x23, 0x26, 0x29];
const SHADOW: Rgb = [0, 0, 0];

// ease-out cubic: быстро в начале, мягко к концу.
fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let u = 1.0 - t;
    1.0 - u * u * u
}

/// ease-out cubic. age от начала показа.
/// 0..IN_MS: 0 -> 1; IN_MS..IN_MS+HOLD_MS: 1; далее за OUT_MS в 0. После конца — 0.
pub fn alpha(age_ms: u32) -> f32 {
    let hold_end = IN_MS.saturating_add(HOLD_MS);
    let total = hold_end.saturating_add(OUT_MS);
    if age_ms >= total {
        return 0.0;
    }
    if age_ms < IN_MS {
        return ease_out(age_ms as f32 / IN_MS as f32);
    }
    if age_ms <= hold_end {
        return 1.0;
    }
    // Уход тем же ease-out, но к нулю: 1 - ease(t) = (1 - t)^3.
    let t = (age_ms - hold_end) as f32 / OUT_MS as f32;
    1.0 - ease_out(t)
}

/// Плашка ещё видна: alpha > 0.004.
pub fn visible(age_ms: u32) -> bool {
    alpha(age_ms) > 0.004
}

fn icon_name(kind: &str, value: f32, muted: bool) -> &'static str {
    if kind == "brightness" {
        if value < 0.34 {
            "brightness_low"
        } else if value > 0.67 {
            "brightness_high"
        } else {
            "brightness_medium"
        }
    } else if muted || value <= 0.001 {
        "volume_off"
    } else if value < 0.5 {
        "volume_down"
    } else {
        "volume_up"
    }
}

/// Подпись процента: 0.4 → "40%". Края — "0%" и "100%". Нечисло → "0%".
pub fn percent_label(value: f32) -> String {
    if !value.is_finite() {
        return "0%".to_string();
    }
    let p = (value.clamp(0.0, 1.0) * 100.0).round() as i32;
    format!("{p}%")
}

/// Рисует плашку. alpha_mul — уже посчитанный alpha() (0..1), умножай им все альфы.
/// value 0..1, kind "volume"|"brightness", muted только для volume.
/// Размер слоя не трогаем: дорожка короче, чтобы справа влез процент.
pub fn draw(cv: &mut Cv, fonts: &mut Fonts, kind: &str, value: f32, muted: bool, alpha_mul: f32) {
    let a = if alpha_mul.is_finite() { alpha_mul.clamp(0.0, 1.0) } else { 0.0 };
    if a <= 0.0 {
        return;
    }
    let (w, h) = (cv.w(), cv.h());
    let pw = w - INSET * 2.0;
    let ph = h - INSET * 2.0;
    if pw <= 0.0 || ph <= 0.0 {
        return;
    }
    // Сначала тень, затем непрозрачная (при a = 1) плашка закрывает её тело.
    cv.pill(INSET, INSET + SHADOW_DY, pw, ph, SHADOW, a * SHADOW_K);
    cv.pill(INSET, INSET, pw, ph, PLATE, a);

    let v = if value.is_finite() { value.clamp(0.0, 1.0) } else { 0.0 };
    let pct = percent_label(value);
    let cy = h * 0.5;
    let icon_cx = INSET + PAD_L + ICON_DP * 0.5;
    let track_x = icon_cx + ICON_DP * 0.5 + GAP;
    // Слот по «100%»: дорожка не прыгает между 9% и 100%.
    let slot = cv.txt_w(&mut fonts.reg, PCT_SIZE, "100%");
    let right = w - INSET - PAD_R;
    let track_w = (right - slot - GAP - track_x).max(0.0);
    let ty = cy - TRACK_H * 0.5;
    cv.pill(track_x, ty, track_w, TRACK_H, TRACK, a);
    let fill_w = track_w * v;
    if fill_w > 0.0 {
        cv.pill(track_x, ty, fill_w, TRACK_H, FILL, a);
    }
    cv.txt_r(&mut fonts.reg, right, cy, PCT_SIZE, &pct, ICON_C, a);
    cv.ico(fonts, icon_name(kind, v, muted), icon_cx, cy, ICON_DP, ICON_C, a);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alpha_keyframes() {
        assert_eq!(alpha(0), 0.0);
        assert_eq!(alpha(IN_MS), 1.0);
        let mid_in = alpha(IN_MS / 2);
        assert!(mid_in > 0.5 && mid_in < 1.0, "ease-out на входе: {mid_in}");
        assert_eq!(alpha(IN_MS + HOLD_MS / 2), 1.0);
        let end = IN_MS + HOLD_MS + OUT_MS;
        assert_eq!(alpha(end), 0.0);
        let mid_out = alpha(IN_MS + HOLD_MS + OUT_MS / 2);
        assert!(mid_out > 0.0 && mid_out < 1.0, "середина ухода: {mid_out}");
        assert!(!visible(end));
    }

    #[test]
    fn alpha_monotonic_in_and_out() {
        let mut prev = alpha(0);
        for t in 1..=IN_MS {
            let a = alpha(t);
            assert!(a >= prev, "вход не монотонен на {t}: {prev} -> {a}");
            prev = a;
        }
        assert_eq!(prev, 1.0);

        let out0 = IN_MS + HOLD_MS;
        prev = alpha(out0);
        assert_eq!(prev, 1.0);
        for t in (out0 + 1)..=(out0 + OUT_MS) {
            let a = alpha(t);
            assert!(a <= prev, "выход не монотонен на {t}: {prev} -> {a}");
            prev = a;
        }
        assert_eq!(prev, 0.0);
        assert!(!visible(out0 + OUT_MS));
        assert_eq!(alpha(out0 + OUT_MS + 40), 0.0);
    }

    #[test]
    fn icon_by_kind_and_level() {
        assert_eq!(icon_name("brightness", 0.0, true), "brightness_low");
        assert_eq!(icon_name("brightness", 0.339, false), "brightness_low");
        assert_eq!(icon_name("brightness", 0.34, false), "brightness_medium");
        assert_eq!(icon_name("brightness", 0.67, false), "brightness_medium");
        assert_eq!(icon_name("brightness", 0.671, true), "brightness_high");
        assert_eq!(icon_name("volume", 0.9, true), "volume_off");
        assert_eq!(icon_name("volume", 0.0, false), "volume_off");
        assert_eq!(icon_name("volume", 0.001, false), "volume_off");
        assert_eq!(icon_name("volume", 0.002, false), "volume_down");
        assert_eq!(icon_name("volume", 0.499, false), "volume_down");
        assert_eq!(icon_name("volume", 0.5, false), "volume_up");
        assert_eq!(icon_name("other", 1.0, false), "volume_up");
    }

    #[test]
    fn percent_label_rounds_to_int() {
        assert_eq!(percent_label(0.4), "40%");
        assert_eq!(percent_label(0.0), "0%");
        assert_eq!(percent_label(1.0), "100%");
        assert_eq!(percent_label(0.5), "50%");
        assert_eq!(percent_label(0.01), "1%");
        assert_eq!(percent_label(0.004), "0%");
        assert_eq!(percent_label(-0.2), "0%");
        assert_eq!(percent_label(1.4), "100%");
        assert_eq!(percent_label(f32::NAN), "0%");
        assert_eq!(percent_label(f32::INFINITY), "0%");
        assert_eq!(percent_label(f32::NEG_INFINITY), "0%");
    }
}
