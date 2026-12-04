// Экран подтверждения: светлая Plasma/Breeze. Вокруг карточки полупрозрачный скрим,
// не сплошной фон #eff0f1. PIN — цифровая панель; пароль — поле и клавиатура, без сетки.
// Все координаты в dp (логические); рисование только через n9_gfx::Canvas (CPU или GPU).
use n9_gfx::{Align, Canvas, Color, Gfx, Rect, TextStyle};

const fn c(rgb: [u8; 3]) -> Color {
    Color::rgba(rgb[0], rgb[1], rgb[2], 255)
}

const CARD: [u8; 3] = [0xfc, 0xfc, 0xfc];
const FIELD_BG: [u8; 3] = [0xef, 0xf0, 0xf1];
const TEXT: [u8; 3] = [0x23, 0x26, 0x29];
const TEXT2: [u8; 3] = [0x4d, 0x54, 0x56];
const HINT: [u8; 3] = [0x7f, 0x8c, 0x8d];
const ACCENT: [u8; 3] = [0x3d, 0xae, 0xe9];
const ON_ACCENT: [u8; 3] = [0xff, 0xff, 0xff];
const ERROR: [u8; 3] = [0xda, 0x44, 0x53];
const PRESSED: [u8; 3] = [0xb3, 0xdc, 0xf4];
const KEY_FILL: [u8; 3] = [0xff, 0xff, 0xff];
const KEY_LINE: [u8; 3] = [0xd4, 0xd6, 0xd8];
const BTN_OFF: [u8; 3] = [0xe4, 0xe6, 0xe8];

const PAD: f32 = 24.0;
/// Строка action_id под заголовком: 12 dp, line_h = 16. Пустой id её не занимает.
const ACTION_SIZE: f32 = 12.0;
const ACTION_LH: f32 = 16.0;
const ACTION_GAP: f32 = 2.0;
const KEY_R: f32 = 28.0;
const KEY_PITCH: f32 = 62.0;
const ICON_SECURITY: char = '\u{e32a}';
const ICON_BACKSPACE: char = '\u{e14a}';
const ICON_PX: f32 = 24.0;
const CARD_R: f32 = 22.0;
/// Потолок секрета, байт UTF-8.
const SECRET_MAX: usize = 128;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Digit(u8),
    Back,
    Cancel,
    Ok,
}

/// PIN по умолчанию; пароль — если подсказка про пароль и без «pin».
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SecretKind {
    #[default]
    Pin,
    Password,
}

/// Состояние диалога для запроса (то, что видно на экране).
#[derive(Default)]
pub struct Dialog {
    pub message: String,
    /// action_id polkit. Пустая строка — под заголовком дырки нет.
    pub action_id: String,
    pub pin: String,
    pub awaiting: bool,
    pub prompt: String,
    pub info: String,
    pub error: String,
    /// Ставит main по подсказке помощника и тексту запроса.
    pub mode: SecretKind,
}

impl Dialog {
    pub fn kind(&self) -> SecretKind {
        self.mode
    }
}

/// «парол» / «password» / «passphrase» без «pin» (регистр не важен) — пароль, иначе PIN.
pub fn classify_prompt(s: &str) -> SecretKind {
    let l = s.to_lowercase();
    if l.contains("pin") {
        return SecretKind::Pin;
    }
    if l.contains("парол") || l.contains("password") || l.contains("passphrase") {
        SecretKind::Password
    } else {
        SecretKind::Pin
    }
}

/// Сдвиг поля при ошибке, dp. `start_ms == 0` или возраст больше 450 мс — покой.
/// Иначе затухающий синус: три полупериода, амплитуда до ~10 dp (в середине не ноль).
pub fn shake_offset(now_ms: u64, start_ms: u64) -> f32 {
    if start_ms == 0 {
        return 0.0;
    }
    let age = now_ms.saturating_sub(start_ms);
    if age > 450 {
        return 0.0;
    }
    let t = age as f32 / 450.0;
    let wave = (t * std::f32::consts::PI * 3.0).sin();
    10.0 * (1.0 - t) * wave
}

/// Добавить символ в секрет. Управляющие (в том числе Enter) не пишем. Потолок — 128 байт UTF-8.
pub fn push_secret(secret: &mut String, ch: char) -> bool {
    if ch.is_control() {
        return false;
    }
    if secret.len() + ch.len_utf8() > SECRET_MAX {
        return false;
    }
    secret.push(ch);
    true
}

/// Стереть `before` байт UTF-8 с конца секрета. Курсор text-input всегда в конце;
/// символ целиком, даже если байт попал в середину скаляра.
pub fn pop_secret_bytes(secret: &mut String, before: u32) {
    let mut left = before as usize;
    while left > 0 {
        match secret.pop() {
            Some(c) => left = left.saturating_sub(c.len_utf8()),
            None => break,
        }
    }
}

pub struct Layout {
    pub card: [f32; 4],
    pub msg: Vec<String>,
    pub msg_y: f32,
    pub icon_y: f32,
    pub title_y: f32,
    /// action_id под заголовком. Пусто — строку не рисуем и высоту не растим.
    pub action: String,
    pub action_y: f32,
    pub field: [f32; 4],
    pub status_y: f32,
    pub keys: Vec<(Key, f32, f32)>,
    pub cancel: [f32; 4],
    pub ok: [f32; 4],
}

const KEY_GRID: [[Option<Key>; 3]; 4] = [
    [Some(Key::Digit(1)), Some(Key::Digit(2)), Some(Key::Digit(3))],
    [Some(Key::Digit(4)), Some(Key::Digit(5)), Some(Key::Digit(6))],
    [Some(Key::Digit(7)), Some(Key::Digit(8)), Some(Key::Digit(9))],
    [None, Some(Key::Digit(0)), Some(Key::Back)],
];

pub fn layout(g: &mut Gfx, s: f32, lw: f32, lh: f32, d: &Dialog) -> Layout {
    let card_w = (lw - 32.0).clamp(160.0, 360.0);
    let inner = card_w - 2.0 * PAD;
    let msg = g.wrap(s, &d.message, &TextStyle::regular(15.0, c(TEXT2)), inner, 4);
    let msg_h = msg.len() as f32 * 21.0;
    let password = d.kind() == SecretKind::Password;
    let action = d.action_id.trim().to_string();
    let action_block = if action.is_empty() { 0.0 } else { ACTION_GAP + ACTION_LH };
    let keys_h = 3.0 * KEY_PITCH + 2.0 * KEY_R;
    // Пароль без сетки: карточка ниже на высоту клавиш и зазор под ними.
    let keys_block = if password { 0.0 } else { keys_h + 16.0 };
    let btn_h = 48.0;
    let card_h = PAD
        + 28.0
        + action_block
        + 12.0
        + msg_h
        + 16.0
        + 56.0
        + 8.0
        + 18.0
        + 16.0
        + keys_block
        + btn_h
        + PAD;
    let cx0 = ((lw - card_w) / 2.0).floor();
    let cy0 = ((lh - card_h) / 2.0).floor().max(8.0);
    let mut y = cy0 + PAD;
    let row_cy = y + 14.0;
    let icon_y = row_cy;
    let title_y = row_cy;
    y += 28.0;
    let action_y = if action.is_empty() {
        0.0
    } else {
        y += ACTION_GAP;
        let cy = y + ACTION_LH * 0.5;
        y += ACTION_LH;
        cy
    };
    y += 12.0;
    let msg_y = y;
    y += msg_h + 16.0;
    let field = [cx0 + PAD, y, inner, 56.0];
    y += 56.0 + 8.0;
    let status_y = y;
    y += 18.0 + 16.0;
    let mut keys = Vec::new();
    if !password {
        let key_top = y;
        let pitch = inner / 3.0;
        for (r, row) in KEY_GRID.iter().enumerate() {
            for (col, k) in row.iter().enumerate() {
                if let Some(k) = k {
                    let cx = cx0 + PAD + (col as f32 + 0.5) * pitch;
                    let cy = key_top + KEY_R + r as f32 * KEY_PITCH;
                    keys.push((*k, cx, cy));
                }
            }
        }
        y = key_top + keys_h + 16.0;
    }
    let (ok_w, cancel_w) = button_widths(inner);
    let ok = [cx0 + card_w - PAD - ok_w, y, ok_w, btn_h];
    let cancel = [ok[0] - 8.0 - cancel_w, y, cancel_w, btn_h];
    Layout {
        card: [cx0, cy0, card_w, card_h],
        msg,
        msg_y,
        icon_y,
        title_y,
        action,
        action_y,
        field,
        status_y,
        keys,
        cancel,
        ok,
    }
}

fn button_widths(inner: f32) -> (f32, f32) {
    let gap = 8.0;
    let mut ok_w = 136.0;
    let mut cancel_w = 104.0;
    let need = ok_w + cancel_w + gap;
    if need > inner && inner > gap {
        let avail = inner - gap;
        let sum = ok_w + cancel_w;
        ok_w = avail * (136.0 / sum);
        cancel_w = avail - ok_w;
        // Обе не уже 48, пока в ряд они ещё влезают.
        if avail >= 96.0 {
            if cancel_w < 48.0 {
                cancel_w = 48.0;
                ok_w = avail - 48.0;
            }
            if ok_w < 48.0 {
                ok_w = 48.0;
                cancel_w = avail - 48.0;
            }
        }
    }
    (ok_w, cancel_w)
}

fn inside(r: [f32; 4], x: f32, y: f32) -> bool {
    x >= r[0] && x <= r[0] + r[2] && y >= r[1] && y <= r[1] + r[3]
}

/// Какая кнопка под точкой (dp). Клавиши ловят чуть шире своего круга.
pub fn hit(g: &mut Gfx, s: f32, lw: f32, lh: f32, d: &Dialog, x: f32, y: f32) -> Option<Key> {
    let l = layout(g, s, lw, lh, d);
    let password = d.kind() == SecretKind::Password;
    for &(k, cx, cy) in &l.keys {
        // Пароль набирается клавиатурой: цифра с сетки не приходит.
        if password && matches!(k, Key::Digit(_)) {
            continue;
        }
        if (x - cx).powi(2) + (y - cy).powi(2) <= (KEY_R + 4.0).powi(2) {
            return Some(k);
        }
    }
    if inside(l.cancel, x, y) {
        return Some(Key::Cancel);
    }
    if inside(l.ok, x, y) {
        return Some(Key::Ok);
    }
    None
}

/// Текст в строке: x — левый край (Left) или центр (Center), cy — вертикальный центр строки, dp.
fn label(cv: &mut Canvas, x: f32, cy: f32, align: Align, txt: &str, st: &TextStyle, max_w: f32) {
    let h = st.line_h();
    let r = match align {
        Align::Left => Rect::new(x, cy - h / 2.0, max_w, h),
        _ => Rect::new(x - max_w / 2.0, cy - h / 2.0, max_w, h),
    };
    cv.text_in(r, txt, st, align);
}

pub fn draw(cv: &mut Canvas, lw: f32, lh: f32, d: &Dialog, pressed: Option<Key>, shake: f32) {
    let s = cv.scale;
    let l = layout(cv.gfx(), s, lw, lh, d);
    let regular = |sz: f32, col: [u8; 3]| TextStyle::regular(sz, c(col));
    let medium = |sz: f32, col: [u8; 3]| TextStyle::medium(sz, c(col));
    let rect = |r: [f32; 4]| Rect::new(r[0], r[1], r[2], r[3]);
    // Скрим, не заливка #eff0f1 на весь экран: рабочий стол просвечивает.
    cv.clear(Color::rgba(0, 0, 0, 90));
    let card = rect(l.card);
    cv.shadow(card, CARD_R, 4.0);
    // Плотная тень чуть ниже карточки.
    cv.rrect(card.translate(0.0, 3.0), CARD_R, Color::rgba(0, 0, 0, 40));
    cv.rrect(card, CARD_R, c(CARD));
    cv.stroke_rrect(card, CARD_R, 1.0, c(KEY_LINE));
    cv.push_clip(card);

    let x0 = l.card[0] + PAD;
    let inner = l.card[2] - 2.0 * PAD;
    cv.icon(ICON_SECURITY, x0 + 12.0, l.icon_y, ICON_PX, c(ACCENT));
    label(cv, x0 + 32.0, l.title_y, Align::Left, "Требуется подтверждение", &medium(18.0, TEXT), inner - 32.0);
    if !l.action.is_empty() {
        label(cv, x0, l.action_y, Align::Left, &l.action, &regular(ACTION_SIZE, HINT), inner);
    }
    for (i, line) in l.msg.iter().enumerate() {
        label(cv, x0, l.msg_y + i as f32 * 21.0 + 10.5, Align::Left, line, &regular(15.0, TEXT2), inner);
    }

    draw_secret(cv, l.field, d, shake);

    let (st, col) = if !d.error.is_empty() {
        (d.error.as_str(), ERROR)
    } else if !d.info.is_empty() {
        (d.info.as_str(), TEXT2)
    } else if d.awaiting {
        let p = d.prompt.trim();
        if !p.is_empty() {
            (p, TEXT2)
        } else if d.kind() == SecretKind::Password {
            ("Введите пароль", TEXT2)
        } else {
            ("Введите PIN-код", TEXT2)
        }
    } else {
        ("Ожидание системы…", HINT)
    };
    label(cv, x0, l.status_y + 9.0, Align::Left, st, &regular(13.0, col), inner);

    for &(k, cx, cy) in &l.keys {
        let down = pressed == Some(k);
        cv.circle(cx, cy, KEY_R, c(KEY_LINE));
        cv.circle(cx, cy, KEY_R - 1.0, c(if down { PRESSED } else { KEY_FILL }));
        match k {
            Key::Digit(n) => label(cv, cx, cy, Align::Center, &n.to_string(), &regular(22.0, TEXT), 2.0 * KEY_R),
            Key::Back => cv.icon(ICON_BACKSPACE, cx, cy, ICON_PX, c(TEXT)),
            _ => {}
        }
    }

    let cancel_down = pressed == Some(Key::Cancel);
    let cr = rect(l.cancel);
    if cancel_down {
        cv.rrect(cr, 12.0, c(PRESSED));
    } else {
        cv.rrect(cr, 12.0, c(KEY_FILL));
        cv.stroke_rrect(cr, 12.0, 1.0, c(KEY_LINE));
    }
    let cc = [l.cancel[0] + l.cancel[2] / 2.0, l.cancel[1] + l.cancel[3] / 2.0];
    let cancel_col = if cancel_down { TEXT } else { ACCENT };
    label(cv, cc[0], cc[1], Align::Center, "Отмена", &medium(14.0, cancel_col), (l.cancel[2] - 8.0).max(1.0));

    let ok_on = d.awaiting && !d.pin.is_empty();
    let ok_down = ok_on && pressed == Some(Key::Ok);
    let (ok_bg, ok_fg) = if !ok_on {
        (BTN_OFF, HINT)
    } else if ok_down {
        (PRESSED, TEXT)
    } else {
        (ACCENT, ON_ACCENT)
    };
    cv.rrect(rect(l.ok), 12.0, c(ok_bg));
    let o = [l.ok[0] + l.ok[2] / 2.0, l.ok[1] + l.ok[3] / 2.0];
    label(cv, o[0], o[1], Align::Center, "Подтвердить", &medium(14.0, ok_fg), (l.ok[2] - 8.0).max(1.0));
    cv.pop_clip();
}

/// Поле секрета: PIN — точки, пароль — буллеты. `shake` сдвигает только поле.
fn draw_secret(cv: &mut Canvas, field: [f32; 4], d: &Dialog, shake: f32) {
    let moved = [field[0] + shake, field[1], field[2], field[3]];
    let rr = Rect::new(moved[0], moved[1], moved[2], moved[3]);
    cv.rrect(rr, 12.0, c(FIELD_BG));
    let border = if d.error.is_empty() { KEY_LINE } else { ERROR };
    cv.stroke_rrect(rr, 12.0, 1.5, c(border));
    let [fx, fy, fw, fh] = moved;
    let fcy = fy + fh / 2.0;
    let n = d.pin.chars().count();
    if n == 0 {
        let ph = if d.kind() == SecretKind::Password { "Пароль" } else { "PIN-код" };
        label(cv, fx + 16.0, fcy, Align::Left, ph, &TextStyle::regular(15.0, c(HINT)), fw - 32.0);
        return;
    }
    if d.kind() == SecretKind::Password {
        let st = TextStyle::regular(18.0, c(TEXT));
        let max_w = (fw - 32.0).max(8.0);
        let one = cv.measure("•", &st).max(1.0);
        let count = ((max_w / one).floor() as usize).clamp(1, n);
        label(cv, fx + 16.0, fcy, Align::Left, &"•".repeat(count), &st, max_w);
    } else {
        let slot = 18.0;
        let max_n = ((fw - 32.0) / slot).floor().max(1.0) as usize;
        let show = n.min(max_n);
        for i in 0..show {
            cv.circle(fx + 20.0 + i as f32 * slot + 5.0, fcy, 5.0, c(ACCENT));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_prompt_pin_or_password() {
        assert_eq!(Dialog::default().kind(), SecretKind::Pin);
        assert_eq!(classify_prompt(""), SecretKind::Pin);
        assert_eq!(classify_prompt("Введите PIN-код"), SecretKind::Pin);
        assert_eq!(classify_prompt("pin"), SecretKind::Pin);
        assert_eq!(classify_prompt("Введите пароль"), SecretKind::Password);
        assert_eq!(classify_prompt("Password:"), SecretKind::Password);
        assert_eq!(classify_prompt("PASSPHRASE"), SecretKind::Password);
        assert_eq!(classify_prompt("Пароль"), SecretKind::Password);
        // «pin» важнее слова про пароль
        assert_eq!(classify_prompt("нужен Password для pin"), SecretKind::Pin);
        let mut d = Dialog::default();
        d.mode = SecretKind::Password;
        assert_eq!(d.kind(), SecretKind::Password);
    }

    #[test]
    fn shake_offset_zero_when_start_is_zero() {
        assert_eq!(shake_offset(0, 0), 0.0);
        assert_eq!(shake_offset(5_000, 0), 0.0);
    }

    #[test]
    fn shake_offset_mid_then_done() {
        let start = 1_000u64;
        let mid = shake_offset(start + 225, start);
        assert!(mid.abs() > 1.0, "середина тряски");
        assert!(mid.abs() <= 10.5);
        assert_eq!(shake_offset(start + 500, start), 0.0);
        assert_eq!(shake_offset(start + 800, start), 0.0);
    }

    #[test]
    fn secret_stops_at_128_bytes() {
        let mut s = String::new();
        assert!(!push_secret(&mut s, '\n'));
        assert!(s.is_empty());
        while s.len() + 'я'.len_utf8() <= 128 {
            assert!(push_secret(&mut s, 'я'));
        }
        assert_eq!(s.len(), 128);
        assert!(!push_secret(&mut s, 'я'));
        assert!(!push_secret(&mut s, 'a'));
    }

    #[test]
    fn hit_center_of_digit_five() {
        // Без шрифтов Gfx::new возвращает Err — тогда проверяем только classify и shake.
        let Ok(mut g) = n9_gfx::Gfx::new() else {
            return;
        };
        let d = Dialog { message: "подтверждение".into(), ..Default::default() };
        let l = layout(&mut g, 2.75, 393.0, 816.0, &d);
        let Some(&(_, cx, cy)) = l.keys.iter().find(|(k, _, _)| *k == Key::Digit(5)) else {
            panic!("нет клавиши 5");
        };
        assert_eq!(hit(&mut g, 2.75, 393.0, 816.0, &d, cx, cy), Some(Key::Digit(5)));
    }

    fn assert_buttons_48(l: &Layout) {
        assert!(l.ok[2] >= 48.0, "ширина «Подтвердить» {}", l.ok[2]);
        assert!(l.ok[3] >= 48.0, "высота «Подтвердить» {}", l.ok[3]);
        assert!(l.cancel[2] >= 48.0, "ширина «Отмена» {}", l.cancel[2]);
        assert!(l.cancel[3] >= 48.0, "высота «Отмена» {}", l.cancel[3]);
    }

    #[test]
    fn buttons_stay_at_least_48() {
        let Ok(mut g) = n9_gfx::Gfx::new() else {
            return;
        };
        let pin = Dialog { message: "подтверждение".into(), ..Default::default() };
        let l = layout(&mut g, 2.75, 393.0, 851.0, &pin);
        assert_buttons_48(&l);
        let narrow = layout(&mut g, 2.75, 192.0, 851.0, &pin);
        assert_buttons_48(&narrow);
        let pw = Dialog { message: pin.message.clone(), mode: SecretKind::Password, ..Default::default() };
        let lp = layout(&mut g, 2.75, 393.0, 851.0, &pw);
        assert_buttons_48(&lp);
        assert!(lp.card[3] < l.card[3], "карточка пароля ниже");
        assert!(lp.keys.is_empty(), "у пароля нет цифровой сетки");
        assert!(lp.keys.iter().all(|(k, _, _)| !matches!(k, Key::Digit(_))));
        let ox = lp.ok[0] + lp.ok[2] / 2.0;
        let oy = lp.ok[1] + lp.ok[3] / 2.0;
        assert_eq!(hit(&mut g, 2.75, 393.0, 851.0, &pw, ox, oy), Some(Key::Ok));
        let cx = lp.cancel[0] + lp.cancel[2] / 2.0;
        let cy = lp.cancel[1] + lp.cancel[3] / 2.0;
        assert_eq!(hit(&mut g, 2.75, 393.0, 851.0, &pw, cx, cy), Some(Key::Cancel));
        // Точка цифры 5 на PIN-карточке в режиме пароля — не Digit.
        if let Some(&(_, dx, dy)) = l.keys.iter().find(|(k, _, _)| *k == Key::Digit(5)) {
            assert!(!matches!(hit(&mut g, 2.75, 393.0, 851.0, &pw, dx, dy), Some(Key::Digit(_))));
        }
    }

    #[test]
    fn empty_action_id_adds_no_row() {
        let Ok(mut g) = n9_gfx::Gfx::new() else {
            return;
        };
        let base = Dialog { message: "текст".into(), ..Default::default() };
        let blank = Dialog { message: "текст".into(), action_id: "   ".into(), ..Default::default() };
        let with = Dialog {
            message: "текст".into(),
            action_id: "org.freedesktop.policykit.exec".into(),
            ..Default::default()
        };
        let h0 = layout(&mut g, 2.75, 393.0, 851.0, &base).card[3];
        let h1 = layout(&mut g, 2.75, 393.0, 851.0, &blank).card[3];
        let shown = layout(&mut g, 2.75, 393.0, 851.0, &with);
        assert_eq!(h0, h1, "пустой и пробельный id не добавляют строку");
        assert!(shown.card[3] > h0, "непустой id поднимает карточку");
        assert_eq!(shown.action, "org.freedesktop.policykit.exec");
        assert!(base.action_id.is_empty());
    }

    #[test]
    fn pop_secret_bytes_from_end() {
        let mut s = "яa".to_string();
        pop_secret_bytes(&mut s, 1);
        assert_eq!(s, "я");
        pop_secret_bytes(&mut s, 2);
        assert!(s.is_empty());
        pop_secret_bytes(&mut s, 4);
        assert!(s.is_empty());
    }
}
