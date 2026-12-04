//! Когда демону открывать окно вызова (n9-callui): на новый входящий сразу, а если окно
//! упало посреди входящего/разговора — заново. Без D-Bus: решение по входам, чтобы проверять тестом.

use crate::call::Phase;

/// Сколько миллисекунд между попытками открыть окно, если оно не поднимается.
const RETRY_MS: u64 = 3000;
/// Подряд проверок «окна нет» до перезапуска: окно, закрывшееся вместе с концом звонка,
/// не должно воскреснуть из-за запаздывающего снимка.
const ABSENT_CHECKS: u32 = 2;

#[derive(Default)]
pub struct CalluiWatch {
    announced: bool,
    absent: u32,
    last_spawn_ms: Option<u64>,
}

impl CalluiWatch {
    pub fn new() -> Self {
        Self::default()
    }

    /// `present` вычисляется лениво: имя на шине проверяют только пока звонок живой.
    /// Истина — окно надо открыть сейчас.
    pub fn should_spawn(&mut self, phase: &Phase, now_ms: u64, present: impl FnOnce() -> bool) -> bool {
        let incoming = matches!(phase, Phase::Incoming { .. });
        let needs_window = incoming || matches!(phase, Phase::Active { .. });
        if !needs_window {
            self.announced = false;
            self.absent = 0;
            return false;
        }
        if present() {
            self.absent = 0;
            return false;
        }
        self.absent = self.absent.saturating_add(1);
        let first = incoming && !self.announced;
        let retry = self.announced
            && self.absent >= ABSENT_CHECKS
            && self.last_spawn_ms.map_or(true, |t| now_ms.saturating_sub(t) >= RETRY_MS);
        if first || retry {
            self.announced = true;
            self.last_spawn_ms = Some(now_ms);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inc() -> Phase {
        Phase::Incoming { path: "/c/1".into(), number: "5550100".into(), waiting_over_active: false }
    }
    fn act() -> Phase {
        Phase::Active { path: "/c/1".into(), number: "5550100".into(), started_ms: 0, held: false }
    }

    #[test]
    fn spawns_at_once_on_new_incoming_only_once() {
        let mut w = CalluiWatch::new();
        assert!(w.should_spawn(&inc(), 0, || false));
        // окно ещё не заняло имя: второй раз сразу не открываем
        assert!(!w.should_spawn(&inc(), 1000, || false));
        assert!(!w.should_spawn(&inc(), 2000, || true));
    }

    #[test]
    fn respawns_when_window_died_during_incoming() {
        let mut w = CalluiWatch::new();
        assert!(w.should_spawn(&inc(), 0, || false));
        assert!(!w.should_spawn(&inc(), 1000, || true));
        // окно упало: первая проверка без окна не открывает, вторая и пауза — открывает
        assert!(!w.should_spawn(&inc(), 2000, || false));
        assert!(w.should_spawn(&inc(), 4000, || false));
    }

    #[test]
    fn respawns_when_window_died_during_active_call() {
        let mut w = CalluiWatch::new();
        assert!(w.should_spawn(&inc(), 0, || false));
        assert!(!w.should_spawn(&act(), 1000, || true));
        assert!(!w.should_spawn(&act(), 2000, || false));
        assert!(w.should_spawn(&act(), 4000, || false));
        // не чаще чем раз в RETRY_MS, если окно не поднимается
        assert!(!w.should_spawn(&act(), 5000, || false));
        assert!(!w.should_spawn(&act(), 6000, || false));
        assert!(w.should_spawn(&act(), 7100, || false));
    }

    #[test]
    fn no_spawn_without_live_call_and_state_resets() {
        let mut w = CalluiWatch::new();
        let mut asked = false;
        assert!(!w.should_spawn(&Phase::Idle, 0, || {
            asked = true;
            false
        }));
        assert!(!asked, "без звонка шину не опрашиваем");
        assert!(w.should_spawn(&inc(), 1000, || false));
        assert!(!w.should_spawn(&Phase::Idle, 2000, || false));
        // новый звонок после конца прошлого — снова сразу
        assert!(w.should_spawn(&inc(), 3000, || false));
    }

    #[test]
    fn active_call_without_prior_announcement_is_not_hijacked() {
        // Исходящий из самого окна: демон не открывает второе окно, пока сам ничего не объявлял.
        let mut w = CalluiWatch::new();
        assert!(!w.should_spawn(&act(), 0, || false));
        assert!(!w.should_spawn(&act(), 5000, || false));
    }
}
