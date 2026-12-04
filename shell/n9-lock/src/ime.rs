//! Назначение поля и правка текста zwp_text_input_v3. Сокета Wayland здесь нет.
//! Числа — из text-input-unstable-v3.xml: content_purpose.digits/password,
//! content_hint.hidden_text/sensitive_data.
//! На done сначала DeleteSurroundingText (before_length), потом CommitString.
//! Preedit в секрет не писать. Курсор секрета всегда в конце, after_length не нужен.

#![allow(dead_code)]

/// content_purpose.digits
pub const PURPOSE_DIGITS: u32 = 2;
/// content_purpose.password
pub const PURPOSE_PASSWORD: u32 = 8;
/// content_hint.none
pub const HINT_NONE: u32 = 0;
/// content_hint.hidden_text — символы скрыты.
pub const HINT_HIDDEN_TEXT: u32 = 0x40;
/// content_hint.sensitive_data — текст не запоминать.
pub const HINT_SENSITIVE_DATA: u32 = 0x80;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    Digits,
    Password,
}

pub const fn purpose(is_password: bool) -> Purpose {
    if is_password {
        Purpose::Password
    } else {
        Purpose::Digits
    }
}

impl Purpose {
    /// Значение zwp_text_input_v3.content_purpose.
    pub const fn bits(self) -> u32 {
        match self {
            Purpose::Digits => PURPOSE_DIGITS,
            Purpose::Password => PURPOSE_PASSWORD,
        }
    }
}

/// Подсказка content_hint: для пароля скрытый ввод (hidden_text | sensitive_data).
/// Для цифр только sensitive_data: PIN не уходит в подсказки, но это не hidden_text.
pub const fn hint_bits(p: Purpose) -> u32 {
    match p {
        Purpose::Password => HINT_HIDDEN_TEXT | HINT_SENSITIVE_DATA,
        Purpose::Digits => HINT_SENSITIVE_DATA,
    }
}

/// Пара для set_content_type: (content_hint, content_purpose).
pub const fn content_type(is_password: bool) -> (u32, u32) {
    let p = purpose(is_password);
    (hint_bits(p), p.bits())
}

/// Правка строки пароля, та же, что `PinState::apply_ime` в режиме Password.
/// `before_bytes` снимаются с конца; срез в хвосте UTF-8 сдвигается к началу символа.
/// Управляющие из `text` выкидываются. Длиннее `max_bytes` — хвост обрезается
/// по границе символа, а не отклоняется целиком.
pub fn apply_text(secret: &str, before_bytes: u32, text: &str, max_bytes: usize) -> String {
    let cut = delete_cut(secret, before_bytes);
    let mut out = String::new();
    out.push_str(&secret[..cut]);
    for ch in text.chars() {
        if ch.is_control() {
            continue;
        }
        if out.len().saturating_add(ch.len_utf8()) > max_bytes {
            break;
        }
        out.push(ch);
    }
    if out.len() > max_bytes {
        let mut end = max_bytes;
        while end > 0 && !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
    }
    out
}

/// Индекс, с которого хвост выкидывается. Граница внутри символа откатывается к его началу.
fn delete_cut(secret: &str, before_bytes: u32) -> usize {
    let len = secret.len();
    let before = (before_bytes as usize).min(len);
    let mut cut = len - before;
    while cut > 0 && !secret.is_char_boundary(cut) {
        cut -= 1;
    }
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn purpose_and_hint_from_protocol() {
        assert_ne!(purpose(false), purpose(true));
        assert_eq!(purpose(false), Purpose::Digits);
        assert_eq!(purpose(true), Purpose::Password);
        // text-input-unstable-v3: digits=2, password=8
        assert_eq!(purpose(false).bits(), 2);
        assert_eq!(purpose(true).bits(), 8);
        assert_ne!(purpose(false).bits(), purpose(true).bits());
        // hidden_text=0x40, sensitive_data=0x80; скрытый ввод — только пароль
        assert_eq!(hint_bits(Purpose::Password), 0x40 | 0x80);
        assert_eq!(hint_bits(Purpose::Digits), 0x80);
        assert_eq!(hint_bits(Purpose::Digits) & 0x40, 0);
        assert_ne!(hint_bits(Purpose::Password), hint_bits(Purpose::Digits));
        assert_eq!(content_type(true), (0xc0, 8));
        assert_eq!(content_type(false), (0x80, 2));
    }

    #[test]
    fn three_cyrillic() {
        let s = apply_text("", 0, "абв", 64);
        assert_eq!(s, "абв");
        assert_eq!(s.chars().count(), 3);
    }

    #[test]
    fn delete_before_does_not_split_utf8() {
        assert_eq!("я".len(), 2);
        assert_eq!(apply_text("яя", 1, "", 64), "я");
        assert_eq!(apply_text("абв", 1, "", 64), "аб");
        assert_eq!(apply_text("абв", 3, "я", 64), "ая");
        assert_eq!(apply_text("€", 1, "", 64), "");
        assert_eq!(apply_text("€", 2, "", 64), "");
        assert_eq!(apply_text("a€", 2, "", 64), "a");
        assert_eq!(apply_text("я", 1, "б", 64), "б");
        assert_eq!(apply_text("аб", u32::MAX, "в", 64), "в");
        assert_eq!(apply_text("", 4, "а", 64), "а");
        let emoji = "😀";
        assert_eq!(emoji.len(), 4);
        assert_eq!(apply_text(emoji, 1, "", 64), "");
        assert_eq!(apply_text(emoji, 3, "я", 64), "я");
    }

    #[test]
    fn controls_dropped() {
        assert_eq!(apply_text("x", 0, "a\n\tb\u{7f}\u{0}c", 64), "xabc");
        assert_eq!(apply_text("я", 1, "\n\u{7f}", 64), "");
        assert!(apply_text("", 0, "а\nб", 64).chars().all(|c| !c.is_control()));
    }

    #[test]
    fn longer_than_max_truncated_not_rejected() {
        assert_eq!(apply_text("", 0, &"a".repeat(65), 64), "a".repeat(64));
        let many = "я".repeat(5); // 10 байт
        let got = apply_text("", 0, &many, 5);
        assert_eq!(got, "яя");
        assert_eq!(got.len(), 4);
        assert!(!got.is_empty(), "длинный ввод не отклоняется целиком");
        // префикс уже длиннее потолка — режем по границе, не по байту
        assert_eq!(apply_text("яя", 0, "", 3), "я");
        assert_eq!(apply_text("ab", 0, &"c".repeat(10), 4), "abcc");
        // удалили 2 байта, две «я» не влезают — остаётся одна
        let full = "a".repeat(64);
        let next = apply_text(&full, 2, "яя", 64);
        assert_eq!(next.len(), 64);
        assert_eq!(next.chars().filter(|c| *c == 'я').count(), 1);
        assert!(next.ends_with('я'));
    }
}
