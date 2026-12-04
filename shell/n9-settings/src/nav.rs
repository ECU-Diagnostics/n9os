#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Home,
    Network,
    Bluetooth,
    Display,
    Sound,
    Battery,
    Storage,
    Apps,
    DateTime,
    About,
    Notifications,
    Wallpaper,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    None,
    Dirty,
    Push(Screen),
    Pop,
    /// Экран и view для `page.show`. Пустой view — только `nav.set`, без show.
    Open(Screen, String),
}

#[derive(Clone, Debug)]
pub struct Nav {
    pub stack: Vec<Screen>,
    pub scroll: Vec<f32>,
}

impl Nav {
    pub fn new() -> Self {
        Self { stack: vec![Screen::Home], scroll: vec![0.0] }
    }

    pub fn current(&self) -> Screen {
        self.stack.last().copied().unwrap_or(Screen::Home)
    }

    /// Скролл нового экрана — 0.
    pub fn push(&mut self, s: Screen) {
        self.stack.push(s);
        self.scroll.push(0.0);
    }

    /// Не снимает последний Home.
    pub fn pop(&mut self) {
        if self.stack.len() > 1 {
            self.stack.pop();
            self.scroll.pop();
        }
    }

    /// Стек `[Home]` или `[Home, s]`, скролл 0.
    pub fn set(&mut self, s: Screen) {
        if s == Screen::Home {
            self.stack = vec![Screen::Home];
            self.scroll = vec![0.0];
        } else {
            self.stack = vec![Screen::Home, s];
            self.scroll = vec![0.0, 0.0];
        }
    }

    pub fn scroll(&self) -> f32 {
        self.scroll.last().copied().unwrap_or(0.0)
    }

    pub fn set_scroll(&mut self, v: f32) {
        if let Some(s) = self.scroll.last_mut() {
            *s = v;
        }
    }

    /// Прибавляет dy и зажимает в 0..=max_scroll.
    pub fn add_scroll(&mut self, dy: f32, max_scroll: f32) {
        let max_scroll = max_scroll.max(0.0);
        if let Some(s) = self.scroll.last_mut() {
            *s = (*s + dy).clamp(0.0, max_scroll);
        }
    }
}

/// Внешние действия (dbus, файлы, wpctl, sysfs) запрещены в дампе и демо.
pub fn mutations_allowed() -> bool {
    std::env::var_os("N9_DUMP").is_none() && std::env::var_os("N9_DEMO").is_none()
}

/// Скорость прокрутки, dp/с, по точкам за последние 120 мс.
/// Меньше двух точек или палец стоял (нет хода) — 0.
/// Знак: палец вверх → положительная скорость (список едет за пальцем).
pub(crate) fn fling_velocity(samples: &[(std::time::Instant, f32)], now: std::time::Instant) -> f32 {
    use std::time::Duration;
    let recent: Vec<(std::time::Instant, f32)> = samples
        .iter()
        .copied()
        .filter(|(t, _)| now.saturating_duration_since(*t) < Duration::from_millis(120))
        .collect();
    if recent.len() < 2 {
        return 0.0;
    }
    let first = recent[0];
    let last = recent[recent.len() - 1];
    let dt = last.0.saturating_duration_since(first.0).as_secs_f32();
    if dt < 0.008 {
        return 0.0;
    }
    let dy = last.1 - first.1;
    if dy.abs() < 0.5 {
        return 0.0;
    }
    -dy / dt
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_pop_set_scroll_clamp() {
        let mut n = Nav::new();
        assert_eq!(n.current(), Screen::Home);
        assert_eq!(n.stack, vec![Screen::Home]);
        assert_eq!(n.scroll(), 0.0);

        n.add_scroll(15.0, 100.0);
        assert_eq!(n.scroll(), 15.0);
        n.add_scroll(-50.0, 100.0);
        assert_eq!(n.scroll(), 0.0);
        n.add_scroll(1000.0, 40.0);
        assert_eq!(n.scroll(), 40.0);

        n.push(Screen::Battery);
        assert_eq!(n.current(), Screen::Battery);
        assert_eq!(n.scroll(), 0.0);
        assert_eq!(n.stack, vec![Screen::Home, Screen::Battery]);

        n.add_scroll(12.0, 30.0);
        n.push(Screen::About);
        assert_eq!(n.scroll(), 0.0);
        n.pop();
        assert_eq!(n.current(), Screen::Battery);
        assert_eq!(n.scroll(), 12.0);
        n.pop();
        assert_eq!(n.current(), Screen::Home);
        assert_eq!(n.scroll(), 40.0);
        n.pop();
        assert_eq!(n.stack, vec![Screen::Home]);
        assert_eq!(n.current(), Screen::Home);

        n.set(Screen::Sound);
        assert_eq!(n.stack, vec![Screen::Home, Screen::Sound]);
        assert_eq!(n.scroll(), 0.0);
        n.add_scroll(5.0, 10.0);
        n.set(Screen::Home);
        assert_eq!(n.stack, vec![Screen::Home]);
        assert_eq!(n.scroll(), 0.0);

        n.set(Screen::Network);
        n.push(Screen::Display);
        n.set(Screen::About);
        assert_eq!(n.stack, vec![Screen::Home, Screen::About]);
        assert_eq!(n.scroll(), 0.0);

        n.push(Screen::Wallpaper);
        n.pop();
        n.push(Screen::Notifications);
        assert_eq!(n.current(), Screen::Notifications);
        assert_eq!(n.stack, vec![Screen::Home, Screen::About, Screen::Notifications]);
        assert_eq!(n.scroll(), 0.0);
        n.pop();
        assert_eq!(n.current(), Screen::About);
        assert_eq!(n.stack, vec![Screen::Home, Screen::About]);
    }

    #[test]
    fn fling_velocity_window() {
        use std::time::{Duration, Instant};
        let now = Instant::now();
        assert_eq!(fling_velocity(&[], now), 0.0);
        assert_eq!(fling_velocity(&[(now, 10.0)], now), 0.0);
        let old = now.checked_sub(Duration::from_millis(400)).unwrap();
        let old2 = old + Duration::from_millis(30);
        assert_eq!(fling_velocity(&[(old, 0.0), (old2, -40.0)], now), 0.0);
        let a = now.checked_sub(Duration::from_millis(40)).unwrap();
        let b = now.checked_sub(Duration::from_millis(10)).unwrap();
        let v = fling_velocity(&[(a, 100.0), (b, 70.0)], now);
        assert!((v - 1000.0).abs() < 1.0, "{v}");
        assert_eq!(fling_velocity(&[(a, 10.0), (b, 10.2)], now), 0.0);
    }
}
