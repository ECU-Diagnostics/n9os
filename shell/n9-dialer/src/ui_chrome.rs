//! Общие примитивы экранов вызова (геометрия и цвета нажатия).
//! Ведущий владеет файлом. Подагенты только читают.
use crate::canvas::Gfx;
use crate::theme;

pub(crate) const IN_R: f32 = 40.0;
pub(crate) const ROW_R: f32 = 32.0;
pub(crate) const HANG_R: f32 = 36.0;
pub(crate) const DRAG_MAX: f32 = 110.0;
pub(crate) const SWIPE_UP: f32 = 48.0;
pub(crate) const ROW_MARGIN: f32 = 36.0;
pub(crate) const IN_LIFT: f32 = 150.0;
pub(crate) const HANG_LIFT: f32 = 148.0;

pub(crate) fn phone_wh() -> (f32, f32) {
    n9_gfx::panel::dump_logical()
}

/// Подпись, когда номер скрыт.
pub(crate) const UNKNOWN: &str = "Неизвестный номер";

pub(crate) fn identity<'a>(name: &'a str, number: &'a str) -> (&'a str, Option<&'a str>) {
    let name = name.trim();
    let number = number.trim();
    if name.is_empty() && number.is_empty() {
        // Скрытый номер: модем не передал ни имени, ни цифр.
        (UNKNOWN, None)
    } else if name.is_empty() {
        (number, None)
    } else if number.is_empty() || number == name {
        (name, None)
    } else {
        (name, Some(number))
    }
}

pub(crate) fn fit_title(g: &mut Gfx, s: &str, want: f32, min: f32, max_w: f32) -> f32 {
    let mut size = want;
    while size > min && g.title_width(s, size) > max_w {
        size -= 1.0;
    }
    size
}

pub(crate) fn blob(g: &mut Gfx, cx: f32, cy: f32, r: f32, fill: [u8; 3], cp: char, icon_dp: f32, fg: [u8; 3]) {
    g.circle(cx, cy, r, fill);
    g.icon(cx, cy, cp, icon_dp, fg);
}

/// Нажатие на светлом Breeze: чуть темнее, без засветки в белый.
pub(crate) fn pressed(rgb: [u8; 3]) -> [u8; 3] {
    rgb.map(|c| ((u16::from(c) * 86) / 100) as u8)
}

pub(crate) fn dist2(x: f32, y: f32, cx: f32, cy: f32) -> f32 {
    let dx = x - cx;
    let dy = y - cy;
    dx * dx + dy * dy
}

pub(crate) fn in_circle(x: f32, y: f32, cx: f32, cy: f32, r: f32) -> bool {
    dist2(x, y, cx, cy) <= r * r
}

#[cfg(test)]
mod identity_tests {
    use super::*;

    #[test]
    fn hidden_number_is_labelled() {
        assert_eq!(identity("", ""), (UNKNOWN, None));
        assert_eq!(identity("  ", " "), (UNKNOWN, None));
    }

    #[test]
    fn name_and_number_kept() {
        assert_eq!(identity("", "112"), ("112", None));
        assert_eq!(identity("Мама", "+996"), ("Мама", Some("+996")));
        assert_eq!(identity("Мама", ""), ("Мама", None));
    }
}
