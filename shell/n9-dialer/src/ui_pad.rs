//! Набор номера: сетка как в телефоне Pixel. Нижнюю панель рисует `ui_lists`.

use crate::canvas::{Gfx, Ptr};
use crate::theme;
use crate::ui_lists::{self, NavItem};

const PANEL_TOP: f32 = 303.0;
const GRID_TOP: f32 = 391.0;
const CALL_W: f32 = 112.0;
const CALL_H: f32 = 64.0;
const BS_CX_FROM_RIGHT: f32 = 40.0;
const BS_CY: f32 = 349.0;
const BS_HIT: f32 = 24.0;

const ROWS: [[char; 3]; 4] = [
    ['1', '2', '3'],
    ['4', '5', '6'],
    ['7', '8', '9'],
    ['*', '0', '#'],
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PadAction {
    None,
    Digit(char),
    Backspace,
    Call,
    Nav(NavItem),
    /// Набранный USSD (`*100#`). Голосовой набор не начинать.
    Ussd(String),
}

pub struct KeyGeom {
    pub origin_x: f32,
    pub origin_y: f32,
    /// Высота клавиши (макет: 64), ширина — `KEY_W`.
    pub key: f32,
    /// Зазор между рядами (макет: 10).
    pub gap: f32,
}

const KEY_W: f32 = 84.0;
/// Сетка макета 300 dp, три колонки по (300 - 2*18)/3 + 18 = 106 dp между центрами.
const GRID_W: f32 = 300.0;
const COL_GAP: f32 = 18.0;
const COL_PITCH: f32 = (GRID_W - 2.0 * COL_GAP) / 3.0 + COL_GAP;

impl KeyGeom {
    /// Клавиши-пилюли 84×64, зазор рядов 10, сетка 300 dp по центру w_dp, верх первого ряда = top_y.
    pub fn centered(w_dp: f32, top_y: f32) -> Self {
        Self {
            origin_x: (w_dp - GRID_W) * 0.5,
            origin_y: top_y,
            key: 64.0,
            gap: 10.0,
        }
    }

    pub fn draw(&self, g: &mut Gfx, pressed: Option<char>) {
        for (row, line) in ROWS.iter().enumerate() {
            for (col, &ch) in line.iter().enumerate() {
                let (cx, cy) = self.center(col, row);
                let hot = pressed == Some(ch) || (ch == '0' && pressed == Some('+'));
                let fill = if hot { theme::PRIMARY } else { theme::TILE };
                let digit_c = theme::TEXT;
                let sub_c = if hot { theme::TEXT } else { theme::TEXT2 };
                g.round_rect(cx - KEY_W * 0.5, cy - self.key * 0.5, KEY_W, self.key, self.key * 0.5, fill);
                let mut buf = [0u8; 4];
                let label = ch.encode_utf8(&mut buf);
                let digit = 26.0;
                if let Some(sub) = letters(ch) {
                    g.text_center(cx, cy - 24.4, label, digit, digit_c);
                    g.text_center(cx, cy + 7.6, sub, 10.0, sub_c);
                } else {
                    g.text_center(cx, cy - 17.7, label, digit, digit_c);
                }
            }
        }
    }

    /// '0'-'9', '*', '#', а также '+' если точка в нижних 30% клавиши 0.
    pub fn hit(&self, x: f32, y: f32) -> Option<char> {
        for (row, line) in ROWS.iter().enumerate() {
            for (col, &ch) in line.iter().enumerate() {
                let (cx, cy) = self.center(col, row);
                if (x - cx).abs() > KEY_W * 0.5 || (y - cy).abs() > self.key * 0.5 {
                    continue;
                }
                if ch == '0' {
                    // Верхние 70% высоты — «0», нижние 30% — «+».
                    let from_top = y - (cy - self.key * 0.5);
                    if from_top >= self.key * 0.7 {
                        return Some('+');
                    }
                }
                return Some(ch);
            }
        }
        None
    }

    fn center(&self, col: usize, row: usize) -> (f32, f32) {
        (
            self.origin_x + (COL_PITCH - COL_GAP) * 0.5 + col as f32 * COL_PITCH,
            self.origin_y + self.key * 0.5 + row as f32 * (self.key + self.gap),
        )
    }
}

/// Trim, длина ≥ 3, конец `#`. Тело без последней `#` с `*` или `#` и только из цифр, `*` и `#`.
pub fn is_ussd(raw: &str) -> bool {
    let s = raw.trim();
    if s.chars().count() < 3 || !s.ends_with('#') {
        return false;
    }
    let body = s.strip_suffix('#').unwrap_or("");
    (body.starts_with('*') || body.starts_with('#'))
        && body.chars().all(|c| c.is_ascii_digit() || c == '*' || c == '#')
}

/// Длинный номер обрезается слева, виден хвост и многоточие.
fn tail_fit(g: &mut Gfx, s: &str, size: f32, max_w: f32) -> String {
    if g.text_width(s, size) <= max_w {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    for start in 0..chars.len() {
        let tail: String = chars[start..].iter().collect();
        let shown = format!("…{tail}");
        if g.text_width(&shown, size) <= max_w {
            return shown;
        }
    }
    "…".into()
}

/// Сетка и кнопка вызова собраны от низа: при высоте ≥ 851 dp совпадает с макетом (верх сетки 391),
/// при 816 dp (реальная панель) и 801 dp кнопка целиком выше панели вкладок.
fn grid_top(h: f32) -> f32 {
    let grid_h = 4.0 * 64.0 + 3.0 * 10.0;
    let from_bottom = h - (ui_lists::NAV_H + 16.0 + CALL_H + 18.0 + grid_h);
    from_bottom.min(GRID_TOP)
}

/// Насколько лист, номер и клавиша стирания поднимаются вместе с сеткой.
/// При высоте ≥ 851 dp сдвиг 0, строка номера остаётся на `BS_CY`.
fn stack_shift(h: f32) -> f32 {
    (GRID_TOP - grid_top(h)).max(0.0)
}

fn letters(ch: char) -> Option<&'static str> {
    match ch {
        '2' => Some("АБВГ"),
        '3' => Some("ДЕЖЗ"),
        '4' => Some("ИЙКЛ"),
        '5' => Some("МНОП"),
        '6' => Some("РСТУ"),
        '7' => Some("ФХЦЧ"),
        '8' => Some("ШЩЪЫ"),
        '9' => Some("ЬЭЮЯ"),
        '0' => Some("+"),
        _ => None,
    }
}

pub struct PadUi {
    pub digits: String,
    pub pressed: Option<char>,
    /// Ширина кадра в dp. До первого `draw` — 392, как в юнит-тестах.
    w: f32,
    h: f32,
}

impl PadUi {
    pub fn new() -> Self {
        Self {
            digits: String::new(),
            pressed: None,
            w: 392.0,
            h: 816.0,
        }
    }

    pub fn draw(&mut self, g: &mut Gfx) {
        self.w = g.w_dp();
        self.h = g.h_dp();
        g.clear(theme::BG);
        let sheet = self.panel_top();
        g.round_rect(0.0, sheet, self.w, self.h - sheet, 28.0, theme::SURFACE);
        g.round_rect(0.0, self.h - 40.0, self.w, 40.0, 0.0, theme::SURFACE);
        if !self.digits.is_empty() {
            let size = 32.0;
            // Правый край не заходит на клавишу стирания (центр w−40).
            let max_w = (self.w - 140.0).max(48.0);
            let shown = tail_fit(g, &self.digits, size, max_w);
            let cy = self.bs_cy();
            let y = cy - size * 0.71;
            g.text_center(self.w * 0.5, y, &shown, size, theme::TEXT);
            g.icon(
                self.w - BS_CX_FROM_RIGHT,
                cy,
                theme::icon::BACKSPACE,
                22.0,
                theme::TEXT2,
            );
        }
        KeyGeom::centered(self.w, grid_top(self.h)).draw(g, self.pressed);
        let (cx, cy) = self.call_at(self.w, self.h);
        let ready = !self.digits.is_empty();
        g.round_rect(cx - CALL_W * 0.5, cy - CALL_H * 0.5, CALL_W, CALL_H, CALL_H * 0.5, if ready { theme::ANSWER } else { theme::TILE });
        g.icon(
            cx,
            cy,
            theme::icon::CALL,
            30.0,
            if ready { theme::ON_ANSWER } else { theme::TEXT2 },
        );
        ui_lists::draw_nav(g, NavItem::Pad);
    }

    /// Down запоминает pressed. Up возвращает действие и меняет digits.
    pub fn pointer(&mut self, phase: Ptr, x: f32, y: f32) -> PadAction {
        let geom = KeyGeom::centered(self.w, grid_top(self.h));
        match phase {
            Ptr::Move => PadAction::None,
            Ptr::Down => {
                self.pressed = geom.hit(x, y);
                PadAction::None
            }
            Ptr::Up => {
                self.pressed = None;
                if let Some(item) = ui_lists::hit_nav(self.w, self.h, x, y, false) {
                    return if item == NavItem::Pad {
                        PadAction::None
                    } else {
                        PadAction::Nav(item)
                    };
                }
                if !self.digits.is_empty() && self.backspace_contains(x, y) {
                    self.digits.pop();
                    return PadAction::Backspace;
                }
                let (cx, cy) = self.call_at(self.w, self.h);
                let dx = x - cx;
                let dy = y - cy;
                if dx.abs() <= CALL_W * 0.5 && dy.abs() <= CALL_H * 0.5 {
                    let code = self.digits.trim();
                    if is_ussd(code) {
                        return PadAction::Ussd(code.to_string());
                    }
                    return PadAction::Call;
                }
                if let Some(c) = geom.hit(x, y) {
                    self.digits.push(c);
                    return PadAction::Digit(c);
                }
                PadAction::None
            }
        }
    }

    /// Цифры, `*`, `#` и `+`. Прочий символ не дописывает.
    pub fn on_char(&mut self, c: char) -> bool {
        if matches!(c, '0'..='9' | '*' | '#' | '+') {
            self.digits.push(c);
            true
        } else {
            false
        }
    }

    /// BackSpace стирает символ, Return и KP_Enter — вызов, Escape очищает номер.
    /// `*100#` по Enter тоже [`PadAction::Call`]: перехват USSD уже снаружи.
    pub fn on_sym(&mut self, sym: &str) -> PadAction {
        match sym {
            "BackSpace" => {
                self.pressed = None;
                if self.digits.pop().is_some() { PadAction::Backspace } else { PadAction::None }
            }
            "Return" | "KP_Enter" => {
                self.pressed = None;
                if self.digits.trim().is_empty() { PadAction::None } else { PadAction::Call }
            }
            "Escape" => {
                self.pressed = None;
                self.digits.clear();
                PadAction::None
            }
            _ => PadAction::None,
        }
    }

    // центр клавиши; для '+' — центр нижней трети клавиши 0
    pub fn key_at(&self, w: f32, ch: char) -> (f32, f32) {
        let g = KeyGeom::centered(w, grid_top(self.h));
        let (col, row) = match ch {
            '1' => (0, 0),
            '2' => (1, 0),
            '3' => (2, 0),
            '4' => (0, 1),
            '5' => (1, 1),
            '6' => (2, 1),
            '7' => (0, 2),
            '8' => (1, 2),
            '9' => (2, 2),
            '*' => (0, 3),
            '0' | '+' => (1, 3),
            '#' => (2, 3),
            _ => return (0.0, 0.0),
        };
        let (cx, cy) = g.center(col, row);
        if ch == '+' {
            (cx, cy + g.key / 3.0)
        } else {
            (cx, cy)
        }
    }

    pub fn call_at(&self, w: f32, h: f32) -> (f32, f32) {
        let g = KeyGeom::centered(w, grid_top(h));
        (w * 0.5, g.origin_y + 4.0 * g.key + 3.0 * g.gap + 18.0 + CALL_H * 0.5)
    }

    fn backspace_contains(&self, x: f32, y: f32) -> bool {
        let cx = self.w - BS_CX_FROM_RIGHT;
        (x - cx).abs() <= BS_HIT && (y - self.bs_cy()).abs() <= BS_HIT
    }

    /// Центр строки номера. На 851 dp это `BS_CY`, на более низком окне — выше клавиш.
    pub fn bs_cy(&self) -> f32 {
        BS_CY - stack_shift(self.h)
    }

    fn panel_top(&self) -> f32 {
        (PANEL_TOP - stack_shift(self.h)).max(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Ptr;

    #[test]
    fn key_hit_five_outside_and_zero_split() {
        let w = 392.0;
        let geom = KeyGeom::centered(w, GRID_TOP);
        assert_eq!(geom.key, 64.0);
        assert_eq!(geom.gap, 10.0);
        assert_eq!(geom.origin_y, GRID_TOP);
        assert!((geom.origin_x - (w - 300.0) * 0.5).abs() < 0.01);

        let mut ui = PadUi::new();
        ui.h = 851.0;
        for ch in ['1', '2', '3', '4', '5', '6', '7', '8', '9', '*', '0', '#'] {
            let (x, y) = ui.key_at(w, ch);
            assert_eq!(geom.hit(x, y), Some(ch), "{ch}");
        }
        let (x, y) = ui.key_at(w, '5');
        assert_eq!(geom.hit(x + KEY_W * 0.5 + 4.0, y), None);

        let (zx, zy) = ui.key_at(w, '0');
        assert_eq!(geom.hit(zx, zy), Some('0'));
        let top = zy - geom.key * 0.5;
        assert_eq!(geom.hit(zx, top + geom.key * 0.2), Some('0'));
        let (px, py) = ui.key_at(w, '+');
        assert_eq!(geom.hit(px, py), Some('+'));
        assert!(py > top + geom.key * (2.0 / 3.0));
        assert_eq!(geom.hit(zx, top + geom.key * 0.85), Some('+'));
    }

    #[test]
    fn pointer_digit_backspace_call_not_nav() {
        let w = 392.0;
        let h = 851.0;
        let mut ui = PadUi::new();
        ui.h = h;
        assert!(ui.digits.is_empty());
        assert_eq!(ui.pressed, None);

        let (x, y) = ui.key_at(w, '5');
        assert_eq!(ui.pointer(Ptr::Down, x, y), PadAction::None);
        assert_eq!(ui.digits, "");
        assert_eq!(ui.pressed, Some('5'));
        assert_eq!(ui.pointer(Ptr::Move, x + 1.0, y), PadAction::None);
        assert_eq!(ui.pressed, Some('5'));
        assert_eq!(ui.pointer(Ptr::Up, x, y), PadAction::Digit('5'));
        assert_eq!(ui.digits, "5");
        assert_eq!(ui.pressed, None);

        assert_eq!(ui.pointer(Ptr::Up, w - 40.0, BS_CY), PadAction::Backspace);
        assert_eq!(ui.digits, "");
        assert_eq!(ui.pressed, None);

        let (x, y) = ui.key_at(w, '5');
        assert_eq!(ui.pointer(Ptr::Down, x, y), PadAction::None);
        assert_eq!(ui.pointer(Ptr::Up, x, y), PadAction::Digit('5'));
        let (cx, cy) = ui.call_at(w, h);
        assert_eq!(ui.pointer(Ptr::Down, cx, cy), PadAction::None);
        assert_eq!(ui.pointer(Ptr::Up, cx, cy), PadAction::Call);
        assert_eq!(ui.digits, "5");

        let (px, py) = ui.key_at(w, '+');
        assert_eq!(ui.pointer(Ptr::Down, px, py), PadAction::None);
        assert_eq!(ui.pressed, Some('+'));
        assert_eq!(ui.pointer(Ptr::Up, px, py), PadAction::Digit('+'));
        assert_eq!(ui.digits, "5+");

        assert_eq!(ui.pointer(Ptr::Up, w * 0.5, 10.0), PadAction::None);
    }

    fn dial(ui: &mut PadUi, w: f32, s: &str) {
        ui.digits.clear();
        for ch in s.chars() {
            let (x, y) = ui.key_at(w, ch);
            assert_eq!(ui.pointer(Ptr::Up, x, y), PadAction::Digit(ch), "{s} {ch}");
        }
        assert_eq!(ui.digits, s);
    }

    #[test]
    fn call_ussd_or_plain_number() {
        let w = 392.0;
        let h = 851.0;
        let mut ui = PadUi::new();
        ui.h = h;
        dial(&mut ui, w, "*100#");
        let (cx, cy) = ui.call_at(w, h);
        assert_eq!(ui.pointer(Ptr::Up, cx, cy), PadAction::Ussd("*100#".into()));
        assert_eq!(ui.digits, "*100#");

        dial(&mut ui, w, "0555010203");
        let (cx, cy) = ui.call_at(w, h);
        assert_eq!(ui.pointer(Ptr::Up, cx, cy), PadAction::Call);
        assert_eq!(ui.digits, "0555010203");

        assert!(is_ussd("*#06#"));
        assert!(is_ussd("#100#"));
        assert!(is_ussd("*100*1#"));
        assert!(is_ussd(" *100# "));
        assert!(!is_ussd("*100"));
        assert!(!is_ussd("0555010203"));
        assert!(!is_ussd("100#"));
        assert!(!is_ussd(""));

        dial(&mut ui, w, "00");
        assert_eq!(ui.digits, "00");
        let (cx, cy) = ui.call_at(w, h);
        assert_eq!(ui.pointer(Ptr::Up, cx, cy), PadAction::Call);
    }

    #[test]
    fn call_button_clears_nav_at_801() {
        let ui = PadUi::new();
        let (_, cy851) = ui.call_at(392.0, 851.0);
        assert!((cy851 - 727.0).abs() < 0.6, "на 851 dp кнопка на месте макета, cy={cy851}");
        let (_, cy) = ui.call_at(392.0, 801.0);
        let bottom = cy + super::CALL_H * 0.5;
        let nav = 801.0 - super::ui_lists::NAV_H;
        assert!(bottom <= nav + 0.1, "кнопка {bottom} заходит на панель {nav}");
    }

    #[test]
    fn number_clears_keys_at_801() {
        let mut ui = PadUi::new();
        ui.h = 851.0;
        assert!((ui.bs_cy() - BS_CY).abs() < 0.1, "на 851 dp номер на месте макета");
        assert!((grid_top(851.0) - GRID_TOP).abs() < 0.1);
        ui.h = 801.0;
        ui.w = 392.0;
        let key_top = grid_top(801.0);
        let number_bottom = ui.bs_cy() + 16.0;
        assert!(
            number_bottom + 8.0 <= key_top,
            "номер {number_bottom} пересекает клавиши {key_top}"
        );
        let text_top = ui.bs_cy() - 32.0 * 0.71 - 4.0;
        assert!(
            text_top + 4.0 >= ui.panel_top(),
            "номер {text_top} выше листа {}",
            ui.panel_top()
        );
        ui.digits = "1".into();
        assert_eq!(ui.pointer(Ptr::Up, ui.w - 40.0, ui.bs_cy()), PadAction::Backspace);
        assert!(ui.digits.is_empty());
        assert_eq!(ui.pointer(Ptr::Up, ui.w - 40.0, BS_CY), PadAction::None);
    }

    #[test]
    fn keyboard_appends_five_escape_clears_enter_calls() {
        let mut ui = PadUi::new();
        assert!(!ui.on_char('a'));
        assert!(ui.digits.is_empty());
        assert!(ui.on_char('5'));
        assert_eq!(ui.digits, "5");
        assert_eq!(ui.on_sym("Return"), PadAction::Call);
        assert_eq!(ui.digits, "5");

        assert_eq!(ui.on_sym("Escape"), PadAction::None);
        assert!(ui.digits.is_empty());
        assert_eq!(ui.on_sym("Return"), PadAction::None);
        assert_eq!(ui.on_sym("BackSpace"), PadAction::None);

        assert!(ui.on_char('5'));
        assert_eq!(ui.on_sym("BackSpace"), PadAction::Backspace);
        assert!(ui.digits.is_empty());

        for c in ['*', '1', '0', '0', '#'] {
            assert!(ui.on_char(c), "{c}");
        }
        assert_eq!(ui.digits, "*100#");
        assert_eq!(ui.on_sym("KP_Enter"), PadAction::Call);
        assert_eq!(ui.digits, "*100#");
        assert!(!ui.on_char(' '));
        assert_eq!(ui.digits, "*100#");
    }
}
