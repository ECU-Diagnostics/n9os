//! Подсветка через sysfs (/sys/class/backlight/*/brightness) — только атрибуты brightness/max_brightness.
use std::fs;
use std::path::PathBuf;

/// Доля 0.0..=1.0 → сырое 0..=max (округление half away from 0, clamp).
/// max == 0 или NaN → 0. Вызывающий не пишет в sysfs, если max == 0.
pub fn fraction_to_raw(fraction: f64, max: u32) -> u32 {
    if max == 0 || fraction.is_nan() {
        return 0;
    }
    let scaled = (fraction.clamp(0.0, 1.0) * f64::from(max)).round();
    if scaled <= 0.0 {
        0
    } else if scaled >= f64::from(max) {
        max
    } else {
        scaled as u32
    }
}

/// Видимое сырое значение: user, но не выше потолка доли (экономия). Ноль не возвращается, если max > 0.
pub fn capped_raw(user: u32, max: u32, cap: Option<f64>) -> u32 {
    if max == 0 {
        return 0;
    }
    let mut raw = user.max(1).min(max);
    if let Some(c) = cap {
        let cap_raw = fraction_to_raw(c, max).max(1);
        raw = raw.min(cap_raw);
    }
    raw
}

/// Шаг в процентных пунктах от max: `user + delta_percent * max / 100` (к нулю).
/// Зажато в 1..=max. max == 0 → 0. Ноль при max > 0 не возвращается:
/// 0 в sysfs на этом телефоне значит «процесс умер при выключенном экране».
pub fn nudge_raw(user: u32, max: u32, delta_percent: i32) -> u32 {
    if max == 0 {
        return 0;
    }
    let max_i = i64::from(max);
    let step = i64::from(delta_percent).saturating_mul(max_i) / 100;
    let next = i64::from(user).saturating_add(step);
    if next <= 1 {
        1
    } else if next >= max_i {
        max
    } else {
        next as u32
    }
}

/// Один шаг плавного перехода: ~28 % оставшегося пути, минимум 1, без перелёта.
/// Лестница сходится за конечное число шагов (хвост идёт по 1).
pub fn ramp_step(cur: u32, target: u32) -> u32 {
    if cur == target {
        return cur;
    }
    let d = i64::from(target) - i64::from(cur);
    let step = ((d.abs() * 28 + 99) / 100).max(1);
    (i64::from(cur) + d.signum() * step.min(d.abs())) as u32
}

/// Период шага перехода.
pub const RAMP_TICK_MS: u64 = 25;

pub struct Backlight {
    dir: PathBuf,
    max: u32,
    /// Яркость, выбранная пользователем (сырое значение). Потолок экономии её не затирает.
    pub user: u32,
    /// Доля-потолок. None — писать user как есть.
    cap: Option<f64>,
    state_file: Option<PathBuf>,
    /// Процент затемнения (простой). None — полная яркость.
    dim: Option<u32>,
    /// Экран погашен (apply_zero): ненулевая запись запрещена, пока не позовут apply_user/apply_dim.
    off: bool,
    /// Последнее значение, ушедшее в sysfs.
    shown: u32,
    /// Цель плавного перехода (сырая, уже с потолком и затемнением).
    ramp: Option<u32>,
}

impl Backlight {
    pub fn open(configured: &str) -> Option<Backlight> {
        let dir = if !configured.is_empty() {
            PathBuf::from(configured)
        } else {
            let mut v: Vec<_> = fs::read_dir("/sys/class/backlight").ok()?.flatten().map(|e| e.path()).collect();
            v.sort();
            v.into_iter().next()?
        };
        let max: u32 = fs::read_to_string(dir.join("max_brightness")).ok()?.trim().parse().ok()?;
        if max == 0 {
            return None;
        }
        let cur: u32 = fs::read_to_string(dir.join("brightness")).ok()?.trim().parse().ok()?;
        let state_file = std::env::var("XDG_RUNTIME_DIR").ok().map(|d| PathBuf::from(d).join("n9-powerd.brightness"));
        let mut b = Backlight { dir, max, user: cur, cap: None, state_file, dim: None, off: false, shown: cur, ramp: None };
        if cur == 0 {
            // Прошлый экземпляр мог умереть при погашенной подсветке.
            let saved = b
                .state_file
                .as_ref()
                .and_then(|p| fs::read_to_string(p).ok())
                .and_then(|s| s.trim().parse::<u32>().ok())
                .filter(|v| *v > 0)
                .unwrap_or(max / 2 + 1);
            b.user = saved.min(max);
            b.write_raw(b.user);
        } else {
            b.persist();
        }
        Some(b)
    }

    fn write_raw(&mut self, v: u32) {
        if self.max == 0 {
            return;
        }
        self.ramp = None;
        let v = if self.off { 0 } else { v };
        self.shown = v.min(self.max);
        if let Err(e) = fs::write(self.dir.join("brightness"), v.min(self.max).to_string()) {
            eprintln!("n9-powerd: запись яркости: {e}");
        }
    }

    fn persist(&self) {
        if let Some(p) = &self.state_file {
            let _ = fs::write(p, self.user.to_string());
        }
    }

    pub fn fraction(&self) -> f64 {
        self.user as f64 / self.max as f64
    }

    /// Доля, которая сейчас в sysfs (с потолком).
    pub fn visible_fraction(&self) -> f64 {
        if self.max == 0 {
            return 0.0;
        }
        f64::from(capped_raw(self.user, self.max, self.cap)) / f64::from(self.max)
    }

    /// Сырое значение для sysfs сейчас: потолок экономии, затем затемнение простоя.
    fn wanted_raw(&self) -> u32 {
        let base = capped_raw(self.user, self.max, self.cap);
        match self.dim {
            Some(p) => ((u64::from(base) * u64::from(p.min(100)) / 100) as u32).clamp(1, base.max(1)),
            None => base,
        }
    }

    pub fn set_cap(&mut self, cap: Option<f64>) {
        self.cap = cap;
        self.write_raw(self.wanted_raw());
    }

    /// Плавная смена пользовательской доли (автояркость, правка файла). Экран погашен или
    /// переход не нужен — пишет сразу. Дальше зовите `ramp_tick`, пока он отдаёт true.
    pub fn set_user_fraction_smooth(&mut self, f: f64) {
        if self.max == 0 {
            return;
        }
        self.user = fraction_to_raw(f, self.max).max(1);
        self.persist();
        let target = self.wanted_raw();
        if self.off || self.shown == 0 || self.shown == target {
            self.write_raw(target);
        } else {
            self.ramp = Some(target);
        }
    }

    pub fn ramping(&self) -> bool {
        self.ramp.is_some()
    }

    /// Следующий шаг перехода. true — нужен ещё шаг.
    pub fn ramp_tick(&mut self) -> bool {
        let Some(t) = self.ramp else { return false };
        let next = ramp_step(self.shown, t);
        self.write_raw(next);
        if next != t {
            self.ramp = Some(t);
        }
        self.ramp.is_some()
    }

    /// Установить пользовательскую яркость (0..1); минимум 1 (чтобы экран не «пропал»).
    /// В sysfs уходит видимое значение: не выше потолка экономии.
    pub fn set_user_fraction(&mut self, f: f64) {
        if self.max == 0 {
            return;
        }
        let raw = fraction_to_raw(f, self.max).max(1);
        self.user = raw;
        self.persist();
        self.write_raw(self.wanted_raw());
    }

    pub fn apply_user(&mut self) {
        self.off = false;
        self.dim = None;
        self.write_raw(self.wanted_raw());
    }

    pub fn apply_dim(&mut self, percent: u32) {
        self.off = false;
        self.dim = Some(percent);
        self.write_raw(self.wanted_raw());
    }

    pub fn apply_zero(&mut self) {
        self.off = true;
        self.write_raw(0);
    }

    /// `delta` — процентные пункты от max (+10 → +10% max). Шаг от видимого уровня,
    /// чтобы при потолке кнопка меняла экран. Не пишет 0. Возвращает видимую долю.
    pub fn nudge_percent(&mut self, delta: i32) -> f64 {
        if self.max == 0 {
            return 0.0;
        }
        let mut raw = nudge_raw(capped_raw(self.user, self.max, self.cap), self.max, delta);
        if let Some(c) = self.cap {
            raw = raw.min(fraction_to_raw(c, self.max).max(1));
        }
        self.user = raw;
        self.persist();
        self.write_raw(self.wanted_raw());
        self.visible_fraction()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fraction_to_raw_round_and_clamp() {
        assert_eq!(capped_raw(200, 255, None), 200);
        assert_eq!(capped_raw(200, 255, Some(0.40)), fraction_to_raw(0.40, 255).max(1));
        assert!(capped_raw(200, 255, Some(0.40)) < 200);
        assert_eq!(capped_raw(10, 255, Some(0.40)), 10);
        assert_eq!(capped_raw(0, 255, Some(0.40)), 1);
        assert_eq!(capped_raw(5, 0, Some(0.40)), 0);
        assert_eq!(fraction_to_raw(0.0, 255), 0);
        assert_eq!(fraction_to_raw(1.0, 255), 255);
        assert_eq!(fraction_to_raw(0.5, 10), 5);
        assert_eq!(fraction_to_raw(0.5, 3), 2);
        assert_eq!(fraction_to_raw(0.44, 10), 4);
        assert_eq!(fraction_to_raw(0.49, 10), 5);
        assert_eq!(fraction_to_raw(1.7, 10), 10);
        assert_eq!(fraction_to_raw(-0.2, 10), 0);
        assert_eq!(fraction_to_raw(f64::INFINITY, 100), 100);
        assert_eq!(fraction_to_raw(f64::NEG_INFINITY, 100), 0);
        assert_eq!(fraction_to_raw(1.0, u32::MAX), u32::MAX);
        assert_eq!(fraction_to_raw(0.0, u32::MAX), 0);
    }

    #[test]
    fn ramp_converges_monotonic_without_overshoot() {
        for (from, to) in [(100u32, 4000u32), (4000, 100), (5, 6), (7, 7), (1, 4095), (4095, 1)] {
            let mut cur = from;
            let mut n = 0;
            while cur != to {
                let nx = ramp_step(cur, to);
                assert_ne!(nx, cur, "застряли {from}->{to}");
                if from < to {
                    assert!(nx > cur && nx <= to);
                } else {
                    assert!(nx < cur && nx >= to);
                }
                cur = nx;
                n += 1;
                assert!(n < 80, "слишком долго {from}->{to}");
            }
        }
        // Первый шаг заметный, но не скачок на всю цель.
        assert!(ramp_step(100, 4000) > 101 && ramp_step(100, 4000) < 4000);
    }

    fn bl(max: u32, cur: u32) -> Backlight {
        let dir = std::env::temp_dir().join(format!("n9-bl-{}-{}", std::process::id(), cur));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("max_brightness"), max.to_string()).unwrap();
        fs::write(dir.join("brightness"), cur.to_string()).unwrap();
        Backlight { dir, max, user: cur, cap: None, state_file: None, dim: None, off: false, shown: cur, ramp: None }
    }
    fn sys(b: &Backlight) -> u32 {
        fs::read_to_string(b.dir.join("brightness")).unwrap().trim().parse().unwrap()
    }

    #[test]
    fn smooth_write_ramps_and_off_screen_stays_dark() {
        let mut b = bl(1000, 100);
        b.set_user_fraction_smooth(0.8);
        assert_eq!(sys(&b), 100, "сразу не прыгаем");
        assert!(b.ramping());
        let mut n = 0;
        while b.ramp_tick() {
            n += 1;
            assert!(n < 80);
        }
        assert_eq!(sys(&b), 800);
        assert!(!b.ramping());
        // Погашен: запись доли не зажигает подсветку.
        b.apply_zero();
        b.set_user_fraction_smooth(0.3);
        assert_eq!(sys(&b), 0);
        b.apply_user();
        assert_eq!(sys(&b), 300);
        // Затемнён: автояркость не снимает затемнение.
        b.apply_dim(50);
        assert_eq!(sys(&b), 150);
        b.set_user_fraction_smooth(0.6);
        while b.ramp_tick() {}
        assert_eq!(sys(&b), 300);
        b.apply_user();
        assert_eq!(sys(&b), 600);
    }

    #[test]
    fn fraction_to_raw_max_zero_and_nan() {
        assert_eq!(fraction_to_raw(0.5, 0), 0);
        assert_eq!(fraction_to_raw(1.0, 0), 0);
        assert_eq!(fraction_to_raw(f64::NAN, 0), 0);
        assert_eq!(fraction_to_raw(f64::NAN, 4095), 0);
    }

    #[test]
    fn nudge_raw_step_clamp_floor_and_zero_max() {
        assert_eq!(nudge_raw(50, 100, 10), 60);
        assert_eq!(nudge_raw(50, 100, -10), 40);
        assert_eq!(nudge_raw(95, 100, 10), 100);
        assert_eq!(nudge_raw(100, 100, 10), 100);
        assert_eq!(nudge_raw(50, 100, 1000), 100);
        assert_eq!(nudge_raw(5, 100, -10), 1);
        assert_eq!(nudge_raw(1, 100, -10), 1);
        assert_eq!(nudge_raw(0, 100, 0), 1);
        assert_eq!(nudge_raw(0, 100, -50), 1);
        assert_eq!(nudge_raw(50, 0, 10), 0);
        assert_eq!(nudge_raw(1, 0, -10), 0);
        assert_eq!(nudge_raw(0, 0, 0), 0);
        // 10% от 255 = 25 (целочисленно).
        assert_eq!(nudge_raw(0, 255, 10), 25);
        assert_eq!(nudge_raw(128, 255, -10), 103);
        assert_eq!(nudge_raw(u32::MAX, u32::MAX, i32::MAX), u32::MAX);
        assert_eq!(nudge_raw(0, u32::MAX, i32::MIN), 1);
    }
}
