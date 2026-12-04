//! «Задачи» (Recents) как режим композитора: чистая модель без smithay.
//!
//! Почему в композиторе, а не слоем оболочки: карточка здесь — это само окно
//! (его живая текстура), сжатое матрицей при отрисовке. Нет снимков, нет
//! «сначала значок, потом миниатюра», нет второй поверхности поверх окна,
//! которая появляется с задержкой первого кадра. Жест вверх непрерывно
//! переходит в задачи, касание карточки — непрерывно обратно в то же окно:
//! в любой момент на экране одна и та же текстура, меняется только матрица.
//!
//! Модель: лента карточек (свежие справа, старые слева, как в Android),
//! пружины `t` (0 = окно на весь экран, 1 = карточки), `scroll` (в индексах
//! ленты), `yoff` (сдвиг ленты по вертикали, dp), `home` (0..1 уход домой).
//! Палец во время жеста задаёт пружины напрямую; при отпускании решение
//! ([`decide`]) по позиции и скорости, скорость пальца переходит в пружины.
//! Окна никогда не прячутся во время перехода: эффекты (свернуть, поднять,
//! закрыть) — только явные, из [`Effect`].

/// Ширина карточки от ширины экрана.
pub const CARD_FRAC: f64 = 0.62;
/// Промежуток между карточками в задачах, dp.
pub const CARD_GAP: f64 = 20.0;
/// Промежуток между окнами на весь экран (быстрое переключение), dp.
pub const APP_GAP: f64 = 24.0;
/// Верх карточки в задачах, dp от верха экрана.
pub const CARD_TOP: f64 = 104.0;
/// Подпись над карточкой.
pub const LABEL_H: f64 = 40.0;
pub const PILL_W: f64 = 156.0;
pub const PILL_H: f64 = 44.0;
/// От низа карточки до кнопки «Закрыть все».
pub const PILL_GAP: f64 = 28.0;
/// Подъём пальца (доля высоты экрана), при котором окно уже карточка (t = 1).
pub const DRAG_FULL_FRAC: f64 = 0.3;
/// Радиус скругления карточки при t = 1, dp.
pub const CARD_RADIUS: f64 = 16.0;
/// Нижняя кромка жеста «Домой» внутри задач, dp.
pub const EDGE_BOTTOM: f64 = 28.0;
pub const EDGE_SIDE: f64 = 20.0;
/// Сдвиг, после которого касание — не тап, dp (Android touch slop).
/// Насколько сжимается карточка при полном смахе вверх (доля масштаба).
pub const DISMISS_SHRINK: f64 = 0.1;
pub const SLOP: f64 = 8.0;

/// Пороги решения при отпускании (те же смыслы, что у прежнего жеста nav).
pub const HOME_LIFT: f64 = 48.0;
pub const HOME_FLING_MIN: f64 = 20.0;
pub const HOME_FLING_SPEED: f64 = 450.0;
pub const RECENTS_LIFT: f64 = 80.0;
pub const RECENTS_MAX_FRAC: f64 = 0.6;
pub const RELEASE_SLOW: f64 = 80.0;
/// Бросок вниз, dp/с: вернуться в приложение.
pub const DOWN_FLING: f64 = 350.0;
/// Сколько секунд держится порядок ленты после быстрого переключения
/// (Android: можно вернуться свайпом обратно к только что покинутому).
pub const QUICK_HOLD_S: f64 = 4.0;
/// Смах карточки: доля её высоты или скорость вверх, dp/с.
pub const DISMISS_FRAC: f64 = 0.2;
pub const DISMISS_SPEED: f64 = 800.0;

/// Жёсткость пружин, 1/с. Критическое затухание: 22 ≈ 0.3 с до покоя.
const W_MAIN: f64 = 22.0;
const W_SLOT: f64 = 20.0;
const W_BACK: f64 = 30.0;

/// Время для скорости пальца, с.
const VEL_WINDOW: f64 = 0.1;
const VEL_STALE: f64 = 0.08;
/// Тап: не дольше, с.
const TAP_MAX_S: f64 = 0.5;

/// Экран и зона приложений (dp). Окно на весь экран занимает зону.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geo {
    pub w: f64,
    pub h: f64,
    pub zx: f64,
    pub zy: f64,
    pub zw: f64,
    pub zh: f64,
}

impl Geo {
    pub fn new(w: f64, h: f64, zx: f64, zy: f64, zw: f64, zh: f64) -> Self {
        Self {
            w: w.max(1.0),
            h: h.max(1.0),
            zx,
            zy,
            zw: zw.max(1.0),
            zh: zh.max(1.0),
        }
    }
    pub fn zcx(&self) -> f64 {
        self.zx + self.zw / 2.0
    }
    pub fn zcy(&self) -> f64 {
        self.zy + self.zh / 2.0
    }
    pub fn zbottom(&self) -> f64 {
        self.zy + self.zh
    }
    /// Масштаб карточки: ширина CARD_FRAC экрана, но вместе с подписью и
    /// кнопкой «Закрыть все» карточка обязана поместиться по высоте.
    pub fn s_card(&self) -> f64 {
        let by_w = self.w * CARD_FRAC / self.zw;
        let room = self.h - CARD_TOP - PILL_GAP - PILL_H - 24.0;
        let by_h = room / self.zh;
        by_w.min(by_h).clamp(0.2, 1.0)
    }
    pub fn card_cy(&self) -> f64 {
        CARD_TOP + self.s_card() * self.zh / 2.0
    }
    pub fn scale(&self, t: f64) -> f64 {
        lerp(1.0, self.s_card(), t)
    }
    /// Шаг ленты: окна на весь экран с APP_GAP, карточки с CARD_GAP.
    pub fn pitch(&self, t: f64) -> f64 {
        lerp(self.zw + APP_GAP, self.s_card() * self.zw + CARD_GAP, t.clamp(0.0, 1.0))
    }
    fn drag_full(&self) -> f64 {
        (self.h * DRAG_FULL_FRAC).max(1.0)
    }
}

pub fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// Тень карточки: появляется во второй половине перехода (у окна на весь
/// экран тени нет), гаснет вместе с карточкой и при смахе.
pub fn shadow_strength(t: f64, alpha: f32, dismiss: f64) -> f32 {
    let ramp = ((t - 0.5) / 0.5).clamp(0.0, 1.0);
    (ramp * f64::from(alpha) * (1.0 - 0.5 * dismiss.clamp(0.0, 1.0))) as f32
}

fn smoothstep(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Критически затухающая пружина с аналитическим шагом (не зависит от dt).
#[derive(Clone, Copy, Debug)]
pub struct Sp {
    pub x: f64,
    pub v: f64,
    pub target: f64,
    pub w: f64,
    /// Покой: |x − target| < eps и |v| < 40·eps.
    pub eps: f64,
}

impl Sp {
    pub fn new(x: f64, w: f64, eps: f64) -> Self {
        Self {
            x,
            v: 0.0,
            target: x,
            w,
            eps,
        }
    }
    /// Палец держит значение: без скорости, цель = значение.
    pub fn hold(&mut self, x: f64) {
        self.x = x;
        self.v = 0.0;
        self.target = x;
    }
    pub fn at_rest(&self) -> bool {
        (self.x - self.target).abs() < self.eps && self.v.abs() < self.eps * 40.0
    }
    /// true, пока движется.
    pub fn step(&mut self, dt: f64) -> bool {
        if self.at_rest() || !self.x.is_finite() || !self.v.is_finite() {
            self.x = self.target;
            self.v = 0.0;
            return false;
        }
        if dt <= 0.0 {
            return true;
        }
        let y0 = self.x - self.target;
        let b = self.v + self.w * y0;
        let e = (-self.w * dt).exp();
        let y = (y0 + b * dt) * e;
        self.v = (b - self.w * (y0 + b * dt)) * e;
        self.x = self.target + y;
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Closed,
    /// Палец ведёт окно от нижнего края.
    Drag,
    /// Карточки на экране (пружины могут ещё двигаться).
    Open,
    /// Карточка растёт обратно в окно.
    ToApp,
    /// Уход на домашний экран.
    ToHome,
}

/// Что сделать с окнами. Модель никогда не прячет и не сворачивает окна сама.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Поднять и развернуть окно, без анимации открытия (карточка уже им стала).
    Activate(u64),
    /// Свернуть всё без анимации (уход домой рисует модель).
    MinimizeAll,
    /// xdg close.
    Close(u64),
    /// `org.n9.Shell1.Home`: оболочка закрывает свои слои.
    HomeBus,
    /// Переход закончен, режим закрыт.
    Finished,
}

/// Решение при отпускании жеста от нижнего края.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Release {
    App(usize),
    Recents,
    Home,
}

/// Поза карточки: центр, масштаб окна, прозрачности (dp).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CardPose {
    pub id: u64,
    pub cx: f64,
    pub cy: f64,
    pub s: f64,
    pub alpha: f32,
    pub label_alpha: f32,
    pub radius: f64,
    /// Сила тени под карточкой, 0..1 (растёт с переходом в задачи).
    pub shadow: f32,
}

impl CardPose {
    /// Прямоугольник карточки (x, y, w, h).
    pub fn rect(&self, geo: &Geo) -> (f64, f64, f64, f64) {
        let w = geo.zw * self.s;
        let h = geo.zh * self.s;
        (self.cx - w / 2.0, self.cy - h / 2.0, w, h)
    }
}

#[derive(Clone, Copy, Debug)]
struct Card {
    id: u64,
    /// Смах вверх, dp (отрицательный — вверх).
    dy: Sp,
    /// Сдвиг в индексах после удаления соседа; пружина к 0.
    slot: Sp,
    dying: bool,
}

impl Card {
    fn new(id: u64) -> Self {
        Self {
            id,
            dy: Sp::new(0.0, W_BACK, 0.05),
            slot: Sp::new(0.0, W_SLOT, 0.0005),
            dying: false,
        }
    }
}

/// Скорость пальца по последним точкам.
#[derive(Clone, Copy, Debug)]
struct Tracker {
    pts: [(f64, f64, f64); 8],
    n: usize,
}

impl Tracker {
    fn new(now: f64, x: f64, y: f64) -> Self {
        let mut pts = [(0.0, 0.0, 0.0); 8];
        pts[0] = (now, x, y);
        Self { pts, n: 1 }
    }
    fn push(&mut self, now: f64, x: f64, y: f64) {
        if self.n == self.pts.len() {
            self.pts.copy_within(1.., 0);
            self.n -= 1;
        }
        self.pts[self.n] = (now, x, y);
        self.n += 1;
    }
    fn velocity(&self, now: f64) -> (f64, f64) {
        let last = self.pts[self.n - 1];
        if now - last.0 >= VEL_STALE {
            return (0.0, 0.0);
        }
        let Some(base) = self.pts[..self.n - 1]
            .iter()
            .find(|p| last.0 - p.0 <= VEL_WINDOW)
            .copied()
        else {
            return (0.0, 0.0);
        };
        let dt = last.0 - base.0;
        if dt < 0.01 {
            return (0.0, 0.0);
        }
        ((last.1 - base.1) / dt, (last.2 - base.2) / dt)
    }
}

#[derive(Clone, Copy, Debug)]
struct DragState {
    x0: f64,
    y0: f64,
    x: f64,
    y: f64,
    base: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum TouchMode {
    Pending,
    Scroll,
    Dismiss(usize),
    EdgeHome,
    EdgeBack,
    Ignore,
}

#[derive(Clone, Copy, Debug)]
struct OpenTouch {
    slot: i32,
    x0: f64,
    y0: f64,
    t0: f64,
    x: f64,
    y: f64,
    base: f64,
    mode: TouchMode,
    on_card: Option<usize>,
    on_pill: bool,
    tracker: Tracker,
}

/// Режим «Задачи».
#[derive(Clone, Debug)]
pub struct Overview {
    phase: Phase,
    geo: Geo,
    cards: Vec<Card>,
    t: Sp,
    scroll: Sp,
    yoff: Sp,
    home: Sp,
    /// Появление поверх домашнего экрана (без окна, Alt+Tab с дома).
    fade: Sp,
    /// Открыто с домашнего экрана: «назад» = домой, не в окно.
    from_home: bool,
    target: Option<u64>,
    drag: Option<DragState>,
    touch: Option<OpenTouch>,
    /// Порядок ленты после быстрого переключения и до какого момента он держится.
    quick: Option<(f64, Vec<u64>)>,
    pill_pressed: bool,
    effects: Vec<Effect>,
}

impl Default for Overview {
    fn default() -> Self {
        Self::new()
    }
}

impl Overview {
    pub fn new() -> Self {
        Self {
            phase: Phase::Closed,
            geo: Geo::new(393.0, 816.0, 0.0, 30.0, 393.0, 766.0),
            cards: Vec::new(),
            t: Sp::new(0.0, W_MAIN, 0.0005),
            scroll: Sp::new(0.0, W_MAIN, 0.0005),
            yoff: Sp::new(0.0, W_MAIN, 0.05),
            home: Sp::new(0.0, W_MAIN, 0.0005),
            fade: Sp::new(1.0, W_MAIN, 0.0005),
            from_home: false,
            target: None,
            drag: None,
            touch: None,
            quick: None,
            pill_pressed: false,
            effects: Vec::new(),
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn is_active(&self) -> bool {
        self.phase != Phase::Closed
    }
    pub fn geo(&self) -> Geo {
        self.geo
    }
    pub fn set_geo(&mut self, geo: Geo) {
        self.geo = geo;
    }
    pub fn ids(&self) -> Vec<u64> {
        self.cards.iter().map(|card| card.id).collect()
    }
    pub fn take_effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.effects)
    }
    #[allow(dead_code)] // тесты и отладка
    pub fn t(&self) -> f64 {
        self.t.x
    }
    #[allow(dead_code)]
    pub fn scroll(&self) -> f64 {
        self.scroll.x
    }

    /// Пружины ещё двигаются: нужен таймер кадров. Палец ведёт без таймера.
    pub fn animating(&self) -> bool {
        match self.phase {
            Phase::Closed => false,
            Phase::ToApp | Phase::ToHome => true,
            Phase::Drag => false,
            Phase::Open => {
                !(self.t.at_rest()
                    && self.scroll.at_rest()
                    && self.yoff.at_rest()
                    && self.fade.at_rest()
                    && self.cards.iter().all(|c| c.dy.at_rest() && c.slot.at_rest() && !c.dying))
            }
        }
    }

    /// Сбросить без эффектов (новое окно, блокировка). Окна остаются как были.
    pub fn abort(&mut self) {
        self.phase = Phase::Closed;
        self.cards.clear();
        self.drag = None;
        self.touch = None;
        self.target = None;
        self.pill_pressed = false;
    }

    fn reset_springs(&mut self, t: f64, scroll: f64) {
        self.t.hold(t);
        self.scroll.hold(scroll);
        self.yoff.hold(0.0);
        self.home.hold(0.0);
        self.fade.hold(1.0);
        self.target = None;
        self.pill_pressed = false;
        self.touch = None;
        self.drag = None;
    }

    /// Порядок ленты: обычный (свежие первыми) или удержанный после быстрого
    /// переключения, если набор окон тот же. Возвращает (лента, индекс верхнего).
    fn strip_for(&mut self, ids: &[u64], now: f64) -> (Vec<u64>, usize) {
        if let Some((until, order)) = &self.quick {
            let same = order.len() == ids.len() && ids.iter().all(|id| order.contains(id));
            if now <= *until && same && !ids.is_empty() {
                let base = order.iter().position(|id| *id == ids[0]).unwrap_or(0);
                return (order.clone(), base);
            }
        }
        self.quick = None;
        (ids.to_vec(), 0)
    }

    /// Начало жеста от нижнего края поверх окна. `ids` — окна, свежие первыми.
    pub fn begin_drag(&mut self, geo: Geo, ids: &[u64], x0: f64, y0: f64, now: f64) -> bool {
        if self.phase != Phase::Closed || ids.is_empty() {
            return false;
        }
        self.geo = geo;
        let (order, base) = self.strip_for(ids, now);
        self.cards = order.into_iter().map(Card::new).collect();
        self.reset_springs(0.0, base as f64);
        self.from_home = false;
        self.phase = Phase::Drag;
        self.drag = Some(DragState {
            x0,
            y0,
            x: x0,
            y: y0,
            base: base as f64,
        });
        true
    }

    /// Сдвиг ленты, при котором низ ведомой карточки идёт за пальцем.
    fn yoff_for(&self, lift: f64) -> f64 {
        let geo = &self.geo;
        let t = self.t_for(lift);
        let bottom = lerp(geo.zcy(), geo.card_cy(), t) + geo.scale(t) * geo.zh / 2.0;
        (geo.zbottom() - lift) - bottom
    }

    fn t_for(&self, lift: f64) -> f64 {
        let raw = lift.max(0.0) / self.geo.drag_full();
        if raw <= 1.0 {
            raw
        } else {
            1.0 + (raw - 1.0) * 0.15
        }
        .min(1.25)
    }

    fn scroll_for(&self, base: f64, dx: f64, t: f64) -> f64 {
        rubber(base + dx / self.geo.pitch(t), self.cards.len())
    }

    pub fn drag_move(&mut self, x: f64, y: f64) {
        if self.phase != Phase::Drag {
            return;
        }
        let Some(mut drag) = self.drag else {
            return;
        };
        drag.x = x;
        drag.y = y;
        self.drag = Some(drag);
        let lift = (drag.y0 - y).max(0.0);
        let t = self.t_for(lift);
        self.t.hold(t);
        self.yoff.hold(self.yoff_for(lift));
        self.scroll.hold(self.scroll_for(drag.base, x - drag.x0, t));
    }

    /// Отпускание: решение и перенос скорости пальца в пружины.
    pub fn drag_release(&mut self, vx: f64, vy: f64, paused: bool, now: f64) -> Release {
        let Some(drag) = self.drag.take() else {
            return Release::App(0);
        };
        if self.phase != Phase::Drag {
            return Release::App(0);
        }
        let lift = (drag.y0 - drag.y).max(0.0);
        let dx = drag.x - drag.x0;
        let n = self.cards.len();
        let t = self.t.x;
        let pitch = self.geo.pitch(t);
        let decision = decide(lift, dx, vx, vy, paused, self.geo.h, self.scroll.x, n, pitch);
        // Скорости в единицах пружин.
        let dt_dlift = 1.0 / self.geo.drag_full();
        let t_v = if lift < self.geo.drag_full() { -vy * dt_dlift } else { 0.0 };
        let dl = 1.0;
        let dyoff = (self.yoff_for(lift + dl) - self.yoff_for(lift)) / dl;
        self.t.v = t_v;
        self.yoff.v = dyoff * -vy;
        self.scroll.v = vx / pitch;
        match decision {
            Release::App(idx) => {
                if idx != drag.base.round() as usize {
                    self.quick = Some((now + QUICK_HOLD_S, self.ids()));
                }
                self.go_app(idx);
            }
            Release::Recents => {
                self.phase = Phase::Open;
                self.t.target = 1.0;
                self.yoff.target = 0.0;
                self.scroll.target = (self.scroll.x.round()).clamp(0.0, n.saturating_sub(1) as f64);
            }
            Release::Home => self.go_home(-vy),
        }
        decision
    }

    /// Жест отменён (второй палец, блокировка): обратно в исходное окно.
    pub fn drag_cancel(&mut self) {
        if self.phase != Phase::Drag {
            return;
        }
        let base = self.drag.take().map(|d| d.base).unwrap_or(0.0);
        self.go_app(base.round() as usize);
    }

    fn go_app(&mut self, idx: usize) {
        let Some(card) = self.cards.get(idx) else {
            self.go_home(0.0);
            return;
        };
        self.target = Some(card.id);
        self.phase = Phase::ToApp;
        self.t.target = 0.0;
        self.yoff.target = 0.0;
        self.scroll.target = idx as f64;
        self.fade.target = 1.0;
        for card in &mut self.cards {
            card.dy.target = 0.0;
        }
        self.touch = None;
    }

    /// `up_speed` — скорость вверх, dp/с: окно продолжает лететь.
    fn go_home(&mut self, up_speed: f64) {
        self.phase = Phase::ToHome;
        self.home.target = 1.0;
        self.home.v = (up_speed / self.geo.h * 2.0).max(0.0);
        // Окно продолжает движение вверх, сколько позволит пружина.
        self.yoff.target = self.yoff.x - 60.0;
        self.scroll.target = self.scroll.x.round().clamp(0.0, self.cards.len().saturating_sub(1) as f64);
        self.touch = None;
        self.target = None;
        self.effects.push(Effect::MinimizeAll);
        self.effects.push(Effect::HomeBus);
    }

    /// Открыть задачи кнопкой/Alt+Tab. `app_visible` — сейчас видно окно (ids[0]).
    pub fn open(&mut self, geo: Geo, ids: &[u64], app_visible: bool, now: f64) {
        match self.phase {
            Phase::Closed => {}
            Phase::Open | Phase::Drag => return,
            Phase::ToApp | Phase::ToHome => self.finish_now(),
        }
        self.geo = geo;
        let (order, base) = self.strip_for(ids, now);
        self.cards = order.into_iter().map(Card::new).collect();
        self.reset_springs(if app_visible { 0.0 } else { 1.0 }, base as f64);
        self.from_home = !app_visible || self.cards.is_empty();
        self.phase = Phase::Open;
        self.t.target = 1.0;
        if self.from_home {
            self.fade.hold(0.0);
            self.fade.target = 1.0;
        }
        let last = self.cards.len().saturating_sub(1) as f64;
        self.scroll.target = self.scroll.x.clamp(0.0, last);
    }

    /// Закрыть кнопкой/Alt+Tab/Escape/«Назад»: в окно, а если открыто с дома — домой.
    pub fn close(&mut self) {
        if self.phase != Phase::Open {
            return;
        }
        if self.from_home || self.cards.is_empty() {
            self.go_home(0.0);
        } else {
            let idx = self.scroll.target.round().max(0.0) as usize;
            self.go_app(idx.min(self.cards.len() - 1));
        }
    }

    /// Мгновенно довести переход (касание во время анимации). Эффекты — как при обычном конце.
    pub fn finish_now(&mut self) {
        match self.phase {
            Phase::ToApp | Phase::ToHome => {
                for sp in [&mut self.t, &mut self.scroll, &mut self.yoff, &mut self.home, &mut self.fade] {
                    sp.hold(sp.target);
                }
                self.tick(0.0);
            }
            _ => {}
        }
    }

    /// Окно исчезло: убрать карточку, соседи съезжают пружиной.
    pub fn window_gone(&mut self, id: u64) {
        let Some(idx) = self.cards.iter().position(|card| card.id == id) else {
            return;
        };
        self.remove_card(idx);
        match self.phase {
            Phase::Drag if self.cards.is_empty() => self.abort(),
            Phase::ToApp if self.target == Some(id) => self.go_home(0.0),
            Phase::Open if self.cards.is_empty() && !self.from_home => self.go_home(0.0),
            _ => {}
        }
    }

    fn remove_card(&mut self, idx: usize) {
        self.cards.remove(idx);
        for card in self.cards.iter_mut().skip(idx) {
            card.slot.x += 1.0;
            card.slot.target = 0.0;
        }
        if let Some(drag) = &mut self.drag {
            if (idx as f64) < drag.base {
                drag.base -= 1.0;
            }
        }
        let last = self.cards.len().saturating_sub(1) as f64;
        if self.scroll.target > last {
            self.scroll.target = last;
        }
        if let Some(touch) = &mut self.touch {
            if let TouchMode::Dismiss(i) = touch.mode {
                if i == idx {
                    touch.mode = TouchMode::Ignore;
                } else if i > idx {
                    touch.mode = TouchMode::Dismiss(i - 1);
                }
            }
            touch.on_card = None;
        }
    }

    /// Шаг пружин. true — ещё анимируется.
    pub fn tick(&mut self, dt: f64) -> bool {
        if self.phase == Phase::Closed {
            return false;
        }
        if self.phase != Phase::Drag {
            self.t.step(dt);
            self.scroll.step(dt);
            self.yoff.step(dt);
            self.home.step(dt);
            self.fade.step(dt);
        }
        let mut gone = Vec::new();
        let off = -(self.geo.h + 40.0);
        for (i, card) in self.cards.iter_mut().enumerate() {
            card.dy.step(dt);
            card.slot.step(dt);
            if card.dying && (card.dy.x <= off * 0.98 || card.dy.at_rest()) {
                gone.push(i);
            }
        }
        for i in gone.into_iter().rev() {
            self.remove_card(i);
            if self.phase == Phase::Open && self.cards.is_empty() && !self.from_home {
                self.go_home(0.0);
            }
        }
        match self.phase {
            Phase::ToApp => {
                if self.t.at_rest() && self.scroll.at_rest() && self.yoff.at_rest() {
                    if let Some(id) = self.target.take() {
                        self.effects.push(Effect::Activate(id));
                    }
                    self.effects.push(Effect::Finished);
                    self.abort();
                }
            }
            Phase::ToHome => {
                if self.home.at_rest() {
                    self.effects.push(Effect::Finished);
                    self.abort();
                }
            }
            _ => {}
        }
        self.animating()
    }

    /// Затемнение (фон задач) поверх домашнего экрана, 0..1.
    pub fn scrim_alpha(&self) -> f32 {
        if self.phase == Phase::Closed {
            return 0.0;
        }
        let a = smoothstep(self.t.x.min(1.0)) * self.fade.x.clamp(0.0, 1.0) * (1.0 - self.home.x.clamp(0.0, 1.0));
        a as f32
    }

    /// Подписи, кнопка, текст «пусто»: видны ближе к карточкам.
    pub fn chrome_alpha(&self) -> f32 {
        if self.phase == Phase::Closed {
            return 0.0;
        }
        let ramp = ((self.t.x - 0.6) / 0.4).clamp(0.0, 1.0);
        (ramp * self.fade.x.clamp(0.0, 1.0) * (1.0 - self.home.x.clamp(0.0, 1.0))) as f32
    }

    pub fn poses(&self) -> Vec<CardPose> {
        if self.phase == Phase::Closed {
            return Vec::new();
        }
        let geo = &self.geo;
        let t = self.t.x;
        let s = geo.scale(t);
        let pitch = geo.pitch(t);
        let cy_base = lerp(geo.zcy(), geo.card_cy(), t) + self.yoff.x;
        let hp = self.home.x.clamp(0.0, 1.2);
        let fade = self.fade.x.clamp(0.0, 1.0);
        let chrome = self.chrome_alpha();
        let travel = (geo.card_cy() + geo.s_card() * geo.zh / 2.0).max(1.0);
        self.cards
            .iter()
            .enumerate()
            .map(|(k, card)| {
                let p = k as f64 + card.slot.x;
                let mut cx = geo.zcx() - (p - self.scroll.x) * pitch;
                let mut cy = cy_base + card.dy.x;
                let mut sc = s;
                // Домой: карточки сжимаются к центру и гаснут.
                if hp > 0.0 {
                    let k = hp.min(1.0);
                    sc *= lerp(1.0, 0.55, k);
                    cx = lerp(cx, geo.w / 2.0 + (cx - geo.w / 2.0) * 0.6, k);
                    cy = lerp(cy, cy.min(geo.h * 0.42), k);
                }
                let dismiss = (-card.dy.x / travel).clamp(0.0, 1.0);
                // Смах вверх чуть уменьшает карточку (как в Android).
                sc *= 1.0 - DISMISS_SHRINK * dismiss;
                let alpha = (fade * (1.0 - hp.min(1.0)) * (1.0 - 0.5 * dismiss)).clamp(0.0, 1.0);
                CardPose {
                    id: card.id,
                    cx,
                    cy,
                    s: sc,
                    alpha: alpha as f32,
                    label_alpha: chrome * (1.0 - dismiss as f32),
                    radius: CARD_RADIUS * t.clamp(0.0, 1.0),
                    shadow: shadow_strength(t, alpha as f32, dismiss),
                }
            })
            .collect()
    }

    /// Кнопка «Закрыть все» (x, y, w, h), если есть карточки.
    pub fn pill_rect(&self) -> Option<(f64, f64, f64, f64)> {
        if self.cards.is_empty() {
            return None;
        }
        let geo = &self.geo;
        let bottom = geo.card_cy() + geo.s_card() * geo.zh / 2.0 + self.yoff.x;
        Some((geo.w / 2.0 - PILL_W / 2.0, bottom + PILL_GAP, PILL_W, PILL_H))
    }
    pub fn pill_pressed(&self) -> bool {
        self.pill_pressed
    }
    /// Пустая лента в открытых задачах.
    pub fn empty(&self) -> bool {
        self.phase != Phase::Closed && self.cards.is_empty()
    }

    fn card_at(&self, x: f64, y: f64) -> Option<usize> {
        let geo = self.geo;
        self.poses()
            .iter()
            .position(|pose| {
                let (rx, ry, rw, rh) = pose.rect(&geo);
                x >= rx && x < rx + rw && y >= ry - LABEL_H && y < ry + rh
            })
    }

    /// Пальца в задачах нет: следующее касание будет первым.
    pub fn touch_free(&self) -> bool {
        self.touch.is_none()
    }

    /// Касание в открытых задачах. false — не наше (статус-бар): отдать дальше.
    pub fn touch_down(&mut self, slot: i32, x: f64, y: f64, now: f64) -> bool {
        if self.phase != Phase::Open {
            return false;
        }
        if self.touch.is_some() {
            // Второй палец: забираем, но не обрабатываем.
            return true;
        }
        if y < self.geo.zy {
            return false;
        }
        let mode = TouchMode::Pending;
        let on_pill = self
            .pill_rect()
            .is_some_and(|(px, py, pw, ph)| x >= px - 8.0 && x < px + pw + 8.0 && y >= py - 8.0 && y < py + ph + 8.0);
        self.pill_pressed = on_pill;
        self.touch = Some(OpenTouch {
            slot,
            x0: x,
            y0: y,
            t0: now,
            x,
            y,
            base: self.scroll.x,
            mode,
            on_card: if on_pill { None } else { self.card_at(x, y) },
            on_pill,
            tracker: Tracker::new(now, x, y),
        });
        // Палец останавливает ленту там, где она сейчас.
        self.scroll.hold(self.scroll.x);
        true
    }

    pub fn touch_motion(&mut self, slot: i32, x: f64, y: f64, now: f64) {
        let Some(mut touch) = self.touch else {
            return;
        };
        if touch.slot != slot || self.phase != Phase::Open {
            return;
        }
        touch.x = x;
        touch.y = y;
        touch.tracker.push(now, x, y);
        let dx = x - touch.x0;
        let dy = y - touch.y0;
        if touch.mode == TouchMode::Pending && dx.hypot(dy) >= SLOP {
            let geo = self.geo;
            touch.mode = if touch.y0 >= geo.h - EDGE_BOTTOM && dy < 0.0 && -dy >= dx.abs() {
                TouchMode::EdgeHome
            } else if (touch.x0 <= EDGE_SIDE && dx > 0.0 || touch.x0 >= geo.w - EDGE_SIDE && dx < 0.0)
                && dx.abs() > dy.abs()
            {
                TouchMode::EdgeBack
            } else if dy.abs() > dx.abs() {
                match touch.on_card {
                    Some(i) if !self.cards[i].dying => TouchMode::Dismiss(i),
                    _ => TouchMode::Ignore,
                }
            } else {
                TouchMode::Scroll
            };
            if touch.on_pill {
                self.pill_pressed = false;
            }
        }
        match touch.mode {
            TouchMode::Scroll => {
                let pitch = self.geo.pitch(1.0);
                self.scroll.hold(rubber(touch.base + dx / pitch, self.cards.len()));
            }
            TouchMode::Dismiss(i) => {
                if let Some(card) = self.cards.get_mut(i) {
                    let d = if dy < 0.0 { dy } else { dy * 0.25 };
                    card.dy.hold(d);
                }
            }
            _ => {}
        }
        self.touch = Some(touch);
    }

    /// Отпускание. Слот был наш — вызывающий не передаёт его клиентам.
    pub fn touch_up(&mut self, slot: i32, now: f64) {
        let Some(touch) = self.touch else {
            return;
        };
        if touch.slot != slot {
            return;
        }
        self.touch = None;
        let pill = std::mem::replace(&mut self.pill_pressed, false);
        if self.phase != Phase::Open {
            return;
        }
        let (vx, vy) = touch.tracker.velocity(now);
        let dx = touch.x - touch.x0;
        let dy = touch.y - touch.y0;
        match touch.mode {
            TouchMode::Pending => {
                if now - touch.t0 > TAP_MAX_S {
                    return;
                }
                if pill && touch.on_pill {
                    self.close_all();
                } else if let Some(i) = touch.on_card {
                    if !self.cards[i].dying {
                        self.go_app(i);
                    }
                } else if self.cards.is_empty() || touch.y0 < self.geo.h - EDGE_BOTTOM {
                    // Тап мимо карточек: домой (Android так же).
                    self.go_home(0.0);
                }
            }
            TouchMode::Scroll => {
                let pitch = self.geo.pitch(1.0);
                let last = self.cards.len().saturating_sub(1) as f64;
                let projected = self.scroll.x + vx / pitch * 0.25;
                self.scroll.v = vx / pitch;
                self.scroll.target = projected.round().clamp(0.0, last);
            }
            TouchMode::Dismiss(i) => {
                let card_h = self.geo.s_card() * self.geo.zh;
                let Some(card) = self.cards.get_mut(i) else {
                    return;
                };
                if -dy > DISMISS_FRAC * card_h || vy < -DISMISS_SPEED {
                    card.dying = true;
                    card.dy.target = -(self.geo.h + 40.0);
                    card.dy.v = vy.min(-1500.0);
                    card.dy.w = W_MAIN;
                    let id = card.id;
                    self.effects.push(Effect::Close(id));
                } else {
                    card.dy.target = 0.0;
                    card.dy.v = vy;
                }
            }
            TouchMode::EdgeHome => {
                if -dy >= HOME_FLING_MIN {
                    self.go_home(-vy);
                }
            }
            TouchMode::EdgeBack => {
                if dx.abs() >= 20.0 {
                    self.close();
                }
            }
            TouchMode::Ignore => {}
        }
    }

    /// Касание отменено (TouchCancel): без тапа и без решения, карточка и лента — на места.
    pub fn touch_cancel(&mut self) {
        self.pill_pressed = false;
        let Some(touch) = self.touch.take() else {
            return;
        };
        if self.phase != Phase::Open {
            return;
        }
        match touch.mode {
            TouchMode::Scroll | TouchMode::Pending => {
                let last = self.cards.len().saturating_sub(1) as f64;
                self.scroll.target = self.scroll.x.round().clamp(0.0, last);
            }
            TouchMode::Dismiss(i) => {
                if let Some(card) = self.cards.get_mut(i) {
                    if !card.dying {
                        card.dy.target = 0.0;
                    }
                }
            }
            _ => {}
        }
    }

    /// «Закрыть все»: карточки улетают вверх с задержкой друг за другом, затем домой.
    pub fn close_all(&mut self) {
        if self.phase != Phase::Open {
            return;
        }
        let ids: Vec<u64> = self.cards.iter().filter(|c| !c.dying).map(|c| c.id).collect();
        let center = self.scroll.x.round() as isize;
        for (k, card) in self.cards.iter_mut().enumerate() {
            let order = (k as isize - center).unsigned_abs() as f64;
            card.dying = true;
            card.dy.target = -(self.geo.h + 40.0);
            card.dy.w = W_MAIN;
            card.dy.v = -(2400.0 - 300.0 * order).max(600.0);
        }
        for id in ids {
            self.effects.push(Effect::Close(id));
        }
        self.from_home = true;
        self.go_home(0.0);
    }
}

/// Резинка за краями ленты [0, n−1].
fn rubber(scroll: f64, n: usize) -> f64 {
    let last = n.saturating_sub(1) as f64;
    if scroll < 0.0 {
        scroll * 0.3
    } else if scroll > last {
        last + (scroll - last) * 0.3
    } else {
        scroll
    }
}

/// Решение при отпускании жеста от нижнего края (как Quickstep: позиция + скорость).
/// lift — подъём (dp, ≥ 0), dx — сдвиг по горизонтали, vx/vy — скорость пальца (dp/с,
/// vy < 0 — вверх), paused — палец стоял перед отпусканием, h — высота экрана,
/// scroll — положение ленты, n — карточек, pitch — шаг ленты (dp).
#[allow(clippy::too_many_arguments)]
pub fn decide(
    lift: f64,
    dx: f64,
    vx: f64,
    vy: f64,
    paused: bool,
    h: f64,
    scroll: f64,
    n: usize,
    pitch: f64,
) -> Release {
    let last = n.saturating_sub(1) as f64;
    let here = scroll.round().clamp(0.0, last) as usize;
    let speed = vx.hypot(vy);
    // Бросок вниз: передумал, обратно в окно.
    if vy >= DOWN_FLING && lift < h * RECENTS_MAX_FRAC {
        return Release::App(here);
    }
    // Вдоль нижнего края: быстрое переключение (проекция на 120 мс вперёд).
    if dx.abs() > lift && dx.abs() >= SLOP * 3.0 {
        let projected = scroll + vx / pitch.max(1.0) * 0.12;
        return Release::App(projected.round().clamp(0.0, last) as usize);
    }
    if -vy >= HOME_FLING_SPEED && lift >= HOME_FLING_MIN && !paused {
        return Release::Home;
    }
    if lift < HOME_LIFT {
        return Release::App(here);
    }
    if lift >= RECENTS_LIFT && (paused || (speed < RELEASE_SLOW && lift <= h * RECENTS_MAX_FRAC)) {
        return Release::Recents;
    }
    Release::Home
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f64 = 1.0 / 60.0;

    fn geo() -> Geo {
        // Телефон: 393×816 dp, статус-бар 30 dp, полоска жестов 20 dp.
        Geo::new(393.0, 816.0, 0.0, 30.0, 393.0, 766.0)
    }

    fn settle(ov: &mut Overview) -> Vec<Effect> {
        let mut effects = Vec::new();
        for _ in 0..600 {
            let running = ov.tick(DT);
            effects.extend(ov.take_effects());
            if !running {
                break;
            }
        }
        effects
    }

    fn pose_of(ov: &Overview, id: u64) -> CardPose {
        *ov.poses().iter().find(|p| p.id == id).expect("card")
    }

    #[test]
    fn t0_pose_is_the_window_itself() {
        let mut ov = Overview::new();
        assert!(ov.begin_drag(geo(), &[7, 5, 3], 196.0, 810.0, 0.0));
        let p = pose_of(&ov, 7);
        let g = geo();
        assert!((p.s - 1.0).abs() < 1e-9);
        assert!((p.cx - g.zcx()).abs() < 1e-9);
        assert!((p.cy - g.zcy()).abs() < 1e-9);
        assert_eq!(p.alpha, 1.0);
        // Соседи за краем экрана, но уже на своих местах.
        let left = pose_of(&ov, 5);
        assert!(left.cx + g.zw / 2.0 <= 0.0);
    }

    #[test]
    fn cards_never_overlap_and_older_are_left() {
        let g = geo();
        let mut ov = Overview::new();
        ov.begin_drag(g, &[1, 2, 3, 4], 196.0, 810.0, 0.0);
        for step in 0..=40 {
            let y = 810.0 - step as f64 * 8.0;
            ov.drag_move(196.0, y);
            let poses = ov.poses();
            for pair in poses.windows(2) {
                let (ax, _, aw, _) = pair[0].rect(&g);
                let (bx, _, bw, _) = pair[1].rect(&g);
                assert!(bx + bw <= ax + 0.01, "older card {} must be left of {}", pair[1].id, pair[0].id);
                assert!(ax - (bx + bw) >= CARD_GAP - 0.5);
                let _ = aw;
            }
        }
    }

    #[test]
    fn window_bottom_follows_finger_one_to_one() {
        let g = geo();
        let mut ov = Overview::new();
        ov.begin_drag(g, &[1, 2], 196.0, 812.0, 0.0);
        for lift in [0.0, 10.0, 40.0, 120.0, 245.0, 300.0, 420.0] {
            ov.drag_move(196.0, 812.0 - lift);
            let p = pose_of(&ov, 1);
            let (_, y, _, h) = p.rect(&g);
            let bottom = y + h;
            assert!((bottom - (g.zbottom() - lift)).abs() < 1e-6, "lift {lift}: bottom {bottom}");
        }
    }

    #[test]
    fn horizontal_drag_moves_strip_with_finger() {
        let g = geo();
        let mut ov = Overview::new();
        ov.begin_drag(g, &[1, 2, 3], 100.0, 812.0, 0.0);
        ov.drag_move(160.0, 806.0);
        let p = pose_of(&ov, 1);
        // 6 dp подъёма почти не сжимают окно; центр ушёл вправо на ~60 dp.
        assert!((p.cx - g.zcx() - 60.0).abs() < 1.5, "cx {}", p.cx);
    }

    #[test]
    fn decide_table() {
        let h = 816.0;
        let p = 300.0;
        // Медленно и высоко отпустил — задачи.
        assert_eq!(decide(200.0, 0.0, 0.0, -30.0, false, h, 0.0, 3, p), Release::Recents);
        // Пауза — задачи даже высоко.
        assert_eq!(decide(600.0, 0.0, 0.0, 0.0, true, h, 0.0, 3, p), Release::Recents);
        // Бросок вверх — домой, даже коротко.
        assert_eq!(decide(30.0, 0.0, 0.0, -900.0, false, h, 0.0, 3, p), Release::Home);
        // Длинно и быстро — домой.
        assert_eq!(decide(300.0, 0.0, 0.0, -600.0, false, h, 0.0, 3, p), Release::Home);
        // Выше 0.6 экрана без паузы — домой.
        assert_eq!(decide(520.0, 0.0, 0.0, -20.0, false, h, 0.0, 3, p), Release::Home);
        // Чуть приподнял и отпустил — обратно в окно.
        assert_eq!(decide(30.0, 0.0, 0.0, -40.0, false, h, 0.0, 3, p), Release::App(0));
        // Бросок вниз — обратно.
        assert_eq!(decide(200.0, 0.0, 0.0, 700.0, false, h, 0.0, 3, p), Release::App(0));
        // Вдоль края вправо — предыдущее (старше).
        assert_eq!(decide(10.0, 150.0, 400.0, 0.0, false, h, 0.5, 3, p), Release::App(1));
        // Короткий сдвиг вправо, но бросок — тоже предыдущее.
        assert_eq!(decide(5.0, 40.0, 1500.0, 0.0, false, h, 0.13, 3, p), Release::App(1));
        // Влево у первого — остаёмся.
        assert_eq!(decide(5.0, -120.0, -600.0, 0.0, false, h, -0.1, 3, p), Release::App(0));
    }

    #[test]
    fn release_keeps_pose_continuous() {
        let g = geo();
        let mut ov = Overview::new();
        ov.begin_drag(g, &[1, 2], 196.0, 812.0, 0.0);
        ov.drag_move(196.0, 600.0);
        let before = pose_of(&ov, 1);
        assert_eq!(ov.drag_release(0.0, -20.0, false, 0.5), Release::Recents);
        let after = pose_of(&ov, 1);
        assert_eq!(before, after);
        // Один кадр спустя — малый шаг, не прыжок.
        ov.tick(DT);
        let next = pose_of(&ov, 1);
        assert!((next.cy - before.cy).abs() < 20.0);
        assert!((next.s - before.s).abs() < 0.05);
    }

    #[test]
    fn recents_settles_and_goes_idle_without_effects() {
        let mut ov = Overview::new();
        ov.begin_drag(geo(), &[1, 2, 3], 196.0, 812.0, 0.0);
        ov.drag_move(196.0, 620.0);
        ov.drag_release(0.0, 0.0, true, 1.0);
        let effects = settle(&mut ov);
        assert!(effects.is_empty(), "{effects:?}");
        assert_eq!(ov.phase(), Phase::Open);
        assert!(!ov.animating(), "idle must not tick");
        assert!((ov.t() - 1.0).abs() < 1e-3);
        let p = pose_of(&ov, 1);
        let g = geo();
        assert!((p.cx - g.zcx()).abs() < 0.5);
        assert!((p.cy - g.card_cy()).abs() < 0.5);
        assert_eq!(ov.ids(), vec![1, 2, 3]);
    }

    #[test]
    fn home_fling_minimizes_once_and_keeps_cards_until_done() {
        let mut ov = Overview::new();
        ov.begin_drag(geo(), &[1, 2], 196.0, 812.0, 0.0);
        ov.drag_move(196.0, 700.0);
        assert_eq!(ov.drag_release(0.0, -1200.0, false, 0.2), Release::Home);
        let first = ov.take_effects();
        assert_eq!(first, vec![Effect::MinimizeAll, Effect::HomeBus]);
        let mut last_alpha = 1.0f32;
        let mut frames = 0;
        while ov.phase() == Phase::ToHome {
            // Пока идёт переход, обе карточки на месте (окна не пропадают).
            assert_eq!(ov.poses().len(), 2);
            let a = pose_of(&ov, 1).alpha;
            assert!(a <= last_alpha + 1e-6, "alpha must fade monotonically");
            last_alpha = a;
            ov.tick(DT);
            frames += 1;
            assert!(frames < 120);
        }
        assert_eq!(ov.take_effects(), vec![Effect::Finished]);
        assert!(!ov.is_active());
    }

    #[test]
    fn tap_card_grows_back_into_that_window() {
        let g = geo();
        let mut ov = Overview::new();
        ov.open(g, &[1, 2, 3], true, 0.0);
        settle(&mut ov);
        // Карточка 2 слева от центра.
        let p2 = pose_of(&ov, 2);
        assert!(ov.touch_down(0, p2.cx, p2.cy, 1.0));
        ov.touch_up(0, 1.05);
        assert_eq!(ov.phase(), Phase::ToApp);
        let mut prev = pose_of(&ov, 2);
        let mut effects = Vec::new();
        for _ in 0..200 {
            if !ov.tick(DT) {
                effects.extend(ov.take_effects());
                break;
            }
            effects.extend(ov.take_effects());
            if ov.phase() == Phase::Closed {
                break;
            }
            let p = pose_of(&ov, 2);
            assert!((p.cx - prev.cx).abs() < 60.0 && (p.s - prev.s).abs() < 0.08, "no jumps");
            prev = p;
        }
        assert_eq!(effects, vec![Effect::Activate(2), Effect::Finished]);
        // Последняя поза — это окно на весь экран.
        assert!((prev.s - 1.0).abs() < 0.01 && (prev.cx - g.zcx()).abs() < 1.0);
    }

    #[test]
    fn swipe_card_up_closes_it_and_neighbours_slide() {
        let g = geo();
        let mut ov = Overview::new();
        ov.open(g, &[1, 2, 3], true, 0.0);
        settle(&mut ov);
        let p1 = pose_of(&ov, 1);
        ov.touch_down(0, p1.cx, p1.cy, 1.0);
        for k in 1..=10 {
            ov.touch_motion(0, p1.cx, p1.cy - k as f64 * 15.0, 1.0 + k as f64 * 0.01);
        }
        // 1:1 под пальцем.
        assert!((pose_of(&ov, 1).cy - (p1.cy - 150.0)).abs() < 1e-6);
        ov.touch_up(0, 1.11);
        assert_eq!(ov.take_effects(), vec![Effect::Close(1)]);
        let left_before = pose_of(&ov, 2).cx;
        settle(&mut ov);
        assert_eq!(ov.ids(), vec![2, 3]);
        assert_eq!(ov.phase(), Phase::Open);
        // Сосед съехал на место закрытой карточки.
        let p2 = pose_of(&ov, 2);
        assert!(p2.cx > left_before);
        assert!((p2.cx - g.zcx()).abs() < 0.5);
        // Окно исчезло потом — повторное удаление безвредно.
        ov.window_gone(1);
        assert_eq!(ov.ids(), vec![2, 3]);
    }

    #[test]
    fn short_card_drag_springs_back() {
        let mut ov = Overview::new();
        ov.open(geo(), &[1, 2], true, 0.0);
        settle(&mut ov);
        let p1 = pose_of(&ov, 1);
        ov.touch_down(0, p1.cx, p1.cy, 1.0);
        ov.touch_motion(0, p1.cx, p1.cy - 30.0, 1.2);
        ov.touch_motion(0, p1.cx, p1.cy - 31.0, 1.3);
        ov.touch_up(0, 1.45);
        assert!(ov.take_effects().is_empty());
        settle(&mut ov);
        assert_eq!(ov.ids(), vec![1, 2]);
        assert!((pose_of(&ov, 1).cy - p1.cy).abs() < 0.1);
    }

    #[test]
    fn touch_cancel_mid_dismiss_springs_back_and_frees_touch() {
        let mut ov = Overview::new();
        ov.open(geo(), &[1, 2], true, 0.0);
        settle(&mut ov);
        let p1 = pose_of(&ov, 1);
        ov.touch_down(0, p1.cx, p1.cy, 1.0);
        for k in 1..=10 {
            ov.touch_motion(0, p1.cx, p1.cy - k as f64 * 30.0, 1.0 + k as f64 * 0.01);
        }
        ov.touch_cancel();
        // Отпускание после отмены уже ничего не решает.
        ov.touch_up(0, 1.2);
        assert!(ov.take_effects().is_empty());
        settle(&mut ov);
        assert_eq!(ov.ids(), vec![1, 2]);
        assert!((pose_of(&ov, 1).cy - p1.cy).abs() < 0.1);
        // Новый палец снова первый, а не «второй».
        let p2 = pose_of(&ov, 2);
        assert!(ov.touch_down(3, p2.cx, p2.cy, 2.0));
        ov.touch_up(3, 2.05);
        assert_eq!(ov.phase(), Phase::ToApp);
    }

    #[test]
    fn touch_cancel_on_pill_or_card_is_not_a_tap() {
        let mut ov = Overview::new();
        ov.open(geo(), &[1, 2], true, 0.0);
        settle(&mut ov);
        let (px, py, pw, ph) = ov.pill_rect().unwrap();
        ov.touch_down(0, px + pw / 2.0, py + ph / 2.0, 1.0);
        assert!(ov.pill_pressed());
        ov.touch_cancel();
        assert!(!ov.pill_pressed());
        let p1 = pose_of(&ov, 1);
        ov.touch_down(1, p1.cx, p1.cy, 1.1);
        ov.touch_cancel();
        assert!(ov.take_effects().is_empty());
        assert!(settle(&mut ov).is_empty());
        assert_eq!(ov.phase(), Phase::Open);
    }

    #[test]
    fn horizontal_scroll_snaps_to_card() {
        let g = geo();
        let mut ov = Overview::new();
        ov.open(g, &[1, 2, 3, 4], true, 0.0);
        settle(&mut ov);
        ov.touch_down(0, 100.0, 300.0, 1.0);
        for k in 1..=10 {
            ov.touch_motion(0, 100.0 + k as f64 * 20.0, 300.0, 1.0 + k as f64 * 0.016);
        }
        ov.touch_up(0, 1.17);
        settle(&mut ov);
        let s = ov.scroll();
        assert!((s - s.round()).abs() < 1e-3 && s >= 1.0, "scroll {s}");
        assert!(ov.take_effects().is_empty());
    }

    #[test]
    fn close_all_closes_every_window_then_home() {
        let mut ov = Overview::new();
        ov.open(geo(), &[1, 2, 3], true, 0.0);
        settle(&mut ov);
        let (px, py, pw, ph) = ov.pill_rect().unwrap();
        assert!(ov.touch_down(0, px + pw / 2.0, py + ph / 2.0, 1.0));
        assert!(ov.pill_pressed());
        ov.touch_up(0, 1.05);
        let effects = settle(&mut ov);
        for id in [1, 2, 3] {
            assert!(effects.contains(&Effect::Close(id)));
        }
        assert!(effects.contains(&Effect::MinimizeAll));
        assert_eq!(effects.last(), Some(&Effect::Finished));
        assert!(!ov.is_active());
    }

    #[test]
    fn status_bar_touch_passes_through() {
        let mut ov = Overview::new();
        ov.open(geo(), &[1], true, 0.0);
        assert!(!ov.touch_down(0, 200.0, 10.0, 0.0));
        assert!(ov.touch_down(1, 200.0, 700.0, 0.0));
    }

    #[test]
    fn tap_on_empty_space_goes_home() {
        let mut ov = Overview::new();
        ov.open(geo(), &[1], true, 0.0);
        settle(&mut ov);
        assert!(ov.touch_down(0, 20.0, 760.0, 1.0));
        ov.touch_up(0, 1.05);
        let effects = settle(&mut ov);
        assert_eq!(effects, vec![Effect::MinimizeAll, Effect::HomeBus, Effect::Finished]);
    }

    #[test]
    fn quick_switch_and_back_within_hold() {
        let g = geo();
        let mut ov = Overview::new();
        // Вправо вдоль низа: предыдущее приложение (2).
        ov.begin_drag(g, &[1, 2, 3], 60.0, 812.0, 0.0);
        ov.drag_move(300.0, 808.0);
        assert_eq!(ov.drag_release(900.0, 0.0, false, 0.3), Release::App(1));
        let effects = settle(&mut ov);
        assert_eq!(effects, vec![Effect::Activate(2), Effect::Finished]);
        // Теперь сверху 2. Через секунду влево — снова 1 (порядок удержан).
        assert!(ov.begin_drag(g, &[2, 1, 3], 300.0, 812.0, 1.3));
        assert_eq!(ov.ids(), vec![1, 2, 3]);
        ov.drag_move(60.0, 808.0);
        assert_eq!(ov.drag_release(-900.0, 0.0, false, 1.6), Release::App(0));
        assert_eq!(settle(&mut ov), vec![Effect::Activate(1), Effect::Finished]);
        // После удержания — обычный порядок.
        assert!(ov.begin_drag(g, &[1, 2, 3], 60.0, 812.0, 9.0));
        assert_eq!(ov.ids(), vec![1, 2, 3]);
    }

    #[test]
    fn open_from_home_fades_and_back_goes_home() {
        let mut ov = Overview::new();
        ov.open(geo(), &[4, 5], false, 0.0);
        assert!(ov.scrim_alpha() < 0.01);
        settle(&mut ov);
        assert!(ov.scrim_alpha() > 0.99);
        ov.close();
        let effects = settle(&mut ov);
        assert_eq!(effects, vec![Effect::MinimizeAll, Effect::HomeBus, Effect::Finished]);
    }

    #[test]
    fn empty_overview_shows_hint_and_taps_home() {
        let mut ov = Overview::new();
        ov.open(geo(), &[], false, 0.0);
        settle(&mut ov);
        assert!(ov.empty());
        assert!(ov.pill_rect().is_none());
        ov.touch_down(0, 200.0, 400.0, 1.0);
        ov.touch_up(0, 1.05);
        assert!(settle(&mut ov).contains(&Effect::Finished));
    }

    #[test]
    fn window_gone_mid_drag_keeps_others() {
        let mut ov = Overview::new();
        ov.begin_drag(geo(), &[1, 2, 3], 196.0, 812.0, 0.0);
        ov.drag_move(196.0, 600.0);
        ov.window_gone(2);
        assert_eq!(ov.ids(), vec![1, 3]);
        assert_eq!(ov.phase(), Phase::Drag);
        ov.window_gone(1);
        ov.window_gone(3);
        assert!(!ov.is_active());
    }

    #[test]
    fn cancel_returns_to_the_same_window() {
        let mut ov = Overview::new();
        ov.begin_drag(geo(), &[1, 2], 196.0, 812.0, 0.0);
        ov.drag_move(196.0, 700.0);
        ov.drag_cancel();
        assert_eq!(settle(&mut ov), vec![Effect::Activate(1), Effect::Finished]);
    }

    #[test]
    fn touch_during_transition_finishes_it() {
        let mut ov = Overview::new();
        ov.begin_drag(geo(), &[1, 2], 196.0, 812.0, 0.0);
        ov.drag_move(196.0, 700.0);
        ov.drag_release(0.0, -1500.0, false, 0.1);
        ov.take_effects();
        ov.finish_now();
        assert_eq!(ov.take_effects(), vec![Effect::Finished]);
        assert!(!ov.is_active());
    }

    #[test]
    fn spring_settles_and_rests() {
        let mut sp = Sp::new(0.0, W_MAIN, 0.0005);
        sp.target = 1.0;
        let mut n = 0;
        while sp.step(DT) {
            n += 1;
            assert!(sp.x <= 1.0 + 1e-9, "critically damped: no overshoot from rest");
        }
        assert!(n < 40, "settles in under ~0.65 s, took {n} frames");
        assert_eq!(sp.x, 1.0);
        assert!(!sp.step(DT));
    }

    #[test]
    fn shadow_appears_only_near_cards_and_fades_with_dismiss() {
        assert_eq!(shadow_strength(0.0, 1.0, 0.0), 0.0);
        assert_eq!(shadow_strength(0.5, 1.0, 0.0), 0.0);
        let full = shadow_strength(1.0, 1.0, 0.0);
        assert!(full > 0.99);
        assert!(shadow_strength(1.0, 1.0, 1.0) < full * 0.6);
        assert!(shadow_strength(0.8, 1.0, 0.0) < full);
        let mut ov = Overview::new();
        ov.open(geo(), &[1, 2], true, 0.0);
        settle(&mut ov);
        assert!(pose_of(&ov, 1).shadow > 0.99);
    }

    #[test]
    fn dismissed_card_shrinks_slightly() {
        let mut ov = Overview::new();
        ov.open(geo(), &[1, 2], true, 0.0);
        settle(&mut ov);
        let before = pose_of(&ov, 1);
        ov.cards[0].dy.hold(-before.cy);
        let after = pose_of(&ov, 1);
        assert!(after.s < before.s && after.s > before.s * (1.0 - DISMISS_SHRINK) - 1e-9);
    }
}
