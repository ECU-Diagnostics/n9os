//! Чистый ритм кадра без DRM: один период между vblank, без второго интервала сверху.
//!
//! VBlank — кадр уже на экране. Пока flip в полёте, новый коммит не ставит второй
//! Present: иначе весь интервал занят и показ уезжает на vblank через один.
//!
//! L9 вызывает `Pace`, не заводит свой `Timer::from_millis(16)` в render.rs.

/// Что сделать вызывающему. Callback при `PresentAndCallback` на vblank
/// отправляется до долгого рендера; на коммите клиента callback ждёт настоящий показ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Ни рисовать, ни слать callback.
    Wait,
    /// Поставить кадр. На vblank перед этим ещё и callback.
    PresentAndCallback,
    /// Кадр уже на экране, нового буфера нет: только callback.
    CallbackOnly,
}

/// Экран погас или снова зажёгся. Это не Present и не задержка таймера.
///
/// `release` — один `frame_submitted` для уже взятого буфера.
/// `callback` — один frame callback тем, кто просил кадр.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Screen {
    pub release: bool,
    pub callback: bool,
}

/// Состояние очереди одного выхода.
///
/// Времена — микросекунды монотонных часов. `refresh_us` — один период R.
#[derive(Clone, Debug)]
pub struct Pace {
    pub refresh_us: u64,
    pub pending: bool,
    pub queued_at_us: Option<u64>,
    pub last_vblank_us: Option<u64>,
    /// Разница двух последних vblank. `None`, пока vblank был меньше двух раз.
    last_gap_us: Option<u64>,
    /// Панель включена. Пока `false`, запасной таймер не ставится.
    screen_on: bool,
}

impl Pace {
    pub fn new(refresh_us: u64) -> Self {
        Self {
            refresh_us: refresh_us.max(1),
            pending: false,
            queued_at_us: None,
            last_vblank_us: None,
            last_gap_us: None,
            screen_on: true,
        }
    }

    /// Питание панели (DPMS).
    ///
    /// L9 вызывает `Pace`, не заводит свой `Timer::from_millis(16)` в render.rs.
    ///
    /// Выключен: fallback не ставить и callback не слать. Если `pending` — ровно
    /// один `release`, пока вызывающий не сделает `release_flip`. Повтор, когда
    /// flip уже отпущен, — no-op. Новый `pending` при выключенном экране — снова
    /// один `release`, без callback и без Present.
    /// Переход off→on: один `callback`, не Present. Если буфер всё ещё взят —
    /// ещё и один `release`, это не второй кадр.
    pub fn set_screen(&mut self, on: bool) -> Screen {
        if on {
            let callback = !self.screen_on;
            self.screen_on = true;
            // Уже включённый экран: живой flip не трогаем.
            let release = callback && self.pending;
            return Screen { release, callback };
        }
        self.screen_on = false;
        Screen {
            release: self.pending,
            callback: false,
        }
    }

    /// Кадр уже показан. `client_ready` — клиент успел закоммитить следующий буфер.
    pub fn on_vblank(&mut self, now_us: u64, client_ready: bool) -> Action {
        self.last_gap_us = self.last_vblank_us.map(|prev| now_us.saturating_sub(prev));
        self.last_vblank_us = Some(now_us);
        self.pending = false;
        self.queued_at_us = None;
        if client_ready {
            Action::PresentAndCallback
        } else {
            Action::CallbackOnly
        }
    }

    /// Коммит клиента. Пока flip не показан — `Wait`, второй Present не выдаём.
    pub fn on_client_commit(&mut self, now_us: u64) -> Action {
        // Метка нужна вызывающему для `queue_is_late`; решение здесь только от `pending`.
        let _ = now_us;
        if self.pending {
            Action::Wait
        } else {
            Action::PresentAndCallback
        }
    }

    pub fn note_queued(&mut self, now_us: u64) {
        self.pending = true;
        self.queued_at_us = Some(now_us);
    }

    /// Снять «кадр в полёте» без нового vblank (DPMS, пауза сессии, потерянный irq).
    pub fn release_flip(&mut self) {
        self.pending = false;
        self.queued_at_us = None;
    }

    pub fn gap_us(&self) -> Option<u64> {
        self.last_gap_us
    }

    /// Ближайшая граница периода строго после `now`, если vblank уже был.
    pub fn next_vblank_us(&self, now_us: u64) -> Option<u64> {
        let last = self.last_vblank_us?;
        let refresh = self.refresh_us.max(1);
        if now_us <= last {
            return Some(last.saturating_add(refresh));
        }
        let elapsed = now_us - last;
        let steps = elapsed / refresh;
        Some(last.saturating_add(steps.saturating_add(1).saturating_mul(refresh)))
    }

    /// Queue позже чем за 2 мс до ожидаемого vblank: защёлка кадра уже может не успеть.
    /// Это отметка `прошлый vblank + (R − 2 мс)`, не отдельный интервал.
    pub fn queue_is_late(&self, now_us: u64) -> bool {
        let Some(next) = self.next_vblank_us(now_us) else {
            return false;
        };
        next.saturating_sub(now_us) < 2_000
    }

    /// Сколько ждать запасной callback, если аппаратного vblank не будет.
    ///
    /// `None` — flip уже в полёте или экран выключен: таймер не ставить.
    /// Иначе задержка до ближайшей границы периода (не «сейчас + 16 мс» поверх vblank).
    /// Если vblank молчит дольше двух периодов — шаг ровно один период.
    pub fn fallback_delay_us(&self, now_us: u64) -> Option<u64> {
        if self.pending || !self.screen_on {
            return None;
        }
        let refresh = self.refresh_us.max(1);
        let Some(last) = self.last_vblank_us else {
            return Some(refresh);
        };
        let elapsed = now_us.saturating_sub(last);
        if elapsed > refresh.saturating_mul(2) {
            return Some(refresh);
        }
        let into = elapsed % refresh;
        let until_next = if into == 0 { refresh } else { refresh - into };
        Some(until_next)
    }

    /// Пробуждение, если irq кадра не пришёл: два периода, не сумма с 16 мс.
    pub fn lost_irq_delay_us(&self) -> u64 {
        self.refresh_us.saturating_mul(2).max(1)
    }
}

/// `Mode::refresh` у smithay — миллигерцы (`60_000` = 60 Гц).
/// Значение меньше 1000 считаем герцами, чтобы `60` не стало периодом в 16 с.
pub fn period_us(refresh: i32) -> u64 {
    let raw = refresh.max(0) as u64;
    let mhz = if raw > 0 && raw < 1_000 {
        raw.saturating_mul(1_000)
    } else {
        raw
    };
    if mhz == 0 {
        16_667
    } else {
        1_000_000_000 / mhz
    }
}

#[cfg(test)]
mod tests {
    use super::{period_us, Action, Pace, Screen};

    #[test]
    fn commit_between_vblanks_keeps_one_interval() {
        let mut pace = Pace::new(16_667);
        assert_eq!(pace.on_vblank(0, false), Action::CallbackOnly);
        assert_eq!(pace.gap_us(), None);
        assert_eq!(pace.on_client_commit(11_000), Action::PresentAndCallback);
        pace.note_queued(11_000);
        assert!(pace.pending);
        assert_eq!(pace.on_vblank(16_667, false), Action::CallbackOnly);
        assert_eq!(pace.gap_us(), Some(16_667));
        assert!(!pace.pending);
    }

    #[test]
    fn commit_while_pending_does_not_present_again() {
        let mut pace = Pace::new(16_667);
        assert_eq!(pace.on_vblank(0, false), Action::CallbackOnly);
        assert_eq!(pace.on_client_commit(1_000), Action::PresentAndCallback);
        pace.note_queued(1_000);
        assert_eq!(pace.on_client_commit(11_000), Action::Wait);
        assert!(pace.pending);
        assert_eq!(pace.queued_at_us, Some(1_000));
        // Буфер ждёт: один Present на следующем vblank, не второй параллельный.
        assert_eq!(pace.on_vblank(16_667, true), Action::PresentAndCallback);
        assert!(!pace.pending);
        assert_eq!(pace.gap_us(), Some(16_667));
    }

    #[test]
    fn queue_inside_last_2ms_is_late() {
        let mut pace = Pace::new(16_667);
        let _ = pace.on_vblank(0, false);
        assert!(!pace.queue_is_late(11_000));
        assert!(pace.queue_is_late(15_000));
        // Ровно на vblank цель — уже следующий период, запас полный.
        assert!(!pace.queue_is_late(16_667));
        assert!(pace.queue_is_late(32_000));
        let fresh = Pace::new(16_667);
        assert!(!fresh.queue_is_late(15_000));
    }

    #[test]
    fn no_fallback_while_flip_pending() {
        let mut pace = Pace::new(16_667);
        let _ = pace.on_vblank(0, false);
        pace.note_queued(1_000);
        assert_eq!(pace.fallback_delay_us(11_000), None);
        assert_eq!(pace.lost_irq_delay_us(), 33_334);
    }

    #[test]
    fn fallback_aligns_to_period_not_a_sum() {
        let mut pace = Pace::new(16_667);
        assert_eq!(pace.fallback_delay_us(0), Some(16_667));
        let _ = pace.on_vblank(0, false);
        // 11 мс после vblank: до ближайшей границы 5.667 мс, а не ещё 16 мс.
        assert_eq!(pace.fallback_delay_us(11_000), Some(5_667));
        // Тишина дольше двух периодов — шаг ровно один период.
        assert_eq!(pace.fallback_delay_us(40_000), Some(16_667));
        assert_eq!(pace.fallback_delay_us(33_334), Some(16_667));
    }

    #[test]
    fn period_from_millihertz_and_hertz() {
        assert_eq!(period_us(60_000), 16_666);
        assert_eq!(period_us(60), 16_666);
        assert_eq!(period_us(0), 16_667);
    }

    #[test]
    fn screen_off_releases_held_buffer_once() {
        let mut pace = Pace::new(16_667);
        let _ = pace.on_vblank(0, false);
        pace.note_queued(1_000);
        assert_eq!(
            pace.set_screen(false),
            Screen {
                release: true,
                callback: false
            }
        );
        // Flip ещё не отпущен — решение смотрит на `pending`, не на «уже просили».
        assert!(pace.pending);
        pace.release_flip();
        assert_eq!(
            pace.set_screen(false),
            Screen {
                release: false,
                callback: false
            }
        );
        assert_eq!(pace.fallback_delay_us(11_000), None);
        assert_eq!(pace.fallback_delay_us(40_000), None);
        assert_eq!(pace.lost_irq_delay_us(), 33_334);
    }

    #[test]
    fn screen_off_new_buffer_releases_once_without_callback() {
        let mut pace = Pace::new(16_667);
        assert_eq!(
            pace.set_screen(false),
            Screen {
                release: false,
                callback: false
            }
        );
        assert_eq!(pace.fallback_delay_us(0), None);
        pace.note_queued(20_000);
        // Не Present: только отпустить новый буфер, callback пачкой не слать.
        assert_eq!(
            pace.set_screen(false),
            Screen {
                release: true,
                callback: false
            }
        );
        pace.release_flip();
        assert_eq!(
            pace.set_screen(false),
            Screen {
                release: false,
                callback: false
            }
        );
        assert!(!pace.pending);
    }

    #[test]
    fn screen_on_is_one_callback_then_client_present() {
        let mut pace = Pace::new(16_667);
        let _ = pace.on_vblank(0, false);
        pace.note_queued(1_000);
        assert!(pace.set_screen(false).release);
        pace.release_flip();
        let on = pace.set_screen(true);
        assert_eq!(
            on,
            Screen {
                release: false,
                callback: true
            }
        );
        // Повтор, пока экран уже включён: ни второй callback, ни Present.
        assert_eq!(
            pace.set_screen(true),
            Screen {
                release: false,
                callback: false
            }
        );
        assert_eq!(pace.fallback_delay_us(11_000), Some(5_667));
        assert_eq!(pace.on_client_commit(11_000), Action::PresentAndCallback);
        pace.note_queued(11_000);
        assert_eq!(pace.on_client_commit(12_000), Action::Wait);
        assert_eq!(pace.on_vblank(16_667, false), Action::CallbackOnly);
        assert_eq!(pace.lost_irq_delay_us(), 33_334);
    }

    #[test]
    fn screen_on_with_buffer_taken_while_off_releases_without_present() {
        let mut pace = Pace::new(16_667);
        let _ = pace.set_screen(false);
        pace.note_queued(5_000);
        // Переход off→on: callback тем, кто ждал, и один release. Не Present.
        assert_eq!(
            pace.set_screen(true),
            Screen {
                release: true,
                callback: true
            }
        );
        pace.release_flip();
        assert_eq!(
            pace.set_screen(true),
            Screen {
                release: false,
                callback: false
            }
        );
        assert_eq!(pace.on_client_commit(6_000), Action::PresentAndCallback);
    }
}
