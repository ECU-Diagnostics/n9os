//! «Тихие» клиенты: те, чей cgroup n9-appd замораживает (или вот-вот заморозит).
//!
//! Замороженный Wayland-клиент не читает сокет. Всё, что композитор ему шлёт (frame callbacks,
//! presentation feedback, configure), копится в буфере соединения; переполнение — и smithay
//! отключает клиента, приложение «само закрывается». Поэтому n9-appd ПЕРЕД заморозкой сообщает
//! композитору PID'ы (`org.n9.Comp1.SetQuiet`), а композитор перестаёт слать этим клиентам
//! всё, что можно отложить. Список — аренда: n9-appd подтверждает его каждый такт, не
//! подтвердил за [`LEASE`] (демон упал) — клиенты снова обычные, а не тихие навсегда.
//!
//! Идентификация по PID клиента из `SO_PEERCRED` (подделать нельзя), как в `prelaunch`.

use std::collections::BTreeSet;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use smithay::reexports::wayland_server::{protocol::wl_surface::WlSurface, Resource};

use crate::state::ClientState;

/// Сколько действует список без подтверждения. n9-appd шлёт его при каждом изменении и
/// подтверждает раз в ~10 с (`QUIET_RENEW` в n9-appd, такт при погашенном экране тоже 10 с):
/// запас на задержки его цикла (pw-dump, опрос MPRIS). Демон упал — клиенты обычные через минуту.
pub const LEASE: Duration = Duration::from_secs(60);
/// Потолок размера списка: защита от мусора по шине.
const MAX_PIDS: usize = 4096;

/// Чистая логика набора (для тестов): PID'ы и срок аренды.
#[derive(Debug, Default)]
pub struct QuietSet {
    pids: BTreeSet<i32>,
    until: Option<Instant>,
}

impl QuietSet {
    /// Действующий набор на момент `now` (просроченный — пустой).
    pub fn active(&self, now: Instant) -> BTreeSet<i32> {
        match self.until {
            Some(u) if now < u => self.pids.clone(),
            _ => BTreeSet::new(),
        }
    }

    pub fn contains(&self, pid: i32, now: Instant) -> bool {
        pid > 0 && self.until.is_some_and(|u| now < u) && self.pids.contains(&pid)
    }

    /// Заменить набор целиком. Возвращает (кто стал тихим, кого отпустили) относительно действующего.
    pub fn replace(&mut self, pids: &[i32], now: Instant) -> (Vec<i32>, Vec<i32>) {
        let old = self.active(now);
        let new: BTreeSet<i32> = pids.iter().copied().filter(|p| *p > 0).take(MAX_PIDS).collect();
        let added = new.difference(&old).copied().collect();
        let released = old.difference(&new).copied().collect();
        self.until = (!new.is_empty()).then_some(now + LEASE);
        self.pids = new;
        (added, released)
    }

    /// Убрать один PID (клиента активируют): возвращает, был ли он тихим.
    pub fn remove(&mut self, pid: i32, now: Instant) -> bool {
        let was = self.contains(pid, now);
        self.pids.remove(&pid);
        was
    }
}

static SET: Mutex<Option<QuietSet>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut QuietSet) -> R) -> R {
    let mut g = SET.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(QuietSet::default))
}

pub fn replace(pids: &[i32]) -> (Vec<i32>, Vec<i32>) {
    with(|s| s.replace(pids, Instant::now()))
}

pub fn remove(pid: i32) -> bool {
    with(|s| s.remove(pid, Instant::now()))
}

pub fn is_pid_quiet(pid: i32) -> bool {
    with(|s| s.contains(pid, Instant::now()))
}

/// PID клиента поверхности (0 — неизвестен).
pub fn surface_pid(surface: &WlSurface) -> i32 {
    surface
        .client()
        .and_then(|c| c.get_data::<ClientState>().map(ClientState::pid))
        .unwrap_or(0)
}

/// Клиенту этой поверхности сейчас нельзя слать отложимое?
pub fn surface_quiet(surface: &WlSurface) -> bool {
    let pid = surface_pid(surface);
    pid > 0 && is_pid_quiet(pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replace_reports_added_and_released() {
        let t = Instant::now();
        let mut s = QuietSet::default();
        let (a, r) = s.replace(&[10, 11, -1, 0], t);
        assert_eq!((a, r), (vec![10, 11], vec![]));
        let (a, r) = s.replace(&[11, 12], t);
        assert_eq!((a, r), (vec![12], vec![10]));
        let (a, r) = s.replace(&[], t);
        assert_eq!((a, r), (vec![], vec![11, 12]));
        assert!(!s.contains(11, t));
    }

    #[test]
    fn lease_expires() {
        let t = Instant::now();
        let mut s = QuietSet::default();
        s.replace(&[7], t);
        assert!(s.contains(7, t + LEASE - Duration::from_millis(1)));
        assert!(!s.contains(7, t + LEASE), "просроченная аренда: клиент снова обычный");
        // Просроченное — как пустое: новый набор считает всех «добавленными».
        let (a, r) = s.replace(&[7], t + LEASE * 2);
        assert_eq!((a, r), (vec![7], vec![]));
    }

    #[test]
    fn remove_one() {
        let t = Instant::now();
        let mut s = QuietSet::default();
        s.replace(&[1, 2], t);
        assert!(s.remove(1, t));
        assert!(!s.remove(1, t));
        assert!(s.contains(2, t));
    }

    #[test]
    fn capped() {
        let t = Instant::now();
        let mut s = QuietSet::default();
        let many: Vec<i32> = (1..=(MAX_PIDS as i32 + 100)).collect();
        s.replace(&many, t);
        assert_eq!(s.active(t).len(), MAX_PIDS);
    }
}
