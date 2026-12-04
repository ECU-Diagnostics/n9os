//! Правка строки поля. Текст наружу не пишется.

/// Дописать зафиксированный ввод в конец.
pub fn apply_commit(buf: &mut String, text: &str) {
    buf.push_str(text);
}

/// Как показывать committed + preedit. В секретном поле оба скрыты точками, по точке на скаляр.
pub fn apply_preedit_visible(committed: &str, preedit: &str, secret: bool) -> String {
    if secret {
        let mut both = String::with_capacity(committed.len() + preedit.len());
        both.push_str(committed);
        both.push_str(preedit);
        mask_secret(&both)
    } else {
        let mut s = String::with_capacity(committed.len() + preedit.len());
        s.push_str(committed);
        s.push_str(preedit);
        s
    }
}

/// Удаляет `before_chars` скаляров перед курсором и `after_chars` после.
/// Курсор стоит в конце `buf`: поле пароля только дописывает.
pub fn apply_delete(buf: &mut String, before_chars: usize, after_chars: usize) {
    if before_chars == 0 && after_chars == 0 || buf.is_empty() {
        return;
    }
    let mut chars: Vec<char> = buf.chars().collect();
    let n = chars.len();
    let cursor = n;
    let from = cursor.saturating_sub(before_chars);
    let to = cursor.saturating_add(after_chars).min(n);
    if from < to {
        chars.drain(from..to);
        *buf = chars.into_iter().collect();
    }
}

/// Одна «•» на каждый unicode scalar.
pub fn mask_secret(s: &str) -> String {
    let mut out = String::new();
    for _ in s.chars() {
        out.push('•');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_appends() {
        let mut s = String::new();
        apply_commit(&mut s, "аб");
        assert_eq!(s, "аб");
        apply_commit(&mut s, "в");
        assert_eq!(s, "абв");
        apply_commit(&mut s, "");
        assert_eq!(s, "абв");
    }

    #[test]
    fn delete_around_end_cursor() {
        let mut s = "привет".to_string();
        apply_delete(&mut s, 2, 0);
        assert_eq!(s, "прив");
        apply_delete(&mut s, 0, 3);
        assert_eq!(s, "прив");
        apply_delete(&mut s, 1, 1);
        assert_eq!(s, "при");
        apply_delete(&mut s, 0, 0);
        assert_eq!(s, "при");
        apply_delete(&mut s, 10, 0);
        assert_eq!(s, "");
        apply_delete(&mut s, 1, 1);
        assert_eq!(s, "");
    }

    #[test]
    fn mask_scalars_and_preedit() {
        assert_eq!(mask_secret(""), "");
        assert_eq!(mask_secret("aб"), "••");
        assert_eq!(mask_secret("ё"), "•");
        assert_eq!(apply_preedit_visible("ab", "c", false), "abc");
        assert_eq!(apply_preedit_visible("ab", "c", true), "•••");
        assert_eq!(apply_preedit_visible("я", "", true), "•");
        assert_eq!(apply_preedit_visible("", "", true), "");
    }
}
