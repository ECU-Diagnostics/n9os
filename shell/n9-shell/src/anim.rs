// Анимации: ease-out и твин по времени.
/// ease-out cubic
pub fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// Самая короткая доводка броска, с.
const FLING_MIN_DUR: f32 = 0.14;

#[derive(Clone, Copy)]
pub struct Tween {
    pub from: f32,
    pub to: f32,
    pub start: std::time::Instant,
    pub dur: f32, // секунды
    /// Начальная скорость (единиц/с). 0 — обычный ease-out; иначе кубика Эрмита от скорости пальца.
    pub v0: f32,
}
impl Tween {
    pub fn new(from: f32, to: f32, dur: f32) -> Self {
        Tween { from, to, start: std::time::Instant::now(), dur, v0: 0.0 }
    }
    /// Довод со скоростью пальца `v0` (единиц/с, знак вдоль оси значения). Скорость против цели
    /// или нулевая — обычный твин. Быстрый бросок укорачивает время (не короче FLING_MIN_DUR).
    pub fn fling(from: f32, to: f32, dur: f32, v0: f32) -> Self {
        let d = to - from;
        if d.abs() < 1e-6 || !v0.is_finite() || v0 * d <= 0.0 {
            return Tween::new(from, to, dur);
        }
        let dur = (2.0 * d.abs() / v0.abs()).clamp(FLING_MIN_DUR, dur);
        Tween { from, to, start: std::time::Instant::now(), dur, v0 }
    }
    pub fn at(&self, now: std::time::Instant) -> f32 {
        let t = now.duration_since(self.start).as_secs_f32() / self.dur;
        if self.v0 == 0.0 {
            return self.from + (self.to - self.from) * ease(t);
        }
        // Кубика Эрмита: начальная скорость v0, нулевая в конце; не выходим за [from, to].
        let s = t.clamp(0.0, 1.0);
        let (s2, s3) = (s * s, s * s * s);
        let v = (s3 - 2.0 * s2 + s) * self.dur * self.v0;
        let p = (2.0 * s3 - 3.0 * s2 + 1.0) * self.from + (-2.0 * s3 + 3.0 * s2) * self.to + v;
        p.clamp(self.from.min(self.to), self.from.max(self.to))
    }
    pub fn done(&self, now: std::time::Instant) -> bool {
        now.duration_since(self.start).as_secs_f32() >= self.dur
    }
}

/// ω критического затухания: x'' = ω² (target − x) − 2 ω x'.
/// Ход на высоту экрана (2340 px, v = 0) доходит до порога примерно за 250 мс,
/// как `Tween` шторки (0.25 с, ease-out).
const SPRING_W: f32 = 48.0;

/// Положение уже нарисованной поверхности. Единица — у вызывающего (px или dp).
#[derive(Clone, Copy)]
pub struct Spring {
    pub x: f32,
    pub v: f32,
    pub target: f32,
}

impl Spring {
    pub fn new(x: f32) -> Self {
        Spring { x, v: 0.0, target: x }
    }

    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    /// Прибавить скорость. Единица — dp/с или px/с, как у вызывающего.
    pub fn kick(&mut self, v: f32) {
        self.v += v;
    }

    /// Точный шаг критического затухания, `dt` в секундах.
    /// `true`, пока `|x − target| > 0.5` или `|v| > 8`.
    pub fn step(&mut self, dt: f32) -> bool {
        if !self.x.is_finite() || !self.v.is_finite() || !self.target.is_finite() {
            self.v = 0.0;
            if self.target.is_finite() {
                self.x = self.target;
            }
            return false;
        }
        if !self.moving() {
            self.x = self.target;
            self.v = 0.0;
            return false;
        }
        if !dt.is_finite() || dt <= 0.0 {
            return true;
        }
        let y0 = self.x - self.target;
        let v0 = self.v;
        let w = SPRING_W;
        let e = (-w * dt).exp();
        let b = v0 + w * y0;
        let y = (y0 + b * dt) * e;
        let v = (b - w * (y0 + b * dt)) * e;
        if !y.is_finite() || !v.is_finite() {
            self.x = self.target;
            self.v = 0.0;
            return false;
        }
        self.x = self.target + y;
        self.v = v;
        if !self.moving() {
            self.x = self.target;
            self.v = 0.0;
            return false;
        }
        true
    }

    fn moving(&self) -> bool {
        (self.x - self.target).abs() > 0.5 || self.v.abs() > 8.0
    }
}

/// `progress` 0..1 (0 спрятано, 1 показано). `span_px` — высота панели.
/// 0 = на месте, положительное = спрятано вверх.
pub fn slide_offset_px(progress: f32, span_px: i32) -> i32 {
    if span_px <= 0 {
        return 0;
    }
    let p = if progress.is_finite() {
        progress.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let hidden = (1.0 - p) * span_px as f32;
    hidden.round().clamp(0.0, span_px as f32) as i32
}

/// Damage непрозрачной панели `w`×`panel_h` при сдвиге вверх.
/// Не больше двух полос (ушедшая и занятая). Полный прямоугольник панели
/// не возвращается, если сдвиг меньше её высоты: перекрытие — тот же буфер.
/// `(x, y, w, h)`, y вниз; верх панели при смещении `offset` лежит на `y = -offset`.
pub fn slide_damage_px(
    prev_offset: i32,
    new_offset: i32,
    w: i32,
    panel_h: i32,
) -> (Vec<(i32, i32, i32, i32)>, u64) {
    if w <= 0 || panel_h <= 0 || prev_offset == new_offset {
        return (Vec::new(), 0);
    }
    let ph = panel_h as i64;
    let t0 = -(prev_offset as i64);
    let t1 = -(new_offset as i64);
    let b0 = t0 + ph;
    let b1 = t1 + ph;
    let top_lo = t0.min(t1);
    let top_hi = t0.max(t1);
    let bot_lo = b0.min(b1);
    let bot_hi = b0.max(b1);
    let mut rects = Vec::with_capacity(2);
    let mut px = 0u64;
    let mut push = |y: i64, h: i64| {
        if h <= 0 || y < i32::MIN as i64 || y > i32::MAX as i64 {
            return;
        }
        let h = h.min(i32::MAX as i64) as i32;
        rects.push((0, y as i32, w, h));
        px = px.saturating_add((w as u64).saturating_mul(h as u64));
    };
    if top_hi >= bot_lo {
        push(t0, ph);
        push(t1, ph);
    } else {
        push(top_lo, top_hi - top_lo);
        push(bot_lo, bot_hi - bot_lo);
    }
    (rects, px)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_from_rest_is_monotonic_and_near_250ms() {
        let mut s = Spring::new(2340.0);
        s.set_target(0.0);
        let mut prev = s.x;
        let mut t = 0.0f32;
        let dt = 1.0 / 60.0;
        let mut settled = None;
        while t < 1.0 {
            let moving = s.step(dt);
            assert!(s.x <= prev + 1.0e-3, "не монотонно {prev} -> {}", s.x);
            assert!(s.x >= -1.0, "перелёт {}", s.x);
            prev = s.x;
            t += dt;
            if !moving {
                settled = Some(t);
                break;
            }
        }
        let settled = settled.expect("не осела");
        assert!(
            (0.20..0.32).contains(&settled),
            "порог за {settled} с, ждали ~0.25"
        );
        assert!((s.x - s.target).abs() <= 0.5);
        assert!(s.v.abs() <= 8.0);
        assert!(!s.step(dt));
    }

    #[test]
    fn spring_kick_reaches_and_rests() {
        let mut s = Spring::new(0.0);
        s.set_target(400.0);
        s.kick(50_000.0);
        assert!(s.step(0.0), "нулевой dt не гасит скорость");
        let mut t = 0.0f32;
        let dt = 1.0 / 120.0;
        let mut moved = false;
        while t < 2.0 {
            if (s.x - 400.0).abs() > 1.0 {
                moved = true;
            }
            if !s.step(dt) {
                break;
            }
            t += dt;
        }
        assert!(moved);
        assert!(t < 2.0, "не осела за 2 с");
        assert!((s.x - 400.0).abs() <= 0.5);
        assert!(s.v.abs() <= 8.0);
        assert!(!s.step(dt));
    }

    #[test]
    fn slide_offset_shown_and_hidden() {
        assert_eq!(slide_offset_px(1.0, 2340), 0);
        assert_eq!(slide_offset_px(0.0, 2340), 2340);
        assert_eq!(slide_offset_px(0.5, 2340), 1170);
        assert!(slide_offset_px(0.25, 2340) > slide_offset_px(0.75, 2340));
    }

    #[test]
    fn slide_damage_small_move_is_not_the_frame() {
        let (rects, px) = slide_damage_px(0, 10, 1080, 400);
        assert!(rects.len() <= 2);
        assert_eq!(px, 2 * 1080 * 10);
        let full = 1080u64 * 2340;
        assert!(px.saturating_mul(10) < full, "{px} не << {full}");
        let (still, zero) = slide_damage_px(10, 10, 1080, 400);
        assert!(still.is_empty());
        assert_eq!(zero, 0);
        let (apart, wide) = slide_damage_px(0, 500, 1080, 400);
        assert!(apart.len() <= 2);
        assert!(wide < full);
    }

    #[test]
    fn spring_at_target_stays_idle() {
        let mut s = Spring::new(10.0);
        assert!(!s.step(0.016));
        assert_eq!(s.x, 10.0);
        assert_eq!(s.v, 0.0);
        assert!(!s.step(0.016));
        assert_eq!(s.x, 10.0);
        assert_eq!(s.v, 0.0);
    }

    #[test]
    fn spring_reaches_then_stays_silent() {
        let mut s = Spring::new(0.0);
        s.set_target(100.0);
        let dt = 1.0 / 60.0;
        let mut settled = false;
        for _ in 0..180 {
            if !s.step(dt) {
                settled = true;
                break;
            }
        }
        assert!(settled, "не осела за 180 кадров");
        for _ in 0..10 {
            assert!(!s.step(dt));
            assert_eq!(s.x, s.target);
            assert_eq!(s.v, 0.0);
        }
    }

    #[test]
    fn tween_done_at_250ms_and_holds() {
        let tw = Tween::new(4.0, 20.0, 0.25);
        assert!(!tw.done(tw.start));
        assert!(!tw.done(tw.start + std::time::Duration::from_millis(249)));
        let end = tw.start + std::time::Duration::from_millis(250);
        assert!(tw.done(end));
        assert_eq!(tw.at(end), tw.to);
        let later = end + std::time::Duration::from_secs(1);
        assert_eq!(tw.at(later), tw.to);
    }

    #[test]
    fn slide_offset_endpoints_repeat() {
        assert_eq!(slide_offset_px(1.0, 2340), 0);
        assert_eq!(slide_offset_px(0.0, 2340), 2340);
        assert_eq!(slide_offset_px(1.0, 2340), 0);
        assert_eq!(slide_offset_px(0.0, 2340), 2340);
    }
}
