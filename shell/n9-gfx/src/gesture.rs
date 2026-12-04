//! Распознаватель жестов (чистая логика, без Wayland — легко тестируется), флинг и прокрутка списка.

use crate::event::Event;
use crate::theme::{LONG_PRESS_MS, TOUCH_SLOP};

#[derive(Clone, Copy, PartialEq, Debug)]
enum St {
    Idle,
    Pressed,
    Dragging,
    LongPressed,
}

#[derive(Clone, Copy)]
struct Sample {
    t: u64,
    x: f32,
    y: f32,
}

pub struct Gesture {
    st: St,
    x0: f32,
    y0: f32,
    lx: f32,
    ly: f32,
    cx: f32,
    cy: f32,
    now0: u64,
    samples: [Sample; 8],
    n: usize,
    pub slop: f32,
    pub long_press_ms: u64,
}

impl Default for Gesture {
    fn default() -> Self {
        Gesture {
            st: St::Idle,
            x0: 0.0,
            y0: 0.0,
            lx: 0.0,
            ly: 0.0,
            cx: 0.0,
            cy: 0.0,
            now0: 0,
            samples: [Sample { t: 0, x: 0.0, y: 0.0 }; 8],
            n: 0,
            slop: TOUCH_SLOP,
            long_press_ms: LONG_PRESS_MS,
        }
    }
}

impl Gesture {
    pub fn new() -> Self {
        Self::default()
    }

    /// Последняя известная позиция пальца.
    pub fn last_pos(&self) -> (f32, f32) {
        (self.cx, self.cy)
    }

    pub fn active(&self) -> bool {
        self.st != St::Idle
    }

    fn push(&mut self, t: u64, x: f32, y: f32) {
        if self.n == 8 {
            self.samples.copy_within(1.., 0);
            self.n = 7;
        }
        self.samples[self.n] = Sample { t, x, y };
        self.n += 1;
    }

    /// t — метка времени события (мс, для скорости), now — текущее монотонное время (мс, для долгого нажатия).
    pub fn down(&mut self, x: f32, y: f32, t: u64, now: u64, out: &mut Vec<Event>) {
        if self.st != St::Idle {
            self.cancel(out);
        }
        self.st = St::Pressed;
        self.x0 = x;
        self.y0 = y;
        self.lx = x;
        self.ly = y;
        self.cx = x;
        self.cy = y;
        self.now0 = now;
        self.n = 0;
        self.push(t, x, y);
        out.push(Event::Down { x, y });
    }

    pub fn motion(&mut self, x: f32, y: f32, t: u64, out: &mut Vec<Event>) {
        if self.st == St::Idle {
            return;
        }
        self.push(t, x, y);
        self.cx = x;
        self.cy = y;
        out.push(Event::Move { x, y });
        if self.st == St::Pressed && ((x - self.x0).powi(2) + (y - self.y0).powi(2)).sqrt() > self.slop {
            self.st = St::Dragging;
            out.push(Event::DragStart { x, y });
        }
        if self.st == St::Dragging {
            out.push(Event::Drag { x, y, dx: x - self.lx, dy: y - self.ly });
            self.lx = x;
            self.ly = y;
        }
    }

    pub fn up(&mut self, x: f32, y: f32, t: u64, out: &mut Vec<Event>) {
        let st = self.st;
        if st == St::Idle {
            return;
        }
        self.push(t, x, y);
        self.st = St::Idle;
        out.push(Event::Up { x, y });
        match st {
            St::Pressed => out.push(Event::Tap { x, y }),
            St::Dragging => {
                let (vx, vy) = self.velocity(t);
                out.push(Event::DragEnd { vx, vy });
            }
            _ => {}
        }
    }

    pub fn cancel(&mut self, out: &mut Vec<Event>) {
        if self.st != St::Idle {
            self.st = St::Idle;
            out.push(Event::Cancel);
        }
    }

    /// Когда опросить poll() в следующий раз (монотонное время, мс).
    pub fn deadline(&self) -> Option<u64> {
        (self.st == St::Pressed).then(|| self.now0 + self.long_press_ms)
    }

    pub fn poll(&mut self, now: u64, out: &mut Vec<Event>) {
        if self.st == St::Pressed && now >= self.now0 + self.long_press_ms {
            self.st = St::LongPressed;
            out.push(Event::LongPress { x: self.lx, y: self.ly });
        }
    }

    /// Скорость по последним ~100 мс движения, dp/с. Если палец стоял перед отпусканием — 0.
    fn velocity(&self, t_up: u64) -> (f32, f32) {
        if self.n < 2 {
            return (0.0, 0.0);
        }
        let last = self.samples[self.n - 1];
        // отсчёт от последнего реального движения: Up-сэмпл не считается остановкой, если совпал по позиции
        let mut first = last;
        for i in (0..self.n - 1).rev() {
            let s = self.samples[i];
            if last.t.saturating_sub(s.t) > 100 {
                break;
            }
            first = s;
        }
        let dt = last.t.saturating_sub(first.t);
        if dt < 8 {
            return (0.0, 0.0);
        }
        // стоял на месте перед отпусканием
        let prev = self.samples[self.n - 2];
        if t_up.saturating_sub(prev.t) > 120 {
            return (0.0, 0.0);
        }
        let dt = dt as f32 / 1000.0;
        ((last.x - first.x) / dt, (last.y - first.y) / dt)
    }
}

/// Инерция прокрутки: экспоненциальное затухание скорости.
#[derive(Clone, Copy, Debug, Default)]
pub struct Fling {
    pub v: f32,
}

impl Fling {
    pub const FRICTION: f32 = 3.2; // 1/с
    pub const MIN_V: f32 = 20.0; // dp/с
    pub const MAX_V: f32 = 9000.0;

    pub fn start(&mut self, v: f32) {
        self.v = if v.abs() < 100.0 { 0.0 } else { v.clamp(-Self::MAX_V, Self::MAX_V) };
    }
    pub fn active(&self) -> bool {
        self.v.abs() >= Self::MIN_V
    }
    pub fn stop(&mut self) {
        self.v = 0.0;
    }
    /// Сдвиг за dt мс (dp); затухание точное для любого dt.
    pub fn step(&mut self, dt_ms: u64) -> f32 {
        let dt = (dt_ms.min(100)) as f32 / 1000.0;
        let k = Self::FRICTION;
        let e = (-k * dt).exp();
        let d = self.v * (1.0 - e) / k;
        self.v *= e;
        if self.v.abs() < Self::MIN_V {
            self.v = 0.0;
        }
        d
    }
}

/// Прокрутка списка: 1:1 за пальцем, резинка за краем, инерция как [`Fling`], пружина к краю.
///
/// Соглашение оси — как у шторки (`Touch::vel`, y вниз > 0) и `Event::Drag`/`DragEnd`:
/// палец вниз увеличивает координату и уменьшает `offset` (контент едет за пальцем).
/// `vel` — скорость самого offset, dp/с (противоположна скорости пальца).
#[derive(Clone, Copy, Debug)]
pub struct Scroll {
    /// dp, 0 = верх содержимого.
    pub offset: f32,
    pub min: f32,
    /// Наибольший offset (длина контента минус высота окна).
    pub max: f32,
    /// dp/с, скорость offset.
    pub vel: f32,
    /// Палец на экране: [`Scroll::step`] не интегрирует, чтобы не спорить с drag.
    held: bool,
}

impl Scroll {
    /// Доля движения за краем, пока палец держит. Не жёсткий clamp.
    pub const RUBBER: f32 = 0.35;
    /// Порог инерции, dp/с. У шторки и ящика срыв около 400–600.
    pub const FLING_MIN: f32 = 500.0;
    /// Частота критически затухающей пружины к краю, 1/с.
    /// За 250 мс остаётся ~1% амплитуды — оседание как у твина шторки (0.25 с).
    pub const SPRING_W: f32 = 26.0;
    /// Предел визуального вылета за край, dp (дальше резинка не тянется).
    const RUBBER_LIMIT: f32 = 640.0;

    /// `max` — нижний предел прокрутки, dp. Отрицательный и NaN становятся 0. `min` = 0.
    pub fn new(max: f32) -> Self {
        let max = if max.is_finite() { max.max(0.0) } else { 0.0 };
        Scroll { offset: 0.0, min: 0.0, max, vel: 0.0, held: false }
    }

    fn limits(&self) -> (f32, f32) {
        let a = if self.min.is_finite() { self.min } else { 0.0 };
        let b = if self.max.is_finite() { self.max } else { 0.0 };
        if a <= b { (a, b) } else { (b, a) }
    }

    fn sanitize(&mut self) {
        let (min, _) = self.limits();
        if !self.offset.is_finite() {
            self.offset = min;
        }
        if !self.vel.is_finite() {
            self.vel = 0.0;
        } else {
            self.vel = self.vel.clamp(-Fling::MAX_V, Fling::MAX_V);
        }
    }

    /// Палец коснулся: инерция и пружина замирают, offset не прыгает.
    pub fn grab(&mut self) {
        self.held = true;
        self.vel = 0.0;
    }

    pub(crate) fn finger_down(&self) -> bool {
        self.held
    }

    /// Инерция или пружина ещё идут (палец не держит).
    pub fn moving(&self) -> bool {
        if self.held || !self.offset.is_finite() || !self.vel.is_finite() {
            return false;
        }
        let (min, max) = self.limits();
        if self.offset < min - 0.05 || self.offset > max + 0.05 {
            return true;
        }
        self.vel.abs() >= Fling::MIN_V
    }

    /// Кусок с прошлого вызова, не путь от начала жеста.
    /// `dy_dp > 0` — палец вниз, offset уменьшается. Внутри диапазона 1:1,
    /// за краем дельта умножается на [`Scroll::RUBBER`].
    pub fn drag(&mut self, dy_dp: f32) {
        self.held = true;
        self.vel = 0.0;
        self.sanitize();
        let (min, max) = self.limits();
        let delta = resist(self.offset, min, max, -dy_dp);
        let next = (self.offset + delta).clamp(min - Self::RUBBER_LIMIT, max + Self::RUBBER_LIMIT);
        if next.is_finite() {
            self.offset = next;
        }
    }

    /// Палец отпущен. `vel_dp_s` — скорость пальца, dp/с, вниз > 0
    /// (`Event::DragEnd::vy`, `Touch::vel` шторки). Offset не меняется.
    pub fn end_drag(&mut self, vel_dp_s: f32) {
        self.held = false;
        self.sanitize();
        let finger = if vel_dp_s.is_finite() { vel_dp_s } else { 0.0 };
        let v = (-finger).clamp(-Fling::MAX_V, Fling::MAX_V);
        let (min, max) = self.limits();
        let outside = self.offset < min || self.offset > max;
        if !outside && v.abs() < Self::FLING_MIN {
            self.vel = 0.0;
        } else {
            self.vel = v;
        }
    }

    /// `dt_ms`. true, пока смещение ещё меняется и нужен следующий кадр.
    /// dt = 0 ничего не сдвигает. dt > 100 мс считается как 100, как у [`Fling::step`].
    #[must_use]
    pub fn step(&mut self, dt_ms: u64) -> bool {
        if self.held {
            return false;
        }
        self.sanitize();
        let (min, max) = self.limits();
        if dt_ms == 0 {
            return self.alive(min, max);
        }
        let dt_ms = dt_ms.min(100);
        let outside = self.offset < min || self.offset > max;
        if outside {
            self.spring(dt_ms, min, max);
        } else if self.vel.abs() >= Fling::MIN_V {
            self.coast(dt_ms, min, max);
        } else {
            self.vel = 0.0;
            return false;
        }
        self.alive(min, max)
    }

    /// Поставить offset сразу и погасить скорость. Значение зажимается в [min, max].
    pub fn jump(&mut self, offset: f32) {
        self.held = false;
        self.vel = 0.0;
        let (min, max) = self.limits();
        self.offset = if offset.is_finite() { offset.clamp(min, max) } else { min };
    }

    /// Экспонента [`Fling`]. Упор в край: за max/min флинг не пролетает.
    fn coast(&mut self, dt_ms: u64, min: f32, max: f32) {
        let mut f = Fling { v: self.vel };
        let d = f.step(dt_ms);
        if !d.is_finite() {
            self.vel = 0.0;
            return;
        }
        let next = self.offset + d;
        if next < min {
            self.offset = min;
            self.vel = 0.0;
        } else if next > max {
            self.offset = max;
            self.vel = 0.0;
        } else {
            self.offset = next;
            self.vel = f.v;
        }
    }

    /// x(t) = (x0 + (v0 + ω x0) t) e^{−ω t} — критическое затухание к ближайшей границе.
    fn spring(&mut self, dt_ms: u64, min: f32, max: f32) {
        let target = if self.offset < min { min } else { max };
        let x0 = self.offset - target;
        let v0 = self.vel;
        let dt = dt_ms as f32 / 1000.0;
        let w = Self::SPRING_W;
        let e = (-w * dt).exp();
        if !e.is_finite() {
            self.offset = target;
            self.vel = 0.0;
            return;
        }
        let b = v0 + w * x0;
        let x = (x0 + b * dt) * e;
        let v = (v0 - w * b * dt) * e;
        if !x.is_finite() || !v.is_finite() {
            self.offset = target;
            self.vel = 0.0;
            return;
        }
        let next = target + x;
        // Внутрь диапазона не проскакиваем: остаток скорости гасим на границе.
        let crossed = (x0 < 0.0 && next >= target) || (x0 > 0.0 && next <= target);
        if crossed {
            self.offset = target;
            self.vel = 0.0;
        } else {
            self.offset = next;
            self.vel = v.clamp(-Fling::MAX_V, Fling::MAX_V);
        }
    }

    fn alive(&mut self, min: f32, max: f32) -> bool {
        if !self.offset.is_finite() || !self.vel.is_finite() {
            self.offset = min;
            self.vel = 0.0;
            return false;
        }
        if self.offset < min || self.offset > max {
            let target = if self.offset < min { min } else { max };
            let x = self.offset - target;
            if x.abs() <= 0.5 && self.vel.abs() < 80.0 {
                self.offset = target;
                self.vel = 0.0;
                return false;
            }
            return true;
        }
        if self.vel.abs() < Fling::MIN_V {
            self.vel = 0.0;
            return false;
        }
        true
    }
}

/// Резинка с постоянным коэффициентом. Дельта — приращение offset, не пальца.
fn resist(mut pos: f32, min: f32, max: f32, mut delta: f32) -> f32 {
    let k = Scroll::RUBBER;
    if !delta.is_finite() || !pos.is_finite() || delta.abs() <= 1e-6 || k <= 0.0 {
        return 0.0;
    }
    let mut applied = 0.0;
    for _ in 0..3 {
        if delta.abs() <= 1e-6 {
            break;
        }
        if pos < min {
            if delta < 0.0 {
                applied += delta * k;
                break;
            }
            let gap = min - pos;
            let reach = gap / k;
            if delta < reach {
                applied += delta * k;
                break;
            }
            applied += gap;
            delta -= reach;
            pos = min;
            continue;
        }
        if pos > max {
            if delta > 0.0 {
                applied += delta * k;
                break;
            }
            let gap = pos - max;
            let reach = gap / k;
            if -delta < reach {
                applied += delta * k;
                break;
            }
            applied -= gap;
            delta += reach;
            pos = max;
            continue;
        }
        let next = pos + delta;
        if next < min {
            let inside = min - pos;
            let rest = delta - inside;
            applied += inside + rest * k;
        } else if next > max {
            let inside = max - pos;
            let rest = delta - inside;
            applied += inside + rest * k;
        } else {
            applied += delta;
        }
        break;
    }
    if applied.is_finite() { applied } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(f: impl FnOnce(&mut Gesture, &mut Vec<Event>)) -> Vec<Event> {
        let mut g = Gesture::new();
        let mut out = Vec::new();
        f(&mut g, &mut out);
        out
    }

    #[test]
    fn tap() {
        let o = run(|g, o| {
            g.down(10.0, 10.0, 0, 0, o);
            g.motion(12.0, 11.0, 20, o);
            g.up(12.0, 11.0, 50, o);
        });
        assert!(matches!(o.last(), Some(Event::Tap { .. })));
        assert!(!o.iter().any(|e| matches!(e, Event::DragStart { .. } | Event::Drag { .. })));
    }

    #[test]
    fn drag_and_fling_velocity() {
        let o = run(|g, o| {
            g.down(100.0, 500.0, 0, 0, o);
            for i in 1..=10 {
                g.motion(100.0, 500.0 - 10.0 * i as f32, i * 10, o);
            }
            g.up(100.0, 400.0, 105, o);
        });
        assert!(o.iter().any(|e| matches!(e, Event::DragStart { .. })));
        assert!(!o.iter().any(|e| matches!(e, Event::Tap { .. })));
        let Some(Event::DragEnd { vx, vy }) = o.last().cloned() else { panic!("{o:?}") };
        assert!(vx.abs() < 1.0);
        assert!((vy + 1000.0).abs() < 120.0, "vy={vy}");
        // сумма Drag.dy = полное смещение, без потери порога
        let sum: f32 = o.iter().filter_map(|e| if let Event::Drag { dy, .. } = e { Some(*dy) } else { None }).sum();
        assert!((sum + 100.0).abs() < 0.01, "sum={sum}");
    }

    #[test]
    fn stop_before_release_gives_zero_velocity() {
        let o = run(|g, o| {
            g.down(0.0, 0.0, 0, 0, o);
            g.motion(0.0, -50.0, 20, o);
            g.motion(0.0, -100.0, 40, o);
            g.up(0.0, -100.0, 400, o);
        });
        assert_eq!(o.last(), Some(&Event::DragEnd { vx: 0.0, vy: 0.0 }));
    }

    #[test]
    fn long_press() {
        let mut g = Gesture::new();
        let mut o = Vec::new();
        g.down(5.0, 5.0, 0, 1000, &mut o);
        assert_eq!(g.deadline(), Some(1400));
        g.poll(1300, &mut o);
        assert_eq!(o.len(), 1);
        g.poll(1400, &mut o);
        assert!(matches!(o.last(), Some(Event::LongPress { .. })));
        o.clear();
        g.up(5.0, 5.0, 1500, &mut o);
        assert!(!o.iter().any(|e| matches!(e, Event::Tap { .. })));
        assert_eq!(g.deadline(), None);
    }

    #[test]
    fn long_press_cancelled_by_drag() {
        let mut g = Gesture::new();
        let mut o = Vec::new();
        g.down(5.0, 5.0, 0, 0, &mut o);
        g.motion(5.0, 40.0, 10, &mut o);
        assert_eq!(g.deadline(), None);
        g.poll(10_000, &mut o);
        assert!(!o.iter().any(|e| matches!(e, Event::LongPress { .. })));
    }

    #[test]
    fn cancel_resets() {
        let o = run(|g, o| {
            g.down(1.0, 1.0, 0, 0, o);
            g.cancel(o);
            g.up(1.0, 1.0, 10, o);
        });
        assert_eq!(o.last(), Some(&Event::Cancel));
    }

    #[test]
    fn fling_decays_and_distance() {
        let mut f = Fling::default();
        f.start(2000.0);
        let mut total = 0.0;
        let mut n = 0;
        while f.active() && n < 1000 {
            total += f.step(16);
            n += 1;
        }
        // теоретически v/k = 625 dp (минус остаток), шаг не влияет на результат
        assert!((total - 2000.0 / Fling::FRICTION).abs() < 10.0, "total={total}");
        assert!(n < 200);
        let mut f2 = Fling::default();
        f2.start(2000.0);
        let one = f2.step(64);
        let mut f3 = Fling::default();
        f3.start(2000.0);
        let four: f32 = (0..4).map(|_| f3.step(16)).sum();
        assert!((one - four).abs() < 0.01);
        let mut slow = Fling::default();
        slow.start(50.0);
        assert!(!slow.active());
    }

    #[test]
    fn scroll_drag_is_one_to_one_inside() {
        let mut s = Scroll::new(800.0);
        s.jump(200.0);
        let mut expect = 200.0;
        for dy in [12.0_f32, -4.0, -30.0, 7.5] {
            s.drag(dy);
            expect -= dy;
            assert!((s.offset - expect).abs() < 0.001, "off={} expect={expect}", s.offset);
        }
        let before = s.offset;
        s.end_drag(0.0);
        assert!((s.offset - before).abs() < 1e-5, "отпускание не должно прыгать");
        assert!(!s.moving());
        assert!(!s.step(16));
    }

    #[test]
    fn scroll_rubber_on_the_way_past_edge() {
        let mut s = Scroll::new(100.0);
        s.jump(90.0);
        // 10 dp внутри + 30 dp × 0.35 резинки
        s.drag(-40.0);
        assert!((s.offset - 110.5).abs() < 0.05, "off={}", s.offset);
        let held = s.offset;
        assert!(!s.step(16), "пока палец держит, шаг не едет");
        assert!((s.offset - held).abs() < 1e-4);
    }

    #[test]
    fn scroll_released_rubber_returns_to_edge() {
        let mut top = Scroll::new(500.0);
        top.drag(100.0); // с нуля вниз: offset = -35
        assert!(top.offset < -1.0, "off={}", top.offset);
        let start = top.offset;
        top.end_drag(0.0);
        assert!((top.offset - start).abs() < 1e-5);
        let mut prev = top.offset;
        let mut n = 0;
        while top.step(16) && n < 40 {
            assert!(top.offset.is_finite() && top.vel.is_finite());
            assert!(top.offset + 0.02 >= prev, "отскок {prev} -> {}", top.offset);
            prev = top.offset;
            n += 1;
        }
        assert!(!top.moving());
        assert!(top.offset.abs() < 0.5, "к нулю, off={}", top.offset);
        assert!(n > 8 && n < 28, "оседание ~250 мс, кадров={n}");

        let mut bot = Scroll::new(200.0);
        bot.jump(200.0);
        bot.drag(-80.0);
        assert!(bot.offset > 200.0, "off={}", bot.offset);
        bot.end_drag(0.0);
        let mut m = 0;
        while bot.step(16) && m < 40 {
            assert!(bot.offset.is_finite());
            m += 1;
        }
        assert!((bot.offset - 200.0).abs() < 0.5, "к max, off={}", bot.offset);
        assert!(m > 8 && m < 28, "кадров={m}");
    }

    #[test]
    fn scroll_fling_matches_fling_and_stops_at_max() {
        let mut s = Scroll::new(5000.0);
        s.jump(100.0);
        s.end_drag(-1500.0); // палец вверх → offset растёт
        assert!(s.vel > 0.0, "vel={}", s.vel);
        let mut f = Fling { v: s.vel };
        let d = f.step(16);
        let o0 = s.offset;
        assert!(s.step(16));
        assert!((s.offset - (o0 + d)).abs() < 0.02, "off={} fling={}", s.offset, o0 + d);
        assert!((s.vel - f.v).abs() < 0.02, "vel={} fling={}", s.vel, f.v);

        let mut far = Scroll::new(5000.0);
        far.end_drag(-2000.0);
        let mut n = 0;
        let mut prev = 0.0;
        while far.step(16) && n < 1000 {
            assert!(far.offset <= 5000.0 + 0.01);
            assert!(far.offset + 0.05 >= prev);
            prev = far.offset;
            n += 1;
        }
        assert!(n > 20 && n < 400, "n={n}");
        let theory = 2000.0 / Fling::FRICTION;
        assert!((far.offset - theory).abs() < 12.0, "off={} theory={theory}", far.offset);

        // ниже порога шторки инерции нет
        let mut slow = Scroll::new(400.0);
        slow.jump(40.0);
        slow.end_drag(-499.0);
        assert!(!slow.moving());
        assert!((slow.offset - 40.0).abs() < 1e-3);

        // упор в max: вылет не больше резинки одного кадра
        let mut wall = Scroll::new(300.0);
        wall.jump(280.0);
        wall.end_drag(-4000.0);
        let allow = Scroll::RUBBER * (4000.0 * 0.016) + 1.0;
        let mut peak = wall.offset;
        let mut k = 0;
        loop {
            let live = wall.step(16);
            peak = peak.max(wall.offset);
            assert!(wall.offset.is_finite() && wall.vel.is_finite());
            k += 1;
            if !live || k > 500 {
                break;
            }
        }
        assert!(k < 500, "не затух");
        assert!(peak <= 300.0 + allow, "peak={peak} allow={}", 300.0 + allow);
        assert!((wall.offset - 300.0).abs() < 0.6, "off={}", wall.offset);
        assert!(!wall.moving());
    }

    #[test]
    fn scroll_step_stable_at_zero_and_long_dt() {
        let mut s = Scroll::new(500.0);
        s.jump(10.0);
        s.end_drag(-800.0);
        let o = s.offset;
        let v = s.vel;
        assert!(s.step(0));
        assert!((s.offset - o).abs() < 1e-5);
        assert!((s.vel - v).abs() < 1e-4);

        let mut coast = Scroll::new(5000.0);
        coast.end_drag(-2000.0);
        for _ in 0..40 {
            let _ = coast.step(100);
            assert!(coast.offset.is_finite() && coast.vel.is_finite());
            assert!(coast.offset > -1.0 && coast.offset < 5000.0 + 1.0);
        }

        let mut bad = Scroll::new(10.0);
        bad.offset = f32::NAN;
        bad.vel = f32::INFINITY;
        let _ = bad.step(0);
        let _ = bad.step(16);
        let _ = bad.step(100);
        assert!(bad.offset.is_finite() && bad.vel.is_finite());
        assert!(bad.offset.abs() < 1.0e5);
        assert!(bad.vel.abs() <= Fling::MAX_V + 1.0);
        bad.drag(f32::NAN);
        assert!(bad.offset.is_finite());

        let mut rub = Scroll::new(0.0);
        rub.drag(100.0);
        assert!(rub.offset < -1.0);
        rub.end_drag(0.0);
        let o0 = rub.offset;
        assert!(rub.step(0));
        assert!((rub.offset - o0).abs() < 1e-4);
        let _ = rub.step(100);
        assert!(rub.offset.is_finite() && rub.offset > o0);
        let _ = rub.step(100);
        let _ = rub.step(100);
        assert!(rub.offset.abs() < 0.5, "off={}", rub.offset);
    }
}
