//! Измерение «тап → первое окно». Тап = Activate/Launch от оболочки (окно уже есть: тёплое,
//! фоновое, замороженное) или появление нового scope (холодный запуск; время — по mtime cgroup).
//! Окно = Foreground этого приложения от оболочки. Результат — строка в journal.
use crate::policy::id_matches;

/// Дольше этого тап считается потерянным (окно так и не показали).
const EXPIRE_MS: u64 = 30_000;

#[derive(Debug, Default)]
pub struct TapTimer {
    open: Vec<(String, &'static str, u64)>,
}

impl TapTimer {
    pub fn tap(&mut self, id: &str, kind: &'static str, at: u64) {
        self.open.retain(|(i, _, _)| !id_matches(i, id));
        self.open.push((id.to_string(), kind, at));
    }

    /// Показано окно `id` в момент `at`: (вид, миллисекунды).
    pub fn shown(&mut self, id: &str, at: u64) -> Option<(&'static str, u64)> {
        self.open.retain(|(_, _, t)| at < t + EXPIRE_MS);
        let i = self.open.iter().position(|(o, _, _)| id_matches(o, id))?;
        let (_, kind, t) = self.open.remove(i);
        Some((kind, at.saturating_sub(t)))
    }
}

/// Строка для journal (ищется по `N9_TAP2WIN`).
pub fn line(id: &str, kind: &str, ms: u64) -> String {
    format!("N9_TAP2WIN app={id} kind={kind} ms={ms}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_tap_to_window() {
        let mut t = TapTimer::default();
        t.tap("org.kde.kalk", "warm", 1_000);
        assert_eq!(t.shown("kalk", 1_180), Some(("warm", 180)));
        assert_eq!(t.shown("kalk", 1_200), None, "один тап — одно измерение");
        assert_eq!(t.shown("firefox", 1_200), None);
    }

    #[test]
    fn expires_and_replaces() {
        let mut t = TapTimer::default();
        t.tap("a", "cold", 0);
        assert_eq!(t.shown("a", 31_000), None, "устарел");
        t.tap("a", "cold", 100);
        t.tap("a", "frozen", 200);
        assert_eq!(t.shown("a", 300), Some(("frozen", 100)), "последний тап заменяет");
    }

    #[test]
    fn log_line() {
        assert_eq!(line("x", "cold", 842), "N9_TAP2WIN app=x kind=cold ms=842");
    }
}
