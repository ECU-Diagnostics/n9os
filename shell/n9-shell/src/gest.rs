// Панель кнопок внизу (с 05.12 вместо полоски жестов): «Задачи», «Домой», «Закрыть»
// по центру и узкая «Спрятать клавиатуру» у правого края (как в KDE).
// Касание решает только место: кнопка под пальцем при нажатии и при отпускании должна совпасть.
use crate::draw::{Rgb, WHITE};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Btn {
    Recents,
    Home,
    Close,
    Keyboard,
}

/// Что сделать по нажатой кнопке.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    None,
    Home,
    Recents,
    CloseRecents,
    /// Закрыть активное окно приложения.
    CloseApp,
    HideKeyboard,
}

const BG: Rgb = [0x10, 0x11, 0x13];

/// Ширина боковых полей, dp: справа кнопка клавиатуры, слева пусто (чтобы «Домой» был по центру).
const SIDE_W: f32 = 56.0;

/// Кнопка в точке x панели шириной w: поля по краям, между ними три равные трети.
pub fn button_at(w: f32, x: f32) -> Option<Btn> {
    if w <= 2.0 * SIDE_W || x < 0.0 || x > w {
        return None;
    }
    if x >= w - SIDE_W {
        return Some(Btn::Keyboard);
    }
    if x < SIDE_W {
        return None;
    }
    let third = (w - 2.0 * SIDE_W) / 3.0;
    let i = x - SIDE_W;
    Some(if i < third {
        Btn::Recents
    } else if i < 2.0 * third {
        Btn::Home
    } else {
        Btn::Close
    })
}

/// Палец нажал на x0 и отпустил на x1. Задачи открыты (recents > 0.5) — «Задачи» и «Закрыть» их закрывают.
pub fn end_tap(w: f32, x0: f32, x1: f32, recents: f32, app_open: bool) -> End {
    let Some(b) = button_at(w, x0) else { return End::None };
    if button_at(w, x1) != Some(b) {
        return End::None;
    }
    let rec_open = recents > 0.5;
    match b {
        Btn::Home => End::Home,
        Btn::Recents if rec_open => End::CloseRecents,
        Btn::Recents => End::Recents,
        Btn::Close if rec_open => End::CloseRecents,
        Btn::Close if app_open => End::CloseApp,
        Btn::Close => End::None,
        Btn::Keyboard => End::HideKeyboard,
    }
}

fn center(w: f32, b: Btn) -> f32 {
    let third = (w - 2.0 * SIDE_W) / 3.0;
    let i = match b {
        Btn::Recents => 0.0,
        Btn::Home => 1.0,
        Btn::Close => 2.0,
        Btn::Keyboard => return w - SIDE_W / 2.0,
    };
    SIDE_W + third * i + third / 2.0
}

/// pressed — кнопка под пальцем (подсветка), app_open — есть окно, которое можно закрыть.
pub fn draw(cv: &mut crate::draw::Cv, pressed: Option<Btn>, app_open: bool) {
    let w = cv.w();
    let h = super::GEST_H;
    cv.rect(0.0, 0.0, w, h, BG, 1.0);
    let cy = h / 2.0;
    if let Some(b) = pressed {
        cv.circle(center(w, b), cy, 20.0, WHITE, 0.16);
    }
    let ink = WHITE;
    // Задачи: квадрат со скруглением.
    let cx = center(w, Btn::Recents);
    cv.stroke_rr(cx - 8.0, cy - 8.0, 16.0, 16.0, 3.0, 2.0, ink, 0.9);
    // Домой: кольцо.
    let cx = center(w, Btn::Home);
    cv.arc(cx, cy, 9.0, 2.2, 0.0, std::f32::consts::TAU, ink, 0.9);
    // Закрыть: крестик (бледный, если закрывать нечего).
    let cx = center(w, Btn::Close);
    let a = if app_open { 0.9 } else { 0.35 };
    cv.line(cx - 7.0, cy - 7.0, cx + 7.0, cy + 7.0, 2.2, ink, a);
    cv.line(cx - 7.0, cy + 7.0, cx + 7.0, cy - 7.0, 2.2, ink, a);
    // Спрятать клавиатуру: контур клавиатуры с точками клавиш и галочка вниз.
    let cx = center(w, Btn::Keyboard);
    let ky = cy - 5.0;
    cv.stroke_rr(cx - 10.0, ky - 6.0, 20.0, 12.0, 2.0, 1.6, ink, 0.75);
    for row in 0..2 {
        for col in 0..4 {
            cv.circle(cx - 6.0 + col as f32 * 4.0, ky - 2.5 + row as f32 * 3.5, 0.9, ink, 0.75);
        }
    }
    cv.line(cx - 4.0, cy + 5.0, cx, cy + 8.5, 1.8, ink, 0.75);
    cv.line(cx, cy + 8.5, cx + 4.0, cy + 5.0, 1.8, ink, 0.75);
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: f32 = 393.0;

    #[test]
    fn thirds() {
        assert_eq!(button_at(W, 10.0), None, "левое поле пустое");
        assert_eq!(button_at(W, 70.0), Some(Btn::Recents));
        assert_eq!(button_at(W, W / 2.0), Some(Btn::Home));
        assert_eq!(button_at(W, W - 70.0), Some(Btn::Close));
        assert_eq!(button_at(W, W - 10.0), Some(Btn::Keyboard));
        assert_eq!(button_at(W, -1.0), None);
        assert!((center(W, Btn::Home) - W / 2.0).abs() < 0.01, "Домой по центру");
    }

    #[test]
    fn taps() {
        assert_eq!(end_tap(W, 196.0, 200.0, 0.0, true), End::Home);
        assert_eq!(end_tap(W, 196.0, 200.0, 0.0, false), End::Home);
        assert_eq!(end_tap(W, 80.0, 82.0, 0.0, true), End::Recents);
        assert_eq!(end_tap(W, 80.0, 82.0, 1.0, true), End::CloseRecents);
        assert_eq!(end_tap(W, 300.0, 300.0, 0.0, true), End::CloseApp);
        assert_eq!(end_tap(W, 300.0, 300.0, 0.0, false), End::None, "на столе закрывать нечего");
        assert_eq!(end_tap(W, 300.0, 300.0, 1.0, false), End::CloseRecents);
        assert_eq!(end_tap(W, 80.0, 200.0, 0.0, true), End::None, "уехал на другую кнопку — отмена");
        assert_eq!(end_tap(W, 380.0, 382.0, 0.0, true), End::HideKeyboard);
    }
}
