//! Номер как ключ беседы и как подпись в заголовке.

/// Ключ группировки. Пустая строка — номера нет.
///
/// Киргизия (+996): `0XXXXXXXXX`, `996XXXXXXXXX`, `XXXXXXXXX` (9 цифр) → `+996XXXXXXXXX`.
/// Номера с `+`/`00` (в т.ч. +7 и другие иностранные) — только `+цифры`.
/// Короткие сервисные (до 6 цифр) остаются цифрами. Буквенные отправители («MegaCom», «O!»)
/// остаются как есть (обрезаны по краям): каждый — своя беседа, с цифрами не склеиваются.
pub fn normalize(raw: &str) -> String {
    if raw.chars().any(|c| c.is_alphabetic()) {
        return raw.trim().to_string();
    }
    let mut cleaned = String::with_capacity(raw.len());
    for c in raw.chars() {
        if c.is_whitespace() || matches!(c, '-' | '(' | ')' | '.') {
            continue;
        }
        cleaned.push(c);
    }
    if let Some(rest) = cleaned.strip_prefix("00") {
        cleaned = format!("+{rest}");
    }
    let had_plus = cleaned.starts_with('+');
    let digits: String = cleaned.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return String::new();
    }
    if had_plus {
        return format!("+{digits}");
    }
    if digits.len() == 10 && digits.starts_with('0') {
        return format!("+996{}", &digits[1..]);
    }
    if digits.len() == 12 && digits.starts_with("996") {
        return format!("+{digits}");
    }
    if digits.len() == 9 {
        return format!("+996{digits}");
    }
    digits
}

/// Можно ли отправить SMS на этот ключ (не буквенный отправитель).
pub fn is_dialable(normalized: &str) -> bool {
    !normalized.is_empty() && !normalized.chars().any(|c| c.is_alphabetic())
}

/// То, что показываем в заголовке. На вход — сырой номер или уже `normalize`.
pub fn display(normalized: &str) -> String {
    let s = normalize(normalized);
    if let Some(d) = s.strip_prefix("+996") {
        if d.len() == 9 && d.bytes().all(|b| b.is_ascii_digit()) {
            return format!("+996 {} {} {}", &d[0..3], &d[3..6], &d[6..9]);
        }
    }
    s
}

/// Один и тот же абонент. Пустые после нормализации не равны никому, даже друг другу.
pub fn same_peer(a: &str, b: &str) -> bool {
    let na = normalize(a);
    !na.is_empty() && na == normalize(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::demo;

    #[test]
    fn kg_forms_collapse_and_display() {
        let expect = "+996555123456";
        for raw in ["+996 555 123 456", "0555 123 456", "0555123456", "996555123456", "555123456", "00996 555 123-456", "0 (555) 123-456"] {
            assert_eq!(normalize(raw), expect, "{raw}");
            assert!(same_peer(raw, expect), "{raw}");
        }
        assert_eq!(display(expect), "+996 555 123 456");
        assert_eq!(display("0555 123 456"), "+996 555 123 456");
        assert_eq!(display(demo::PEER_MAMA), "+996 555 111 222");
        assert_eq!(display(demo::PEER_ANYA), "+996 700 444 555");
        assert_eq!(display(demo::PEER_OK), "+996 777 888 999");
    }

    #[test]
    fn foreign_short_and_alpha() {
        assert_eq!(normalize("+7 900 123-45-67"), "+79001234567");
        assert_eq!(display("+7 900 123-45-67"), "+79001234567");
        assert_eq!(normalize("+1 202 555 0143"), "+12025550143");
        assert_eq!(display("+12025550143"), "+12025550143");
        // российские формы без плюса больше не угадываются
        assert_eq!(normalize("89001234567"), "89001234567");
        assert_eq!(normalize("111"), "111");
        assert_eq!(normalize("0550"), "0550");
        assert_eq!(normalize("MegaCom"), "MegaCom");
        assert_eq!(normalize(" O! "), "O!");
        assert_eq!(display("MegaCom"), "MegaCom");
        assert!(!same_peer("MegaCom", "O!"));
        assert!(!same_peer("MegaCom", "555123456"));
        assert!(!same_peer("111", "0111"));
        assert!(!is_dialable("MegaCom"));
        assert!(is_dialable("+996555123456"));
        assert!(is_dialable("111"));
        assert!(!is_dialable(""));
    }

    #[test]
    fn same_peer_rules() {
        assert!(same_peer("+996 777 888 999", "+996777888999"));
        assert!(!same_peer(demo::PEER_MAMA, demo::PEER_ANYA));
        assert!(!same_peer(demo::PEER_MAMA, "+1 202 555 0143"));
        assert!(!same_peer("", ""));
        assert!(!same_peer("   ", "()-"));
        assert_eq!(normalize(""), "");
        assert_eq!(normalize("()-"), "");
    }
}
